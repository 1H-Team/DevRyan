//! `packages/ui/src/sync/session-cache.ts` (family `session-cache`, package C12): which sessions a directory cache
//! protects, dropping sessions' caches (in place: the port map's draft), and which sessions the cache evicts.
//! child-store inlines the first two; their code is reused here.

use crate::js::{Js, Obj, Value, get, iterate, to_number};
use crate::plant;

use super::arg;
use super::child_store::{drop_session_caches, protected_session_ids};
use super::store::{new_set, set_add, set_delete, set_has};

pub const EXPORTS: &[&str] = &["getProtectedSessionCacheIds", "dropSessionCaches", "pickSessionCacheEvictions"];

pub fn call(_ctx: &mut crate::ctx::Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    Some(match export {
        "getProtectedSessionCacheIds" => {
            if plant::on("session-cache-nothing-protected") {
                Ok(new_set())
            } else {
                protected_session_ids(&arg(args, 0))
            }
        }
        "dropSessionCaches" => (|| {
            let sessions = iterate(&arg(args, 1), "Array.from(sessionIDs)")?;
            if !plant::on("session-cache-drop-noop") {
                drop_session_caches(&arg(args, 0), &sessions)?;
            }
            Ok(Value::Undefined)
        })(),
        "pickSessionCacheEvictions" => pick_session_cache_evictions(&arg(args, 0)),
        _ => return None,
    })
}

/// `pickSessionCacheEvictions(input)`: evicts the oldest seen sessions over the limit, never `keep` or what `preserve`
/// lists; `input.seen` is changed in place (`keep` moved last, the evicted removed).
pub(crate) fn pick_session_cache_evictions(input: &Value) -> Js {
    let mut stale: Vec<Value> = Vec::new();
    let keep_id = get(input, "keep", "input.keep")?;
    let keep = new_set();
    set_add(&keep, keep_id.clone(), "keep")?;
    let preserve = get(input, "preserve", "input.preserve")?;
    let preserve = if preserve.is_nullish() {
        Value::Object(Obj::array(Vec::new()))
    } else {
        preserve
    };
    if !plant::on("session-cache-preserve-ignored") {
        for id in iterate(&preserve, "Array.from(input.preserve ?? [])")? {
            set_add(&keep, id, "keep")?;
        }
    }
    let seen = get(input, "seen", "input.seen")?;
    if set_has(&seen, &keep_id, "input.seen")? && !plant::on("session-cache-keep-not-moved") {
        set_delete(&seen, &keep_id, "input.seen")?;
    }
    set_add(&seen, keep_id, "input.seen")?;
    let limit = to_number(&get(input, "limit", "input.limit")?);
    let ids = iterate(&seen, "input.seen")?;
    let size = ids.len() as f64;
    for id in ids {
        let remaining = size - stale.len() as f64;
        let within = if plant::on("session-cache-limit-off-by-one") {
            remaining < limit
        } else {
            remaining <= limit
        };
        if within {
            break;
        }
        if set_has(&keep, &id, "keep")? && !plant::on("session-cache-keep-evicted") {
            continue;
        }
        stale.push(id);
    }
    if plant::on("session-cache-newest-evicted") {
        let count = stale.len();
        let kept: Vec<Value> = iterate(&seen, "input.seen")?;
        stale = kept
            .into_iter()
            .rev()
            .filter(|id| !matches!(set_has(&keep, id, "keep"), Ok(true)))
            .take(count)
            .collect();
    }
    for id in &stale {
        if !plant::on("session-cache-seen-kept") {
            set_delete(&seen, id, "input.seen")?;
        }
    }
    Ok(Value::Object(Obj::array(stale)))
}
