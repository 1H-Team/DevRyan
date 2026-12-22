//! The native job proof store (`scheduler.js:287-327`, `455-514`, `876-885`,
//! `2285-2308`): retained proofs released from the main ledger into shards
//! the persistence keeps, loaded at initialize and moved back into the ledger
//! maps for a mutation (rehydration). Every await is marked
//! `// await scheduler.js:N`; a failure of a shard read or write (its warning)
//! is refused.

use std::cell::RefCell;
use std::rc::Rc;

use devryan_js_layer::jobs::async_fn;
use devryan_js_layer::js::{JsStr, Value};
use devryan_scheduler_policy::proof_store;

use super::{OMap, P, Sched, clone_task, done, index_key, js_str, pol, refuse, task_id, tree, wait};
use crate::value::V;

/// What the proof store holds per construction.
#[derive(Default)]
pub struct Proofs {
    /// `nativeJobProofs`: task ID → `{ task, envelope }`.
    pub entries: RefCell<OMap<V>>,
    /// `proofIdsByShard`: shard → task IDs (a Set's order).
    pub by_shard: RefCell<OMap<Vec<JsStr>>>,
    /// `proofShardsOnDisk`: shard → the task IDs its file held when last loaded or written.
    pub on_disk: RefCell<OMap<Vec<JsStr>>>,
    /// `dirtyProofShards`.
    pub dirty: RefCell<OMap<bool>>,
    /// `rehydratedProofs`: proofs moved back into the maps, with the copy their shard holds.
    pub rehydrated: RefCell<OMap<V>>,
    /// `disposingProofs`: proofs a verified removal disposes, kept in their shard until its commit is durable.
    pub disposing: RefCell<OMap<V>>,
}

fn shard_of(id: &V) -> JsStr {
    match proof_store::managed_native_job_proof_shard(&tree(id)) {
        Ok(shard) => JsStr::from(shard),
        Err(_) => refuse("a proof whose task ID names no shard"),
    }
}

fn push_unique(list: &mut Vec<JsStr>, id: JsStr) {
    if !list.contains(&id) {
        list.push(id);
    }
}

/// `/^[a-z][a-z0-9_]{1,100}$/.test(String(code))`.
fn proof_code(code: &V) -> bool {
    let text = match code {
        V::Str(text) => text.clone(),
        V::Undef | V::Null => return false,
        V::Num(_) | V::Bool(_) => js_str(code),
        _ => refuse("a proof store failure whose code is an object (its String conversion)"),
    };
    let units = text.units();
    (2..=101).contains(&units.len())
        && (0x61..=0x7a).contains(&units[0])
        && units[1..]
            .iter()
            .all(|&unit| (0x61..=0x7a).contains(&unit) || (0x30..=0x39).contains(&unit) || unit == 0x5f)
}

impl Sched {
    /// `proofStoreWarning(message, error, shard)` (scheduler.js:455-461): the warning, a throw of the logger ignored.
    fn proof_store_warning(&self, message: &str, error: &V, shard: V) {
        let code = error.get_opt("code");
        let code = if proof_code(&if code.is_nullish() { V::str("") } else { code.clone() }) {
            code
        } else {
            V::str("native_job_proof_store_failed")
        };
        let details = V::object(vec![("shard", shard), ("code", code), ("reason", V::Str(super::error_message(error)))]);
        let _ = self.warn(&format!("[ManagedOrchestration] {message}"), details);
    }

    /// `findTask(taskId)`.
    pub(super) fn find_task(&self, id: &JsStr) -> Option<V> {
        self.tasks
            .borrow()
            .get(id)
            .or_else(|| self.proofs.entries.borrow().get(id).map(|entry| entry.get("task")))
    }

    /// `findEnvelope(taskId)`.
    pub(super) fn find_envelope(&self, id: &JsStr) -> Option<V> {
        self.result_envelopes
            .borrow()
            .get(id)
            .or_else(|| self.proofs.entries.borrow().get(id).map(|entry| entry.get("envelope")))
    }

    /// `setNativeJobProof(entry)` (scheduler.js:307).
    pub(super) fn set_native_job_proof(&self, entry: V) {
        let id = task_id(&entry.get("task"));
        let shard = shard_of(&entry.get("task").get("taskId"));
        self.proofs.entries.borrow_mut().set(id.clone(), entry);
        let mut ids = self.proofs.by_shard.borrow().get(&shard).unwrap_or_default();
        push_unique(&mut ids, id);
        self.proofs.by_shard.borrow_mut().set(shard, ids);
    }

    /// `deleteNativeJobProof(taskId)` (scheduler.js:313).
    pub(super) fn delete_native_job_proof(&self, id: &JsStr) -> bool {
        if !self.proofs.entries.borrow_mut().delete(id) {
            return false;
        }
        let shard = shard_of(&V::Str(id.clone()));
        let ids = self.proofs.by_shard.borrow().get(&shard);
        if let Some(mut ids) = ids {
            ids.retain(|known| known != id);
            if ids.is_empty() {
                self.proofs.by_shard.borrow_mut().delete(&shard);
            } else {
                self.proofs.by_shard.borrow_mut().set(shard, ids);
            }
        }
        true
    }

    /// `rehydrateNativeJobProofLocked(taskId)` (scheduler.js:876-885).
    pub(super) fn rehydrate_native_job_proof_locked(&self, id: &JsStr) {
        let entry = self.proofs.entries.borrow().get(id);
        let Some(entry) = entry else { return };
        if self.tasks.borrow().has(id) {
            return;
        }
        self.delete_native_job_proof(id);
        self.tasks.borrow_mut().set(id.clone(), clone_task(&entry.get("task")));
        self.result_envelopes.borrow_mut().set(id.clone(), V::from_tree(&tree(&entry.get("envelope"))));
        self.proofs.rehydrated.borrow_mut().set(id.clone(), entry);
    }

    /// `markProofShardDirty(taskId)` (scheduler.js:486).
    pub(super) fn mark_proof_shard_dirty(&self, id: &JsStr) {
        let shard = shard_of(&V::Str(id.clone()));
        if self.proofs.on_disk.borrow().get(&shard).is_some_and(|ids| ids.contains(id)) {
            self.proofs.dirty.borrow_mut().set(shard, true);
        }
    }

    /// `writeProofShardLocked(shard, added)` (scheduler.js:465-478).
    fn write_proof_shard_locked(self: &Rc<Self>, shard: JsStr, added: Vec<V>) -> P {
        let s = self.clone();
        async_fn(async move {
            let mut entries: OMap<V> = OMap::default();
            let listed = s.proofs.by_shard.borrow().get(&shard).unwrap_or_default();
            for id in listed {
                if let Some(entry) = s.proofs.entries.borrow().get(&id) {
                    entries.set(id, entry);
                } else {
                    refuse("a shard listing a proof the store no longer holds");
                }
            }
            let retained: Vec<(JsStr, V)> = {
                let (rehydrated, disposing) = (s.proofs.rehydrated.borrow(), s.proofs.disposing.borrow());
                let mut retained: Vec<(JsStr, V)> = rehydrated.keys().into_iter().zip(rehydrated.values()).collect();
                retained.extend(disposing.keys().into_iter().zip(disposing.values()));
                retained
            };
            for (id, entry) in retained {
                if shard_of(&V::Str(id.clone())) == shard {
                    entries.set(id, entry);
                }
            }
            for entry in added {
                entries.set(task_id(&entry.get("task")), entry);
            }
            let ids = entries.keys();
            let write = if !entries.is_empty() {
                let list = V::array(entries.values());
                let bytes = pol(proof_store::encode_managed_native_job_proof_shard(&Value::String(shard.clone()), &tree(&list)))?;
                let text = V::Str(JsStr::from(String::from_utf8_lossy(&bytes).into_owned()));
                let put = s.member(&s.persistence, "putNativeJobProofShard");
                Some(s.call_fn(&put, vec![V::Str(shard.clone()), text]))
            } else if s.proofs.on_disk.borrow().has(&shard) {
                let remove = s.member(&s.persistence, "removeNativeJobProofShard");
                Some(s.call_fn(&remove, vec![V::Str(shard.clone())]))
            } else {
                None
            };
            if let Some(written) = write {
                wait(written?).await?; // await scheduler.js:472 (or 473)
            }
            if !ids.is_empty() {
                s.proofs.on_disk.borrow_mut().set(shard.clone(), ids);
            } else {
                s.proofs.on_disk.borrow_mut().delete(&shard);
            }
            s.proofs.dirty.borrow_mut().delete(&shard);
            done(V::Undef)
        })
    }

    /// `flushProofShardsLocked()` (scheduler.js:480-485).
    pub(super) fn flush_proof_shards_locked(self: &Rc<Self>) -> P {
        let s = self.clone();
        async_fn(async move {
            let shards = s.proofs.dirty.borrow().keys();
            for shard in shards {
                if s.write_proof_shard_locked(shard, Vec::new()).await.is_err() {
                    // await scheduler.js:482
                    refuse("a failed shard cleanup (its warning; no recorded case reaches it)");
                }
            }
            done(V::Undef)
        })
    }

    /// `releaseNativeJobProofsLocked(compaction)` (scheduler.js:494-514): the entries moved to their shards.
    pub(super) fn release_native_job_proofs_locked(self: &Rc<Self>, compaction: V) -> P {
        let s = self.clone();
        async_fn(async move {
            let ids = compaction.get("proofTaskIds").items();
            let state = compaction.get("state");
            let envelopes = state.get("resultEnvelopes").items();
            let mut by_shard: OMap<Vec<V>> = OMap::default();
            for task in state.get("tasks").items() {
                if !ids.iter().any(|id| id.same(&task.get("taskId"))) {
                    continue;
                }
                let shard = shard_of(&task.get("taskId"));
                let envelope = envelopes
                    .iter()
                    .find(|envelope| envelope.get("taskId").same(&task.get("taskId")))
                    .cloned()
                    .unwrap_or(V::Undef);
                let input = V::object(vec![("task", task.clone()), ("envelope", envelope)]);
                let entry = match proof_store::decode_managed_native_job_proof(&tree(&input)) {
                    Ok(entry) => V::from_tree(&entry),
                    Err(_) => refuse("a proof that stays in the ledger (its warning; no recorded case reaches it)"),
                };
                let mut list = by_shard.get(&shard).unwrap_or_default();
                list.push(entry);
                by_shard.set(shard, list);
            }
            let mut moved: Vec<V> = Vec::new();
            for (shard, entries) in by_shard.keys().into_iter().zip(by_shard.values()) {
                match s.write_proof_shard_locked(shard.clone(), entries.clone()).await {
                    // await scheduler.js:510
                    Ok(_) => moved.extend(entries),
                    Err(error) => s.proof_store_warning("Native job proofs stay in the ledger", &error, V::Str(shard)),
                }
            }
            done(V::array(moved))
        })
    }

    /// After a save that moved proofs (scheduler.js:603-616): each leaves the ledger maps for the store.
    pub(super) fn settle_moved_proofs(self: &Rc<Self>, moved: &[V]) -> Result<(), V> {
        for entry in moved {
            let id = task_id(&entry.get("task"));
            let previous = self.tasks.borrow().get(&id);
            self.tasks.borrow_mut().delete(&id);
            self.result_envelopes.borrow_mut().delete(&id);
            self.set_native_job_proof(entry.clone());
            self.claims.borrow_mut().delete(&id);
            self.clear_task_timeout(&id)?;
            self.clear_reconciliation_retry(&id)?;
            self.clear_auto_resume_timer(&id)?;
            let rehydrated = self.proofs.rehydrated.borrow_mut().delete(&id);
            if !rehydrated && let Some(previous) = previous {
                self.queue_task_removal_publication(&previous)?;
            }
        }
        Ok(())
    }

    /// `loadNativeJobProofsLocked()` (scheduler.js:2285-2308).
    pub(super) fn load_native_job_proofs_locked(self: &Rc<Self>) -> P {
        let s = self.clone();
        async_fn(async move {
            let load = s.member(&s.persistence, "loadNativeJobProofShards");
            let shards = wait(s.call_fn(&load, Vec::new())?).await?; // await scheduler.js:2286
            if !shards.is_array() {
                refuse("the invalid_native_job_proof_store error (no recorded case reaches it)");
            }
            let mut decoded: OMap<V> = OMap::default();
            for row in shards.items() {
                let shard = row.get_opt("shard");
                let failure = if matches!(shard, V::Str(_)) && decoded.has(&js_str(&shard)) {
                    refuse("a duplicate native job proof shard (its warning and refusal; no recorded case reaches it)")
                } else {
                    match proof_store::decode_managed_native_job_proof_shard(&tree(&row.get_opt("value")), &tree(&shard)) {
                        Ok(entries) => {
                            let V::Str(key) = &shard else {
                                refuse("a decoded proof shard whose name is no string")
                            };
                            decoded.set(key.clone(), V::from_tree(&entries));
                            None
                        }
                        Err(error) => Some(pol::<()>(Err(error)).expect_err("a decode failure")),
                    }
                };
                if let Some(error) = failure {
                    // `row.shard.slice(0, 8)` of a string shard name.
                    let named = match &shard {
                        V::Str(text) => V::Str(JsStr::from_units(text.units().iter().take(8).copied().collect())),
                        _ => V::Undef,
                    };
                    s.proof_store_warning("Refused an invalid native job proof shard", &error, named);
                    return Err(s.error("invalid_native_job_proof_store", "a native job proof shard is invalid".into()));
                }
            }
            for (shard, entries) in decoded.keys().into_iter().zip(decoded.values()) {
                let ids = entries.items().iter().map(|entry| task_id(&entry.get("task"))).collect();
                s.proofs.on_disk.borrow_mut().set(shard, ids);
                for entry in entries.items() {
                    let task = entry.get("task");
                    let id = task_id(&task);
                    if s.tasks.borrow().has(&id) {
                        continue;
                    }
                    s.set_native_job_proof(entry.clone());
                    let key = index_key(&task.get("rootSessionId"), &task.get("idempotencyKey"));
                    let known = s.idempotency_index.borrow().contains_key(&key);
                    if !known {
                        s.idempotency_index.borrow_mut().insert(key, id);
                    }
                }
            }
            done(V::Undef)
        })
    }

    /// `listNativeJobProofTasks()` (scheduler.js:320).
    pub(super) fn native_job_proof_tasks(&self) -> Vec<V> {
        self.proofs.entries.borrow().values().iter().map(|entry| entry.get("task")).collect()
    }
}
