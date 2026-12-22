//! `packages/ui/src/sync/integration-ui-events.ts` (family `integration-ui-events`, package C13): authenticated host
//! integration notifications (a skipped-images notice, an interview to open) checked against a strict shape, each
//! event acted on once (a replay cache of 512 event ids). `createIntegrationUIEvents(deps)` hands out `{ handle,
//! releaseDirectory, dispose }`; the seven functions of `deps` are injected ports. Opening an interview is the async
//! arrow `open` on the engine's promise model; the retry it hands `deps.openBlocked` is a function this engine makes,
//! which the test calls back by identity.
//!
//! `new URL(...)` is reproduced for exactly what the module asks of it here (decision for C19 still open, research
//! file 34 §3): the origin `deps.origin()` answers parsed when it is `http:` or `https:`, a lower-case ASCII host
//! name and an optional port, with no credentials, path, query or fragment beyond a lone `/`; and a path the
//! interview pattern already admitted (`/api/...`, only `[A-Za-z0-9_/-]`) resolved against that origin, which is the
//! origin followed by the path. Any other origin string halts the case (`unplaced`), never a guess.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::ctx::Ctx;
use crate::js::regex::Literal;
use crate::js::{Js, Obj, Str, Value, get, own_keys, s, strict_equals};
use crate::plant;
use crate::promise::{self, Flow, Outcome};

use super::store::record;
use super::{Injected, Instance, arg};

pub const EXPORTS: &[&str] = &["createIntegrationUIEvents"];

const fn dep(key: &'static str) -> Injected {
    Injected {
        entry: "createIntegrationUIEvents",
        member: None,
        arg: 0,
        key: Some(key),
        name: key,
        only_function: false,
        collections: false,
    }
}

/// The seven functions of `deps` are ports (the port map's injected items, each at its key of the first argument).
pub const INJECTED: &[Injected] = &[
    dep("origin"),
    dep("canOpenBrowser"),
    dep("supportsBrowserPanel"),
    dep("openBrowserPanel"),
    dep("openExternal"),
    dep("imagesSkipped"),
    dep("openBlocked"),
];

static UUID: Literal = Literal::new(r"^[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}$", "i");
static INTERVIEW_PATH: Literal = Literal::new(
    r"^\/api\/(?:devryan|openchamber)\/interviews\/[a-f0-9]{64}\/interview\/[A-Za-z0-9_-]{1,128}$",
    "",
);
static SESSION_ID: Literal = Literal::new(r"^ses[A-Za-z0-9_-]{1,128}$", "");

const IMAGES_KEYS: &[&str] = &["directory", "sessionID", "eventID", "kind"];
const INTERVIEW_KEYS: &[&str] = &["directory", "sessionID", "eventID", "kind", "path"];

/// What the handed-out functions close over.
struct Events {
    deps: Value,
    /// `seen`: event id to the directory that owns it, in insertion order.
    seen: RefCell<Vec<(Str, Value)>>,
    active: Cell<bool>,
    /// The retries handed to `deps.openBlocked` (engine code the test calls back).
    made: Rc<RefCell<Vec<Obj>>>,
}

impl Events {
    fn seen_has(&self, id: &Str) -> bool {
        self.seen.borrow().iter().any(|(known, _)| known == id)
    }
}

/// `typeof value === 'object' && value !== null && !Array.isArray(value)`.
fn is_record(value: &Value) -> bool {
    matches!(value, Value::Object(object) if !object.is_array() && !object.is_function())
}

/// `deps.<key>(...args)`: the member read now (a method call on `deps`), then the call.
fn call_dep(ctx: &mut Ctx<'_>, deps: &Value, key: &str, args: &[Value]) -> Js {
    let expression = format!("deps.{key}");
    let function = get(deps, key, &expression)?;
    ctx.call(&function, args, &expression)
}

/// `Object.keys(p).some(key => !allowed.includes(key))`.
fn has_other_keys(p: &Value, allowed: &[&str]) -> bool {
    let Value::Object(object) = p else {
        return false;
    };
    own_keys(object).iter().any(|key| !allowed.iter().any(|known| s(known) == *key))
}

/// A string value's units, if it is one.
fn text(value: &Value) -> Option<&Str> {
    value.as_str()
}

/// The origin `new URL(text)` gives, in the subset this family reproduces: `Ok(Some(origin))` for an `http:` or
/// `https:` URL of a lower-case ASCII host name with an optional explicit, non-default port and nothing after it
/// but an optional `/`; `Ok(None)` for a URL of another scheme (the module returns `false` on it); `Err` (a halt)
/// for anything else.
fn parse_origin(ctx: &mut Ctx<'_>, text: &str) -> Js<Option<String>> {
    let refuse = |ctx: &mut Ctx<'_>| Err(ctx.refuse(format!("new URL({text:?}) outside the URL subset this engine reproduces")));
    let (scheme, rest) = match text.split_once("://") {
        Some((scheme, rest)) if scheme == "http" || scheme == "https" => (scheme, rest),
        _ => return refuse(ctx),
    };
    let authority = rest.strip_suffix('/').unwrap_or(rest);
    let (host, port) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    let label = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    if host.is_empty() || !host.split('.').all(label) || host.bytes().all(|byte| byte.is_ascii_digit() || byte == b'.') {
        return refuse(ctx);
    }
    let default = if scheme == "http" { "80" } else { "443" };
    match port {
        None => Ok(Some(format!("{scheme}://{host}"))),
        Some(port)
            if !port.is_empty()
                && port.len() <= 5
                && port.bytes().all(|byte| byte.is_ascii_digit())
                && !port.starts_with('0')
                && port != default
                && port.parse::<u32>().is_ok_and(|number| number <= 65535) =>
        {
            Ok(Some(format!("{scheme}://{host}:{port}")))
        }
        Some(_) => refuse(ctx),
    }
}

/// `const open = async (directory, url, eventID) => { ... }`: its promise (which `void` discards).
fn open(ctx: &mut Ctx<'_>, events: &Rc<Events>, directory: Value, url: Value, event_id: Value) -> Js<Obj> {
    let events = events.clone();
    promise::async_call(ctx, move |ctx, task| {
        if !events.active.get() || !crate::js::truthy(&call_dep(ctx, &events.deps, "canOpenBrowser", &[])?) {
            return Ok(Flow::Return(Value::Undefined));
        }
        if crate::js::truthy(&call_dep(ctx, &events.deps, "supportsBrowserPanel", &[])?) && !plant::on("iue-panel-ignored") {
            call_dep(ctx, &events.deps, "openBrowserPanel", &[directory, url])?;
            return Ok(Flow::Return(Value::Undefined));
        }
        let answer = call_dep(ctx, &events.deps, "openExternal", std::slice::from_ref(&url))?;
        let resumed = events.clone();
        promise::await_value(ctx, task, answer, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            let opened = outcome?;
            let blocked = !crate::js::truthy(&opened) || plant::on("iue-opened-blocked");
            if resumed.active.get() && blocked {
                let (again, directory_on, url_on, id_on) = (resumed.clone(), directory.clone(), url.clone(), event_id.clone());
                let retry = promise::closure(
                    "",
                    Rc::new(move |ctx: &mut Ctx<'_>, _: &[Value]| {
                        open(ctx, &again, directory_on.clone(), url_on.clone(), id_on.clone())?;
                        Ok(Value::Undefined)
                    }),
                );
                if let Value::Object(function) = &retry {
                    resumed.made.borrow_mut().push(function.clone());
                }
                call_dep(ctx, &resumed.deps, "openBlocked", &[event_id, retry])?;
            }
            Ok(Flow::Return(Value::Undefined))
        })
    })
}

/// The interview's URL (`url = target.href`), `None` where the module returns `false`.
fn interview_url(ctx: &mut Ctx<'_>, events: &Events, path: &Str) -> Js<Option<Value>> {
    // try { const origin = new URL(deps.origin()); ... } catch { return false }
    let answered = match call_dep(ctx, &events.deps, "origin", &[]) {
        Ok(answer) => answer,
        Err(thrown) if ctx.halted() => return Err(thrown),
        Err(_) => return Ok(None),
    };
    let Some(units) = text(&answered).cloned() else {
        return Err(ctx.refuse("new URL of an origin that is no string, which no recorded case gives".into()));
    };
    let origin_text = String::from_utf16_lossy(&units);
    let Some(origin) = parse_origin(ctx, &origin_text)? else {
        return Ok(None);
    };
    // `new URL(p.path, origin.origin)`: the path is absolute and holds no unit a URL escapes, so the target's origin
    // is the base's and its href the origin followed by the path.
    let mut href: Vec<u16> = origin.encode_utf16().collect();
    if plant::on("iue-href-double-slash") {
        href.push(u16::from(b'/'));
    }
    href.extend_from_slice(path);
    Ok(Some(Value::String(href.into())))
}

/// `handle(directory, payload)`.
fn handle(ctx: &mut Ctx<'_>, events: &Rc<Events>, args: &[Value]) -> Js {
    let (directory, payload) = (arg(args, 0), arg(args, 1));
    let no = Ok(Value::Bool(false));
    if !events.active.get() || !is_record(&payload) || !get(&payload, "type", "payload.type")?.is_str("devryan:integration") {
        return no;
    }
    let p = get(&payload, "properties", "payload.properties")?;
    if !is_record(&p) {
        return no;
    }
    let Some(dir) = text(&directory) else {
        return no;
    };
    let limit = if plant::on("iue-directory-limit-off-by-one") { 4095 } else { 4096 };
    if dir.is_empty() || dir.len() > limit || dir.contains(&0) || !strict_equals(&get(&p, "directory", "p.directory")?, &directory) {
        return no;
    }
    let session_id = get(&p, "sessionID", "p.sessionID")?;
    if !text(&session_id).is_some_and(|units| SESSION_ID.test(units) || plant::on("iue-session-unchecked")) {
        return no;
    }
    let event_id = get(&p, "eventID", "p.eventID")?;
    let Some(id) = text(&event_id).cloned() else {
        return no;
    };
    if !UUID.test(&id) {
        return no;
    }
    let kind = get(&p, "kind", "p.kind")?;
    let url = if kind.is_str("images-skipped") {
        if has_other_keys(&p, IMAGES_KEYS) && !plant::on("iue-extra-keys-allowed") {
            return no;
        }
        None
    } else if kind.is_str("interview-open") {
        if has_other_keys(&p, INTERVIEW_KEYS) {
            return no;
        }
        let path = get(&p, "path", "p.path")?;
        let Some(path) = text(&path).cloned() else {
            return no;
        };
        if !INTERVIEW_PATH.test(&path) {
            return no;
        }
        match interview_url(ctx, events, &path)? {
            Some(url) => Some(url),
            None => return no,
        }
    } else {
        return no;
    };
    if events.seen_has(&id) && !plant::on("iue-replay-not-deduplicated") {
        return Ok(Value::Bool(true));
    }
    {
        let mut seen = events.seen.borrow_mut();
        match seen.iter_mut().find(|(known, _)| *known == id) {
            Some(entry) => entry.1 = directory.clone(),
            None => seen.push((id.clone(), directory.clone())),
        }
        let bound = if plant::on("iue-cache-bound-511") { 511 } else { 512 };
        while seen.len() > bound {
            seen.remove(0);
        }
    }
    match url {
        Some(url) => {
            open(ctx, events, directory, url, event_id)?;
        }
        None => {
            call_dep(ctx, &events.deps, "imagesSkipped", &[event_id])?;
        }
    }
    Ok(Value::Bool(true))
}

/// The unit: the functions it handed out (engine code a later step calls by its handed-out name).
#[derive(Default)]
pub struct IntegrationUiEvents {
    made: Rc<RefCell<Vec<Obj>>>,
}

impl IntegrationUiEvents {
    /// `createIntegrationUIEvents(deps)`.
    fn create(&mut self, deps: Value) -> Js {
        {
            let events = Rc::new(Events {
                deps,
                seen: RefCell::new(Vec::new()),
                active: Cell::new(true),
                made: self.made.clone(),
            });
            let on_handle = events.clone();
            let handle_fn = promise::closure("handle", Rc::new(move |ctx: &mut Ctx<'_>, args: &[Value]| handle(ctx, &on_handle, args)));
            let on_release = events.clone();
            let release_fn = promise::closure(
                "releaseDirectory",
                Rc::new(move |_: &mut Ctx<'_>, args: &[Value]| {
                    let directory = arg(args, 0);
                    if !plant::on("iue-release-ignored") {
                        on_release.seen.borrow_mut().retain(|(_, owner)| !strict_equals(owner, &directory));
                    }
                    Ok(Value::Undefined)
                }),
            );
            let dispose_fn = promise::closure(
                "dispose",
                Rc::new(move |_: &mut Ctx<'_>, _: &[Value]| {
                    if !plant::on("iue-dispose-stays-active") {
                        events.active.set(false);
                    }
                    events.seen.borrow_mut().clear();
                    Ok(Value::Undefined)
                }),
            );
            for function in [&handle_fn, &release_fn, &dispose_fn] {
                if let Value::Object(object) = function {
                    self.made.borrow_mut().push(object.clone());
                }
            }
            Ok(record(&[("handle", handle_fn), ("releaseDirectory", release_fn), ("dispose", dispose_fn)]))
        }
    }
}

impl Instance for IntegrationUiEvents {
    fn call(&mut self, _ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
        match export {
            "createIntegrationUIEvents" => Some(self.create(arg(args, 0))),
            _ => None,
        }
    }

    fn invoke(&mut self, ctx: &mut Ctx<'_>, function: &Obj, args: &[Value]) -> Option<Js> {
        self.owns(function).then(|| ctx.call(&Value::Object(function.clone()), args, "events"))
    }

    fn owns(&self, function: &Obj) -> bool {
        self.made.borrow().iter().any(|made| made.same(function))
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn Instance> {
    Box::new(IntegrationUiEvents::default())
}
