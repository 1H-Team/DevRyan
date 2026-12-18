//! `packages/ui/src/sync/session-prefetch-cache.ts` (family `session-prefetch-cache`, package CT1b): the session
//! prefetch cache with in-flight dedup and revisions. Its state is four module bindings (the port map's module state):
//! three Maps keyed by `${directory}\n${sessionID}` (`cache`, `inflight`, `rev`) and `nextRevision`, a `let`
//! binding. `setSessionPrefetch` reads the clock (`Date.now()`, a clock effect) when no `at` is given.
//!
//! `runSessionPrefetch` is not reproduced: it hands a task of its caller's to a promise job, and no port declares
//! that task, so a call refuses (inconclusive, never a guessed promise); no judged case calls it (its two tests are
//! waived as unrecordable).

use crate::ctx::Ctx;
use crate::js::{Js, Kind, Str, Value, add, error, get, iterate, s, strict_equals, to_string, truthy};
use crate::plant;

use super::arg;
use super::store::{Callable, Core, StoreFamily, Unit, map_delete, map_entries, map_get, map_of, map_set, map_size, new_map, record};

/// The module's function exports, in module order.
pub const EXPORTS: &[&str] = &[
    "getSessionPrefetch",
    "isSessionPrefetchCurrent",
    "captureSessionPrefetchRevision",
    "runSessionPrefetch",
    "setSessionPrefetch",
    "clearSessionPrefetch",
    "clearSessionPrefetchDirectory",
    "getSessionPrefetchCacheSizesForTest",
    "resetSessionPrefetchCacheForTest",
];

/// The module: `const cache = new Map()`, `const inflight = new Map()`, `const rev = new Map()`,
/// `let nextRevision = 1`.
pub struct SessionPrefetchCache {
    cache: Value,
    inflight: Value,
    rev: Value,
    next_revision: Value,
}

/// `` `${directory}\n${sessionID}` ``.
fn composite_key(directory: &Value, session_id: &Value) -> Js {
    let directory = to_string(directory)?;
    let session_id = to_string(session_id)?;
    let separator = if plant::on("session-prefetch-cache-key-unseparated") {
        s("")
    } else {
        s("\n")
    };
    let key: Str = [&directory[..], &separator[..], &session_id[..]].concat().into();
    Ok(Value::String(key))
}

/// `map.clear()`.
fn map_clear(map: &Value, expression: &str) -> Js<()> {
    let map = map_of(map, "clear", expression)?;
    let mut data = map.borrow_mut();
    if let Kind::Map(entries) = &mut data.kind {
        entries.clear();
    }
    Ok(())
}

impl SessionPrefetchCache {
    /// `captureRevision(id)`.
    fn capture_revision(&mut self, id: &Value) -> Js {
        let existing = map_get(&self.rev, id, "rev")?;
        if !matches!(existing, Value::Undefined) && !plant::on("session-prefetch-cache-revision-recounted") {
            return Ok(existing);
        }
        let revision = self.next_revision.clone();
        if !plant::on("session-prefetch-cache-revision-not-advanced") {
            self.next_revision = add(&self.next_revision, &Value::Number(1.0))?;
        }
        map_set(&self.rev, id.clone(), revision.clone(), "rev")?;
        Ok(revision)
    }

    /// `getSessionPrefetch(directory, sessionID)`.
    fn get(&self, directory: &Value, session_id: &Value) -> Js {
        map_get(&self.cache, &composite_key(directory, session_id)?, "cache")
    }

    /// `isSessionPrefetchCurrent(directory, sessionID, value)`.
    fn is_current(&self, directory: &Value, session_id: &Value, value: &Value) -> Js {
        let current = map_get(&self.rev, &composite_key(directory, session_id)?, "rev")?;
        Ok(Value::Bool(
            strict_equals(&current, value) || plant::on("session-prefetch-cache-current-always"),
        ))
    }

    /// `setSessionPrefetch(input)`.
    fn set(&mut self, ctx: &mut Ctx<'_>, input: &Value) -> Js {
        let id = composite_key(&get(input, "directory", "input.directory")?, &get(input, "sessionID", "input.sessionID")?)?;
        let revision = get(input, "revision", "input.revision")?;
        if !matches!(revision, Value::Undefined) && !plant::on("session-prefetch-cache-stale-written") {
            let current = map_get(&self.rev, &id, "rev")?;
            if !strict_equals(&current, &get(input, "revision", "input.revision")?) {
                return Ok(Value::Bool(false));
            }
        }
        let limit = get(input, "limit", "input.limit")?;
        let cursor = if plant::on("session-prefetch-cache-cursor-dropped") {
            Value::Undefined
        } else {
            get(input, "cursor", "input.cursor")?
        };
        let complete = get(input, "complete", "input.complete")?;
        let given = get(input, "at", "input.at")?;
        let at = if given.is_nullish() || plant::on("session-prefetch-cache-at-ignored") {
            ctx.date_now()?
        } else {
            given
        };
        let meta = record(&[("limit", limit), ("cursor", cursor), ("complete", complete), ("at", at)]);
        map_set(&self.cache, id.clone(), meta, "cache")?;
        if !matches!(get(input, "revision", "input.revision")?, Value::Undefined) {
            let current = map_get(&self.rev, &id, "rev")?;
            if strict_equals(&current, &get(input, "revision", "input.revision")?) && !plant::on("session-prefetch-cache-revision-kept") {
                map_delete(&self.rev, &id, "rev")?;
            }
        }
        Ok(Value::Bool(true))
    }

    /// `clearSessionPrefetch(directory, sessionIDs)`.
    fn clear(&mut self, directory: &Value, session_ids: &Value) -> Js {
        for session_id in iterate(session_ids, "sessionIDs")? {
            if !truthy(&session_id) && !plant::on("session-prefetch-cache-empty-id-cleared") {
                continue;
            }
            let id = composite_key(directory, &session_id)?;
            map_delete(&self.cache, &id, "cache")?;
            map_delete(&self.inflight, &id, "inflight")?;
            map_delete(&self.rev, &id, "rev")?;
        }
        Ok(Value::Undefined)
    }

    /// `clearSessionPrefetchDirectory(directory)`: the keys of the three Maps, each once in first-seen order (a Set
    /// of their spread), cleared when they start with `${directory}\n`.
    fn clear_directory(&mut self, directory: &Value) -> Js {
        let separator = if plant::on("session-prefetch-cache-prefix-unbounded") {
            s("")
        } else {
            s("\n")
        };
        let prefix: Str = [&to_string(directory)?[..], &separator[..]].concat().into();
        let mut keys: Vec<Value> = Vec::new();
        for (map, expression) in [(&self.cache, "cache"), (&self.inflight, "inflight"), (&self.rev, "rev")] {
            for (key, _) in map_entries(map, expression)? {
                if !keys.iter().any(|known| crate::js::same_value_zero(known, &key)) {
                    keys.push(key);
                }
            }
        }
        for id in keys {
            let Value::String(text) = &id else {
                return Err(error("TypeError", "client-engine: id.startsWith is not a function"));
            };
            if !text.starts_with(&prefix) {
                continue;
            }
            map_delete(&self.cache, &id, "cache")?;
            map_delete(&self.inflight, &id, "inflight")?;
            if !plant::on("session-prefetch-cache-directory-keeps-revisions") {
                map_delete(&self.rev, &id, "rev")?;
            }
        }
        Ok(Value::Undefined)
    }

    /// `getSessionPrefetchCacheSizesForTest()`.
    fn sizes(&self) -> Js {
        Ok(record(&[
            ("cache", Value::Number(map_size(&self.cache, "cache")? as f64)),
            ("inflight", Value::Number(map_size(&self.inflight, "inflight")? as f64)),
            ("revisions", Value::Number(map_size(&self.rev, "rev")? as f64)),
        ]))
    }

    /// `resetSessionPrefetchCacheForTest()`.
    fn reset(&mut self) -> Js {
        map_clear(&self.cache, "cache")?;
        map_clear(&self.inflight, "inflight")?;
        map_clear(&self.rev, "rev")?;
        if !plant::on("session-prefetch-cache-reset-keeps-counter") {
            self.next_revision = Value::Number(1.0);
        }
        Ok(Value::Undefined)
    }
}

impl StoreFamily for SessionPrefetchCache {
    const STORE: &'static str = "";
    const HAS_STORE: bool = false;
    const EXPORTS: &'static [&'static str] = EXPORTS;
    const BINDINGS: &'static [&'static str] = &["cache", "inflight", "rev", "nextRevision"];
    const LET_BINDINGS: &'static [&'static str] = &["nextRevision"];

    fn load(_core: &mut Core) -> Self {
        SessionPrefetchCache {
            cache: new_map(),
            inflight: new_map(),
            rev: new_map(),
            next_revision: Value::Number(1.0),
        }
    }

    fn bindings(&self) -> Vec<Value> {
        vec![self.cache.clone(), self.inflight.clone(), self.rev.clone(), self.next_revision.clone()]
    }

    fn assign(&mut self, name: &str, value: Value) {
        if name == "nextRevision" {
            self.next_revision = value;
        }
    }

    fn run(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        let family = &mut unit.family;
        match callable {
            Callable::Export("getSessionPrefetch") => family.get(&arg(args, 0), &arg(args, 1)),
            Callable::Export("isSessionPrefetchCurrent") => family.is_current(&arg(args, 0), &arg(args, 1), &arg(args, 2)),
            Callable::Export("captureSessionPrefetchRevision") => {
                let id = composite_key(&arg(args, 0), &arg(args, 1))?;
                family.capture_revision(&id)
            }
            Callable::Export("runSessionPrefetch") => {
                Err(ctx.refuse("runSessionPrefetch hands its caller's task to a promise job, and no port declares that task: not reproduced".into()))
            }
            Callable::Export("setSessionPrefetch") => family.set(ctx, &arg(args, 0)),
            Callable::Export("clearSessionPrefetch") => family.clear(&arg(args, 0), &arg(args, 1)),
            Callable::Export("clearSessionPrefetchDirectory") => family.clear_directory(&arg(args, 0)),
            Callable::Export("getSessionPrefetchCacheSizesForTest") => family.sizes(),
            Callable::Export("resetSessionPrefetchCacheForTest") => family.reset(),
            _ => Ok(Value::Undefined),
        }
    }
}

/// A fresh unit (the module loaded: three empty Maps, `nextRevision` 1).
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Unit::<SessionPrefetchCache>::load())
}
