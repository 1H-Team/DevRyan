//! `packages/ui/src/stores/useDirectoryStore.ts` (family `directory-store`, package C22): the current directory, its
//! history and the home directory, a zustand store behind the dev-gated devtools middleware, beside one module binding,
//! `cachedHomeDirectory` (`let`), the home the module last resolved or was handed.
//!
//! The module's load (package C22, `globalsAtLoad`): it takes the safe storage (`getSafeStorage()`, an `atLoad` port)
//! and reads the stored last directory from it; it resolves the initial home from the globals (`typeof window`, then
//! `process.env.HOME`, `USERPROFILE`, `HOMEDRIVE` and `HOMEPATH`, then `process.cwd()`), reads the stored last directory
//! again, hands the client the initial directory (`opencodeClient.setDirectory`), and zustand's devtools middleware reads
//! `window` once. Each of these is the recording's next load call or load read. A window present while the module
//! loads (the desktop home, the stored home, the devtools extension) is refused: no recording answers it yet.
//!
//! The moves are port calls: the client (`opencodeClient.setDirectory`, the two network reads of the home), the file
//! search store's cache (`useFileSearchStore.getState().invalidateDirectory`, inside a `try` whose `catch` only logs),
//! the storage the module took, the stream debug switch, the signed-in principal and the desktop settings
//! (`updateDesktopSettings`, whose promise the module drops). `console.warn` and `console.log` are no observable of the
//! recording's. The home refresh (`initializeHomeDirectory`) is an async function of three awaited sources, each inside
//! a `try`; its last resort (`getHomeDirectory()` in a step) reads `window` and then `process`, which the recorder flags
//! (`process-read`), so the port refuses it. `goHome` and `refreshHomeDirectory` are async functions on the promise model
//! (`promise::async_call`, `promise::await_value`); their jobs reach the unit by its handle (`store::Shared`).

use crate::ctx::Ctx;
use crate::js::{Js, Obj, Str, Value, error, iterate, strict_equals, to_number, truthy};
use crate::plant;
use crate::promise::{self, Flow, Outcome};

use super::arg;
use super::store::{Callable, Core, Handle, Shared, StoreFamily, Unit, read, record, with_unit};

/// The module ports (export names; the port map names the modules).
pub const PORTS: &[&str] = &[
    "getSafeStorage",
    "opencodeClient",
    "getDesktopHomeDirectory",
    "updateDesktopSettings",
    "useFileSearchStore",
    "streamDebugEnabled",
    "getAuthPrincipal",
];

/// The module: its cached home, the storage it took while it loaded, and the handle its jobs reach the unit by.
pub struct DirectoryStore {
    cached_home_directory: Value,
    storage: Value,
    handle: Handle<DirectoryStore>,
}

const ACTIONS: &[&str] = &[
    "setDirectory",
    "recoverMissingDirectory",
    "goBack",
    "goForward",
    "goToParent",
    "goHome",
    "refreshHomeDirectory",
    "synchronizeHomeDirectory",
];

const SLASH: u16 = b'/' as u16;
const BACKSLASH: u16 = b'\\' as u16;
const TILDE: u16 = b'~' as u16;
const COLON: u16 = b':' as u16;

/// A string's code units; anything else is the engine's TypeError (`value.trim is not a function`).
fn text_of(value: &Value, expression: &str) -> Js<Str> {
    match value {
        Value::String(text) => Ok(text.clone()),
        _ => Err(error("TypeError", &format!("{expression}.trim is not a function"))),
    }
}

fn string(units: Vec<u16>) -> Value {
    Value::String(units.into())
}

/// `value.replace(/\\/g, '/')`.
fn forward_slashes(units: &[u16]) -> Vec<u16> {
    if plant::on("ds-backslashes-kept") {
        return units.to_vec();
    }
    units.iter().map(|unit| if *unit == BACKSLASH { SLASH } else { *unit }).collect()
}

/// `value.replace(/\/+$/, '')`.
fn without_trailing_slashes(units: &[u16]) -> Vec<u16> {
    let end = units.iter().rposition(|unit| *unit != SLASH).map_or(0, |at| at + 1);
    if plant::on("ds-one-trailing-slash-dropped") && units.last() == Some(&SLASH) {
        return units[..units.len() - 1].to_vec();
    }
    units[..end].to_vec()
}

/// `normalizeDirectoryPath(value)`: trimmed; backslashes made slashes, a lower-case drive letter upper-cased, and the
/// trailing slashes dropped from anything longer than one unit.
fn normalize_directory_path(value: &Value) -> Js<Value> {
    let text = text_of(value, "value")?;
    let trimmed = crate::js::string::trim(&text);
    if trimmed.is_empty() {
        return Ok(string(Vec::new()));
    }
    let mut normalized = forward_slashes(trimmed);
    // .replace(/^([a-z]):/, (_, letter) => letter.toUpperCase() + ':')
    if normalized.len() >= 2 && (u16::from(b'a')..=u16::from(b'z')).contains(&normalized[0]) && normalized[1] == COLON && !plant::on("ds-drive-letter-kept") {
        normalized[0] -= 32;
    }
    if normalized.len() > 1 {
        return Ok(string(without_trailing_slashes(&normalized)));
    }
    Ok(string(normalized))
}

/// `resolveTildePath(path, homeDir)`.
fn resolve_tilde_path(path: &Value, home: &Value) -> Js<Value> {
    let text = text_of(path, "path")?;
    let trimmed = crate::js::string::trim(&text);
    if trimmed.first() != Some(&TILDE) {
        return Ok(string(trimmed.to_vec()));
    }
    if trimmed.len() == 1 {
        return Ok(if truthy(home) { home.clone() } else { string(trimmed.to_vec()) });
    }
    if trimmed[1] == SLASH || (trimmed[1] == BACKSLASH && !plant::on("ds-tilde-backslash-kept")) {
        if !truthy(home) {
            return Ok(string(trimmed.to_vec()));
        }
        // `${homeDir}${trimmed.slice(1)}`
        let mut joined = crate::js::to_string(home)?.to_vec();
        joined.extend_from_slice(&trimmed[1..]);
        return Ok(string(joined));
    }
    Ok(string(trimmed.to_vec()))
}

/// `resolveDirectoryPath(path, homeDir)`.
fn resolve_directory_path(path: &Value, home: &Value) -> Js<Value> {
    let expanded = resolve_tilde_path(path, home)?;
    if plant::on("ds-resolved-unnormalized") {
        return Ok(expanded);
    }
    normalize_directory_path(&expanded)
}

/// `normalizeHomeCandidate(value)`: a home the network or the shell answered, or `null` (no string, empty, the root).
fn normalize_home_candidate(value: &Value) -> Value {
    let Value::String(text) = value else {
        return Value::Null;
    };
    let trimmed = crate::js::string::trim(text);
    if trimmed.is_empty() {
        return Value::Null;
    }
    let normalized = forward_slashes(trimmed);
    if normalized.len() > 1 {
        let without = without_trailing_slashes(&normalized);
        if !without.is_empty() {
            if without == [SLASH] {
                return Value::Null;
            }
            return string(without);
        }
    }
    if (normalized == [SLASH] && !plant::on("ds-root-home-accepted")) || normalized.is_empty() {
        return Value::Null;
    }
    string(normalized)
}

/// `a || b`.
fn or(first: Value, second: impl FnOnce() -> Js<Value>) -> Js<Value> {
    if truthy(&first) { Ok(first) } else { second() }
}

/// `list[index]` for an index the module computed.
fn at(list: &Value, index: f64, expression: &str) -> Js<Value> {
    let key = crate::js::number::to_string(index);
    let key: Vec<u16> = key.encode_utf16().collect();
    crate::js::get_key(list, &key, expression)
}

/// `list.length` as a number.
fn length(list: &Value, expression: &str) -> Js<f64> {
    Ok(to_number(&crate::js::get(list, "length", expression)?))
}

/// `list.slice(0, end)` of an array the state holds.
fn slice_to(list: &Value, end: f64, expression: &str) -> Js<Vec<Value>> {
    let items = iterate(list, expression)?;
    let len = items.len() as f64;
    let end = if end.is_nan() { 0.0 } else { end.trunc() };
    let end = if end < 0.0 { (len + end).max(0.0) } else { end.min(len) };
    Ok(items.into_iter().take(end as usize).collect())
}

/// `Math.min(a, b)` for two numbers.
fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        return f64::NAN;
    }
    if a == b {
        // -0 is less than +0.
        return if a.is_sign_negative() { a } else { b };
    }
    a.min(b)
}

/// `{ ...state }`-free partial: the members the module sets, in its order.
fn partial(members: &[(&str, Value)]) -> Value {
    record(members)
}

fn array(items: Vec<Value>) -> Value {
    Value::Object(Obj::array(items))
}

/// `storage.<method>(...args)` on the storage the module took while it loaded.
fn storage_call(ctx: &mut Ctx<'_>, storage: &Value, method: &str, args: &[Value]) -> Js<Value> {
    let expression = format!("safeStorage.{method}");
    let function = ctx.member(storage, method, &expression)?;
    ctx.call(&function, args, &expression)
}

/// `opencodeClient.setDirectory(directory)` in a move (the load's call is `client_set_directory_at_load`).
fn client_set_directory(ctx: &mut Ctx<'_>, directory: &Value) -> Js<()> {
    if plant::on("ds-client-not-told") {
        return Ok(());
    }
    client_set_directory_at_load(ctx, directory)
}

/// `opencodeClient.setDirectory(directory)`.
fn client_set_directory_at_load(ctx: &mut Ctx<'_>, directory: &Value) -> Js<()> {
    let client = ctx.port_object("opencodeClient")?;
    let function = ctx.member(&client, "setDirectory", "opencodeClient.setDirectory")?;
    ctx.call(&function, std::slice::from_ref(directory), "opencodeClient.setDirectory").map(|_| ())
}

/// `persistDirectorySettings(changes)`: a managed account that is no admin writes nothing; else the desktop settings
/// get the changes (`void updateDesktopSettings(changes)`).
fn persist_directory_settings(ctx: &mut Ctx<'_>, changes: Value) -> Js<()> {
    let principal = ctx.port("getAuthPrincipal", &[])?;
    let scope = ctx.member(&principal, "scope", "principal.scope")?;
    if scope.is_str("managed") && !plant::on("ds-managed-guard-off") {
        let role = ctx.member(&principal, "role", "principal.role")?;
        if !role.is_str("admin") {
            return Ok(());
        }
    }
    ctx.port("updateDesktopSettings", &[changes]).map(|_| ())
}

/// `invalidateFileSearchCache(scope)`: `useFileSearchStore.getState().invalidateDirectory(scope)` inside a `try` whose
/// `catch` only logs (`console.warn`, no observable); a halt unwinds.
fn invalidate_file_search_cache(ctx: &mut Ctx<'_>, scope: Value) -> Js<()> {
    if plant::on("ds-search-cache-kept") {
        return Ok(());
    }
    let attempt = |ctx: &mut Ctx<'_>| -> Js<()> {
        let hook = ctx.port_function("useFileSearchStore")?;
        let get_state = ctx.member(&hook, "getState", "useFileSearchStore.getState")?;
        let state = ctx.call(&get_state, &[], "useFileSearchStore.getState")?;
        let invalidate = ctx.member(&state, "invalidateDirectory", "useFileSearchStore.getState().invalidateDirectory")?;
        ctx.call(&invalidate, &[scope], "useFileSearchStore.getState().invalidateDirectory").map(|_| ())
    };
    match attempt(ctx) {
        Err(thrown) if ctx.halted() || plant::on("ds-search-cache-failure-thrown") => Err(thrown),
        _ => Ok(()),
    }
}

/// `getHomeDirectory()` in a step: `typeof window` is read (an input of the recording's); with a window the desktop or
/// stored home would be taken, and without one `process`, which the recorder does not take in a step (it flags the
/// case `process-read`). Both are refused.
fn home_directory_in_step(ctx: &mut Ctx<'_>) -> Js<Value> {
    let window = ctx.global("window")?;
    if !matches!(window, Value::Undefined) {
        return Err(ctx.refuse("the home read from a window in a step, which no recording answers yet".into()));
    }
    Err(ctx.refuse("the home read from process in a step, which the recorder does not take (process-read)".into()))
}

/// `persistResolvedHome(resolved)`.
fn persist_resolved_home(unit: &mut Unit<DirectoryStore>, ctx: &mut Ctx<'_>, resolved: Value) -> Js<Value> {
    if !plant::on("ds-resolved-home-uncached") {
        unit.family.cached_home_directory = resolved.clone();
    }
    let window = ctx.global("window")?;
    if !matches!(window, Value::Undefined) {
        let storage = unit.family.storage.clone();
        storage_call(ctx, &storage, "setItem", &[Value::str("homeDirectory"), resolved.clone()])?;
    }
    persist_directory_settings(ctx, partial(&[("homeDirectory", resolved.clone())]))?;
    Ok(resolved)
}

/// `acceptCandidate(candidate)`.
fn accept_candidate(unit: &mut Unit<DirectoryStore>, ctx: &mut Ctx<'_>, candidate: &Value) -> Js<Value> {
    let normalized = normalize_home_candidate(candidate);
    if truthy(&normalized) {
        persist_resolved_home(unit, ctx, normalized)
    } else {
        Ok(Value::Null)
    }
}

/// One source of `initializeHomeDirectory` (0: the filesystem home, 1: the system info's, 2: the desktop shell's; 3:
/// the fallback): its call awaited inside a `try`, the answer accepted inside it; a throw (a call's, a rejection's, the
/// acceptance's) goes on to the next source.
fn home_source(ctx: &mut Ctx<'_>, task: &Obj, handle: &Handle<DirectoryStore>, source: usize) -> Js<Flow> {
    if source == 3 || plant::on("ds-home-sources-skipped") {
        // const fallback = getHomeDirectory(); acceptCandidate(fallback) ?? fallback
        let fallback = home_directory_in_step(ctx)?;
        let resolved = with_unit(ctx, handle, |unit, ctx| accept_candidate(unit, ctx, &fallback))?;
        return Ok(Flow::Return(if truthy(&resolved) { resolved } else { fallback }));
    }
    let next = move |ctx: &mut Ctx<'_>, thrown: Value, task: &Obj, handle: &Handle<DirectoryStore>| -> Js<Flow> {
        if ctx.halted() {
            return Err(thrown);
        }
        // console.warn(...): no observable.
        home_source(ctx, task, handle, source + 1)
    };
    let call = |ctx: &mut Ctx<'_>| -> Js<Value> {
        match source {
            0 | 1 => {
                let member = if source == 0 { "getFilesystemHome" } else { "getSystemInfo" };
                let expression = format!("opencodeClient.{member}");
                let client = ctx.port_object("opencodeClient")?;
                let function = ctx.member(&client, member, &expression)?;
                ctx.call(&function, &[], &expression)
            }
            _ => ctx.port("getDesktopHomeDirectory", &[]),
        }
    };
    let answer = match call(ctx) {
        Ok(answer) => answer,
        Err(thrown) => return next(ctx, thrown, task, handle),
    };
    let (resumed, scope) = (task.clone(), handle.clone());
    promise::await_value(ctx, task, answer, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        let accepted = (|| -> Js<Value> {
            let answer = outcome?;
            // info?.homeDirectory for the system info.
            let candidate = if source == 1 {
                if answer.is_nullish() {
                    Value::Undefined
                } else {
                    ctx.member(&answer, "homeDirectory", "info?.homeDirectory")?
                }
            } else {
                answer
            };
            with_unit(ctx, &scope, |unit, ctx| accept_candidate(unit, ctx, &candidate))
        })();
        match accepted {
            Ok(resolved) if truthy(&resolved) => Ok(Flow::Return(resolved)),
            Ok(_) => home_source(ctx, &resumed, &scope, source + 1),
            Err(thrown) => next(ctx, thrown, &resumed, &scope),
        }
    })
}

/// `initializeHomeDirectory()`: its promise.
fn initialize_home_directory(ctx: &mut Ctx<'_>, handle: &Handle<DirectoryStore>) -> Js<Obj> {
    let handle = handle.clone();
    promise::async_call(ctx, move |ctx, task| home_source(ctx, task, &handle, 0))
}

impl DirectoryStore {
    /// `get().homeDirectory`.
    fn home(unit: &Unit<Self>) -> Js<Value> {
        read(&unit.core.state(), "homeDirectory", "get().homeDirectory")
    }

    /// `setDirectory(path, options)`.
    fn set_directory(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, path: &Value) -> Js<()> {
        let storage = unit.family.storage.clone();
        let cached = unit.family.cached_home_directory.clone();
        let home = or(cached, || {
            or(Self::home(unit)?, || storage_call(ctx, &storage, "getItem", &[Value::str("homeDirectory")]))
        })?;
        let resolved = resolve_directory_path(path, &home)?;
        // if (streamDebugEnabled()) console.log(...): the switch is read, the log is no observable.
        ctx.port("streamDebugEnabled", &[])?;
        client_set_directory(ctx, &resolved)?;
        invalidate_file_search_cache(ctx, Value::Undefined)?;
        // set((state) => { ...; safeStorage.setItem(...); persistDirectorySettings(...); return {...}; })
        let state = unit.core.state();
        let index = to_number(&read(&state, "historyIndex", "state.historyIndex")?);
        let keep = if plant::on("ds-forward-history-kept") { f64::INFINITY } else { index + 1.0 };
        let mut history = slice_to(
            &read(&state, "directoryHistory", "state.directoryHistory")?,
            keep,
            "state.directoryHistory.slice",
        )?;
        history.push(resolved.clone());
        storage_call(ctx, &storage, "setItem", &[Value::str("lastDirectory"), resolved.clone()])?;
        persist_directory_settings(ctx, partial(&[("lastDirectory", resolved.clone())]))?;
        let last = history.len() as f64 - 1.0;
        let next = partial(&[
            ("currentDirectory", resolved),
            ("directoryHistory", array(history)),
            ("historyIndex", Value::Number(last)),
            ("hasPersistedDirectory", Value::Bool(true)),
            ("isHomeReady", Value::Bool(true)),
            ("isSwitchingDirectory", Value::Bool(false)),
        ]);
        unit.core.set(ctx, next, &Value::Undefined)
    }

    /// `recoverMissingDirectory(missingPath, fallbackPath)`.
    fn recover_missing_directory(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, missing_path: &Value, fallback_path: &Value) -> Js<bool> {
        let state = unit.core.state();
        let home = read(&state, "homeDirectory", "state.homeDirectory")?;
        let missing = resolve_directory_path(missing_path, &home)?;
        let fallback = resolve_directory_path(fallback_path, &home)?;
        if !truthy(&missing) || !truthy(&fallback) {
            return Ok(false);
        }
        let current = normalize_directory_path(&read(&state, "currentDirectory", "state.currentDirectory")?)?;
        if !strict_equals(&current, &missing) && !plant::on("ds-recover-any-directory") {
            return Ok(false);
        }
        let mut history = Vec::new();
        for entry in iterate(&read(&state, "directoryHistory", "state.directoryHistory")?, "state.directoryHistory.map")? {
            let entry = resolve_directory_path(&entry, &home)?;
            if !strict_equals(&entry, &missing) && !strict_equals(&entry, &fallback) {
                history.push(entry);
            }
        }
        history.push(fallback.clone());
        client_set_directory(ctx, &fallback)?;
        invalidate_file_search_cache(ctx, missing)?;
        invalidate_file_search_cache(ctx, fallback.clone())?;
        let storage = unit.family.storage.clone();
        storage_call(ctx, &storage, "setItem", &[Value::str("lastDirectory"), fallback.clone()])?;
        persist_directory_settings(ctx, partial(&[("lastDirectory", fallback.clone())]))?;
        let last = history.len() as f64 - 1.0;
        let next = partial(&[
            ("currentDirectory", fallback),
            ("directoryHistory", array(history)),
            ("historyIndex", Value::Number(last)),
            ("hasPersistedDirectory", Value::Bool(true)),
            ("isHomeReady", Value::Bool(true)),
            ("isSwitchingDirectory", Value::Bool(false)),
        ]);
        unit.core.set(ctx, next, &Value::Undefined)?;
        Ok(true)
    }

    /// `goBack()` (`step` -1) and `goForward()` (`step` +1).
    fn go(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, step: f64) -> Js<()> {
        let state = unit.core.state();
        let index = to_number(&read(&state, "historyIndex", "state.historyIndex")?);
        let history = read(&state, "directoryHistory", "state.directoryHistory")?;
        let can = if step < 0.0 {
            index > 0.0 || plant::on("ds-back-past-start")
        } else {
            index < length(&history, "state.directoryHistory.length")? - 1.0
        };
        if !can {
            return Ok(());
        }
        let new_index = index + step;
        let directory = at(&history, new_index, "state.directoryHistory[newIndex]")?;
        client_set_directory(ctx, &directory)?;
        invalidate_file_search_cache(ctx, Value::Undefined)?;
        let storage = unit.family.storage.clone();
        storage_call(ctx, &storage, "setItem", &[Value::str("lastDirectory"), directory.clone()])?;
        persist_directory_settings(ctx, partial(&[("lastDirectory", directory.clone())]))?;
        let next = partial(&[
            ("currentDirectory", directory),
            ("historyIndex", Value::Number(new_index)),
            ("hasPersistedDirectory", Value::Bool(true)),
            ("isHomeReady", Value::Bool(true)),
            ("isSwitchingDirectory", Value::Bool(false)),
        ]);
        unit.core.set(ctx, next, &Value::Undefined)
    }

    /// `goToParent()`: the moves go through the state's own `setDirectory`.
    fn go_to_parent(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>) -> Js<()> {
        let state = unit.core.state();
        let current = read(&state, "currentDirectory", "get().currentDirectory")?;
        let set_directory = read(&state, "setDirectory", "get().setDirectory")?;
        let cached = unit.family.cached_home_directory.clone();
        let home = or(cached.clone(), || or(Self::home(unit)?, || home_directory_in_step(ctx)))?;
        if strict_equals(&current, &home) || current.is_str("/") {
            return Ok(());
        }
        let text = match &current {
            Value::String(text) => text.clone(),
            _ => return Err(error("TypeError", "currentDirectory.endsWith is not a function")),
        };
        let clean: &[u16] = if text.last() == Some(&SLASH) { &text[..text.len() - 1] } else { &text };
        let target = match clean.iter().rposition(|unit| *unit == SLASH) {
            None => or(cached, || home_directory_in_step(ctx))?,
            Some(0) => Value::str("/"),
            Some(last) => string(clean[..last].to_vec()),
        };
        let move_to = |unit: &mut Unit<Self>, ctx: &mut Ctx<'_>| -> Js<()> {
            if let Value::Object(function) = &set_directory
                && let Some(result) = unit.invoke(ctx, function, std::slice::from_ref(&target))
            {
                return result.map(|_| ());
            }
            ctx.call(&set_directory, std::slice::from_ref(&target), "setDirectory").map(|_| ())
        };
        move_to(unit, ctx)
    }

    /// The rest of `goHome()` once the home is known.
    fn finish_go_home(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, home: Value) -> Js<()> {
        client_set_directory(ctx, &home)?;
        invalidate_file_search_cache(ctx, Value::Undefined)?;
        let storage = unit.family.storage.clone();
        if plant::on("ds-home-stored-as-last") {
            storage_call(ctx, &storage, "setItem", &[Value::str("lastDirectory"), home.clone()])?;
        } else {
            storage_call(ctx, &storage, "removeItem", &[Value::str("lastDirectory")])?;
        }
        persist_directory_settings(ctx, partial(&[("lastDirectory", Value::str(""))]))?;
        let state = unit.core.state();
        let index = to_number(&read(&state, "historyIndex", "state.historyIndex")?);
        let history = read(&state, "directoryHistory", "state.directoryHistory")?;
        let already = strict_equals(&at(&history, index, "state.directoryHistory[state.historyIndex]")?, &home) && !plant::on("ds-home-always-pushed");
        let (history, index) = if already {
            (history, Value::Number(index))
        } else {
            let mut items = slice_to(&history, index + 1.0, "state.directoryHistory.slice")?;
            items.push(home.clone());
            let last = items.len() as f64 - 1.0;
            (array(items), Value::Number(last))
        };
        let next = partial(&[
            ("currentDirectory", home),
            ("directoryHistory", history),
            ("historyIndex", index),
            ("hasPersistedDirectory", Value::Bool(false)),
            ("isHomeReady", Value::Bool(true)),
            ("isSwitchingDirectory", Value::Bool(false)),
        ]);
        unit.core.set(ctx, next, &Value::Undefined)
    }

    /// `goHome()`: `cachedHomeDirectory || get().homeDirectory || (await initializeHomeDirectory())`, then the move.
    fn go_home(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>) -> Js<Value> {
        let handle = unit.family.handle.clone();
        let cached = unit.family.cached_home_directory.clone();
        let known = or(cached, || Self::home(unit))?;
        let task = promise::async_call(ctx, |ctx, task| {
            if truthy(&known) {
                Self::finish_go_home(unit, ctx, known)?;
                return Ok(Flow::Return(Value::Undefined));
            }
            let started = initialize_home_directory(ctx, &handle)?;
            let scope = handle.clone();
            promise::await_value(ctx, task, Value::Object(started), move |ctx: &mut Ctx<'_>, outcome: Outcome| {
                let home = outcome?;
                with_unit(ctx, &scope, |unit, ctx| Self::finish_go_home(unit, ctx, home))?;
                Ok(Flow::Return(Value::Undefined))
            })
        })?;
        Ok(Value::Object(task))
    }

    /// `refreshHomeDirectory()`: `get().synchronizeHomeDirectory(await initializeHomeDirectory())`.
    fn refresh_home_directory(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>) -> Js<Value> {
        let handle = unit.family.handle.clone();
        let task = promise::async_call(ctx, |ctx, task| {
            let started = initialize_home_directory(ctx, &handle)?;
            let scope = handle.clone();
            promise::await_value(ctx, task, Value::Object(started), move |ctx: &mut Ctx<'_>, outcome: Outcome| {
                let home = outcome?;
                if plant::on("ds-refresh-unsynchronized") {
                    return Ok(Flow::Return(Value::Undefined));
                }
                with_unit(ctx, &scope, |unit, ctx| {
                    unit.call_state(ctx, "synchronizeHomeDirectory", &[home], "get().synchronizeHomeDirectory")
                })?;
                Ok(Flow::Return(Value::Undefined))
            })
        })?;
        Ok(Value::Object(task))
    }

    /// `synchronizeHomeDirectory(homePath)`.
    fn synchronize_home_directory(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, home: Value) -> Js<()> {
        let state = unit.core.state();
        unit.family.cached_home_directory = home.clone();
        let state_home = read(&state, "homeDirectory", "state.homeDirectory")?;
        let needs_update = !strict_equals(&state_home, &home);
        let storage = unit.family.storage.clone();
        let saved = storage_call(ctx, &storage, "getItem", &[Value::str("lastDirectory")])?;
        let has_saved = matches!(&saved, Value::String(text) if !text.is_empty());
        let current = read(&state, "currentDirectory", "state.currentDirectory")?;
        let should_replace = !has_saved && (current.is_str("/") || strict_equals(&current, &state_home) || !truthy(&current));
        if !needs_update && !should_replace {
            if !truthy(&read(&state, "isHomeReady", "state.isHomeReady")?) && !plant::on("ds-ready-not-marked") {
                unit.core.set(ctx, partial(&[("isHomeReady", Value::Bool(true))]), &Value::Undefined)?;
            }
            return Ok(());
        }
        let ready = matches!(&home, Value::String(text) if !text.is_empty() && **text != [SLASH]);
        let resolved_current = if truthy(&current) {
            resolve_directory_path(&current, &home)?
        } else {
            current.clone()
        };
        let history = read(&state, "directoryHistory", "state.directoryHistory")?;
        let entries = iterate(&history, "state.directoryHistory.map")?;
        let mut resolved_history = Vec::with_capacity(entries.len());
        for entry in &entries {
            resolved_history.push(resolve_directory_path(entry, &home)?);
        }
        let mut history_changed = false;
        for (index, entry) in resolved_history.iter().enumerate() {
            if !strict_equals(entry, &at(&history, index as f64, "state.directoryHistory[index]")?) {
                history_changed = true;
                break;
            }
        }
        let current_changed = truthy(&resolved_current) && !strict_equals(&resolved_current, &current);
        let mut members: Vec<(&str, Value)> = vec![
            ("homeDirectory", home.clone()),
            ("hasPersistedDirectory", Value::Bool(has_saved)),
            ("isHomeReady", Value::Bool(ready)),
        ];
        if should_replace {
            members.push(("currentDirectory", home.clone()));
            members.push(("directoryHistory", array(vec![home.clone()])));
            members.push(("historyIndex", Value::Number(0.0)));
            members.push(("isSwitchingDirectory", Value::Bool(false)));
        } else if current_changed || history_changed {
            let index = to_number(&read(&state, "historyIndex", "state.historyIndex")?);
            let last = resolved_history.len() as f64 - 1.0;
            members.push(("currentDirectory", resolved_current.clone()));
            members.push(("directoryHistory", array(resolved_history)));
            members.push(("historyIndex", Value::Number(js_min(index, last))));
            members.push(("isSwitchingDirectory", Value::Bool(false)));
        }
        unit.core.set(ctx, partial(&members), &Value::Undefined)?;
        if (should_replace || current_changed) && ready {
            let next = if should_replace { home.clone() } else { resolved_current };
            client_set_directory(ctx, &next)?;
            invalidate_file_search_cache(ctx, Value::Undefined)?;
            // Falling back to the home is not the user opening it: it is not stored as the last directory.
            if !should_replace || plant::on("ds-fallback-home-stored") {
                storage_call(ctx, &storage, "setItem", &[Value::str("lastDirectory"), next.clone()])?;
                persist_directory_settings(ctx, partial(&[("lastDirectory", next)]))?;
            }
        }
        persist_directory_settings(ctx, partial(&[("homeDirectory", home)]))
    }
}

/// `getProcessHomeDirectory()` while the module loads: each read of `process` and of its members is a load read.
fn process_home_directory(ctx: &mut Ctx<'_>) -> Js<Value> {
    if !ctx.global_defined("process")? {
        return Ok(Value::Null);
    }
    let process = ctx.global("process")?;
    // process?.env
    let env = if process.is_nullish() {
        Value::Undefined
    } else {
        ctx.member(&process, "env", "process?.env")?
    };
    let read_env = |ctx: &mut Ctx<'_>, key: &str| -> Js<Value> {
        if env.is_nullish() {
            Ok(Value::Undefined)
        } else {
            ctx.member(&env, key, &format!("env?.{key}"))
        }
    };
    // env?.HOME || env?.USERPROFILE || ((env?.HOMEDRIVE && env?.HOMEPATH) ? `${env.HOMEDRIVE}${env.HOMEPATH}` : undefined)
    let mut node_home = read_env(ctx, "HOME")?;
    if !truthy(&node_home) {
        node_home = read_env(ctx, "USERPROFILE")?;
    }
    if !truthy(&node_home) {
        let drive = read_env(ctx, "HOMEDRIVE")?;
        node_home = if truthy(&drive) {
            let path = read_env(ctx, "HOMEPATH")?;
            if truthy(&path) {
                let drive = ctx.member(&env, "HOMEDRIVE", "env.HOMEDRIVE")?;
                let path = ctx.member(&env, "HOMEPATH", "env.HOMEPATH")?;
                let mut joined = crate::js::to_string(&drive)?.to_vec();
                joined.extend_from_slice(&crate::js::to_string(&path)?);
                string(joined)
            } else {
                Value::Undefined
            }
        } else {
            Value::Undefined
        };
    }
    if let Value::String(text) = &node_home
        && !crate::js::string::trim(text).is_empty()
    {
        let normalized = normalize_directory_path(&node_home)?;
        return Ok(if truthy(&normalized) { normalized } else { Value::Null });
    }
    // process?.cwd?.()
    let cwd = if process.is_nullish() {
        Value::Undefined
    } else {
        ctx.member(&process, "cwd", "process?.cwd")?
    };
    let cwd = if cwd.is_nullish() {
        Value::Undefined
    } else {
        ctx.call(&cwd, &[], "process?.cwd?.()")?
    };
    if let Value::String(text) = &cwd
        && !crate::js::string::trim(text).is_empty()
    {
        let normalized = normalize_directory_path(&cwd)?;
        return Ok(if truthy(&normalized) { normalized } else { Value::Null });
    }
    Ok(Value::Null)
}

/// `getHomeDirectory()` while the module loads: with no window, the process's home, else the root.
fn home_directory_at_load(ctx: &mut Ctx<'_>) -> Js<Value> {
    if ctx.global_defined("window")? {
        return Err(ctx.refuse("a window while the module loads (the desktop or stored home), which no recording answers yet".into()));
    }
    let home = process_home_directory(ctx)?;
    Ok(if truthy(&home) { home } else { Value::str("/") })
}

impl StoreFamily for DirectoryStore {
    const STORE: &'static str = "useDirectoryStore";
    const EXPORTS: &'static [&'static str] = &[];
    const BINDINGS: &'static [&'static str] = &["cachedHomeDirectory"];
    const LET_BINDINGS: &'static [&'static str] = &["cachedHomeDirectory"];

    /// The bindings and the actions; the state's data comes from the load's port calls and reads (`loaded`).
    fn load(core: &mut Core) -> Self {
        let mut members: Vec<(&str, Value)> = Vec::new();
        for action in ACTIONS {
            members.push((action, core.action(action, action)));
        }
        core.init(record(&members));
        DirectoryStore {
            cached_home_directory: Value::Null,
            storage: Value::Undefined,
            handle: Handle::new(),
        }
    }

    const LOADS_THROUGH_PORTS: bool = true;

    /// The module's body (module comment): the storage, the stored last directory, the initial home from the globals,
    /// the client handed the initial directory, and the devtools middleware's read of `window`.
    fn loaded(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>) -> Js<()> {
        let storage = ctx.port("getSafeStorage", &[])?;
        unit.family.storage = storage.clone();
        let persisted = storage_call(ctx, &storage, "getItem", &[Value::str("lastDirectory")])?;
        let has_persisted = matches!(&persisted, Value::String(text) if !text.is_empty());
        let home = home_directory_at_load(ctx)?;
        // getStoredLastDirectory()
        let raw = storage_call(ctx, &storage, "getItem", &[Value::str("lastDirectory")])?;
        let stored = match &raw {
            Value::String(text) if !crate::js::string::trim(text).is_empty() => {
                let normalized = normalize_directory_path(&raw)?;
                if truthy(&normalized) { normalized } else { Value::Null }
            }
            _ => Value::Null,
        };
        let current = if truthy(&stored) {
            resolve_directory_path(&stored, &home)?
        } else {
            home.clone()
        };
        if truthy(&current) {
            client_set_directory_at_load(ctx, &current)?;
        }
        let ready = truthy(&home) && !home.is_str("/");
        // zustand's devtools middleware (enabled in a development build): `window.__REDUX_DEVTOOLS_EXTENSION__` inside a
        // `try`; with no window it throws there and the middleware passes through.
        if ctx.global_defined("window")? {
            return Err(ctx.refuse("a window when the devtools middleware loads, which no recording answers yet".into()));
        }
        let mut members: Vec<(&str, Value)> = vec![
            ("currentDirectory", current.clone()),
            ("directoryHistory", array(vec![current])),
            ("historyIndex", Value::Number(0.0)),
            ("homeDirectory", home),
            ("hasPersistedDirectory", Value::Bool(has_persisted)),
            ("isHomeReady", Value::Bool(ready)),
            ("isSwitchingDirectory", Value::Bool(false)),
        ];
        let state = unit.core.state();
        for action in ACTIONS {
            members.push((action, read(&state, action, "the action")?));
        }
        unit.core.init(record(&members));
        Ok(())
    }

    fn bind(&mut self, handle: Handle<Self>) {
        self.handle = handle;
    }

    fn bindings(&self) -> Vec<Value> {
        vec![self.cached_home_directory.clone()]
    }

    fn assign(&mut self, name: &str, value: Value) {
        if name == "cachedHomeDirectory" {
            self.cached_home_directory = value;
        }
    }

    fn run(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        let undefined = |result: Js<()>| result.map(|()| Value::Undefined);
        match callable {
            Callable::Action("setDirectory") => undefined(Self::set_directory(unit, ctx, &arg(args, 0))),
            Callable::Action("recoverMissingDirectory") => Self::recover_missing_directory(unit, ctx, &arg(args, 0), &arg(args, 1)).map(Value::Bool),
            Callable::Action("goBack") => undefined(Self::go(unit, ctx, -1.0)),
            Callable::Action("goForward") => undefined(Self::go(unit, ctx, 1.0)),
            Callable::Action("goToParent") => undefined(Self::go_to_parent(unit, ctx)),
            Callable::Action("goHome") => Self::go_home(unit, ctx),
            Callable::Action("refreshHomeDirectory") => Self::refresh_home_directory(unit, ctx),
            Callable::Action("synchronizeHomeDirectory") => undefined(Self::synchronize_home_directory(unit, ctx, arg(args, 0))),
            _ => Ok(Value::Undefined),
        }
    }
}

/// A fresh unit (the module loaded), shared with its promise jobs.
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Shared::<DirectoryStore>::load())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &Value) -> String {
        match value {
            Value::String(text) => String::from_utf16_lossy(text),
            Value::Null => "null".into(),
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn paths_normalize_as_the_module_does() {
        let cases = [
            ("  ~/projects/app  ", "/Users/char", "/Users/char/projects/app"),
            ("~", "/Users/char", "/Users/char"),
            ("~other/x", "/Users/char", "~other/x"),
            ("c:\\work\\repo\\\\", "/h", "C:/work/repo"),
            ("/srv//", "/h", "/srv"),
            ("/", "/h", "/"),
            ("   ", "/h", ""),
            ("//", "/h", ""),
            ("~\\x", "/h", "/h/x"),
        ];
        for (path, home, wanted) in cases {
            let resolved = resolve_directory_path(&Value::str(path), &Value::str(home)).expect("resolves");
            assert_eq!(text(&resolved), wanted, "{path}");
        }
    }

    #[test]
    fn home_candidates_drop_the_root_and_trailing_slashes() {
        let cases = [
            ("/Users/fresh/", "/Users/fresh"),
            ("/", "null"),
            ("", "null"),
            ("  ", "null"),
            ("D:\\Users\\desk\\", "D:/Users/desk"),
            ("x", "x"),
        ];
        // As the module does: only slashes strip to nothing, and what is left is the slashes themselves (no root `/`).
        let cases = cases.into_iter().chain([("//", "//")]);
        for (candidate, wanted) in cases {
            assert_eq!(text(&normalize_home_candidate(&Value::str(candidate))), wanted, "{candidate}");
        }
        assert_eq!(text(&normalize_home_candidate(&Value::Null)), "null");
    }
}
