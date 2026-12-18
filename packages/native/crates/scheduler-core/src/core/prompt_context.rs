//! `withNativePromptContext(input, action)` (`scheduler.js:4451-4498`): the
//! host's native prompt runs inside the exclusive section with a snapshot of
//! the root's tasks and envelopes, a barrier reader and a prompt-observation
//! marker; the observations are saved together after the action. Every await
//! is marked `// await scheduler.js:N`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use devryan_js_layer::jobs::{Resolution, async_fn};
use devryan_scheduler_policy::envelope;

use super::{OMap, Op, P, R, Sched, clone_task, done, is_terminal, js_str, pol, refuse, task_id, tree, wait, with};
use crate::value::V;

impl Sched {
    /// `current()` (scheduler.js:4455-4463): the root's tasks, or the context's error.
    fn prompt_scope(&self, root: &V, directory: &V, authorize: &V, action: &V) -> R<Vec<V>> {
        let named = |value: &V| matches!(value, V::Str(text) if !text.is_empty());
        if !self.initialized.get() || self.shut_down.get() || !named(root) || !named(directory) || !authorize.is_function() || !action.is_function() {
            return Err(self.error("native_prompt_context_unavailable", "Native prompt context is unavailable".into()));
        }
        let scoped: Vec<V> = self
            .tasks
            .borrow()
            .values()
            .into_iter()
            .filter(|task| task.get("rootSessionId").same(root))
            .collect();
        if scoped.iter().any(|task| !task.get("directory").same(directory) || self.removal_held(task)) {
            return Err(self.error("native_prompt_context_fenced", "Native prompt context scope is fenced".into()));
        }
        Ok(scoped)
    }

    /// The member `withNativePromptContext(input, action)`.
    pub(super) fn with_native_prompt_context(self: &Rc<Self>, input: V, action: V) -> P {
        let s = self.clone();
        async_fn(async move {
            // `input?.rootSessionId`, `input?.directory`, `input?.authorize`, read in that order (a host object's members).
            let read = |key: &str| if input.is_nullish() { V::Undef } else { s.member(&input, key) };
            let (root, directory, authorize) = (read("rootSessionId"), read("directory"), read("authorize"));
            s.initialize()?.await?; // await scheduler.js:4453
            if !authorize.is_function() {
                refuse("withNativePromptContext without an authorize function (a TypeError at its call)");
            }
            let inner = s.clone();
            let operation: Op = Box::new(move || Ok(inner.prompt_context_locked(root, directory, authorize, action)));
            Ok(Resolution::Promise(s.run_exclusive(operation)?))
        })
    }

    /// The exclusive operation (scheduler.js:4454-4497).
    fn prompt_context_locked(self: &Rc<Self>, root: V, directory: V, authorize: V, action: V) -> P {
        let s = self.clone();
        async_fn(async move {
            wait(s.call_fn(&authorize, Vec::new())?).await?; // await scheduler.js:4464
            let scoped = s.prompt_scope(&root, &directory, &authorize, &action)?;
            let pending: Rc<RefCell<OMap<V>>> = Rc::new(RefCell::new(OMap::default()));
            let envelopes: Vec<V> = scoped.iter().filter_map(|task| s.result_envelopes.borrow().get(&task_id(task))).collect();
            let active = Rc::new(Cell::new(true));
            // readBarrier(scope) (scheduler.js:4469-4477)
            let read_barrier = {
                let (s, active, root, directory, authorize, action) =
                    (s.clone(), active.clone(), root.clone(), directory.clone(), authorize.clone(), action.clone());
                V::func("readBarrier", move |args| {
                    let scope = args.first().cloned().unwrap_or(V::Undef);
                    let (s, active, root, directory, authorize, action) =
                        (s.clone(), active.clone(), root.clone(), directory.clone(), authorize.clone(), action.clone());
                    Ok(V::Promise(async_fn(async move {
                        // `scope?.rootSessionId`, `scope?.directory`: reads of a host object (O0h: a scope the test hands
                        // in, such as its own input, crosses as one), each only when the check before it passed.
                        let member = |key: &str| if scope.is_nullish() { V::Undef } else { s.member(&scope, key) };
                        let exact = || -> R<()> {
                            if !active.get() || !member("rootSessionId").same(&root) || !member("directory").same(&directory) {
                                return Err(s.error("native_prompt_context_fenced", "Native prompt barrier scope is fenced".into()));
                            }
                            s.prompt_scope(&root, &directory, &authorize, &action)?;
                            Ok(())
                        };
                        exact()?;
                        wait(s.call_fn(&authorize, Vec::new())?).await?; // await scheduler.js:4475
                        exact()?;
                        let (state, ids) = s.dispatch_barrier_locked(&root)?;
                        done(V::object(vec![("state", V::str(state)), ("taskIds", V::array(ids))]))
                    })))
                })
            };
            // markPromptObserved({ taskId, attempt, sequence }) (scheduler.js:4478-4486)
            let mark = {
                let (s, scoped, pending, root, directory) = (s.clone(), scoped.clone(), pending.clone(), root.clone(), directory.clone());
                V::func("markPromptObserved", move |args| {
                    let input = args.first().cloned().unwrap_or(V::Undef);
                    if !matches!(input, V::Obj(_)) {
                        refuse("markPromptObserved without a plain object (a TypeError at destructuring)");
                    }
                    let (id, attempt, sequence) = (input.get("taskId"), input.get("attempt"), input.get("sequence"));
                    let task = scoped.iter().find(|task| task.get("taskId").same(&id)).cloned();
                    let envelope = if matches!(id, V::Str(_)) {
                        s.result_envelopes.borrow().get(&js_str(&id))
                    } else {
                        None
                    };
                    let fits = match (&task, &envelope) {
                        (Some(task), Some(envelope)) => {
                            envelope.get("attempt").same(&attempt)
                                && task.get("attempt").same(&attempt)
                                && envelope.get("sequence").same(&sequence)
                                && envelope.get("rootSessionId").same(&root)
                                && envelope.get("directory").same(&directory)
                                && is_terminal(task)
                        }
                        _ => false,
                    };
                    if !fits {
                        return Err(s.error("native_prompt_context_revision_conflict", "Native prompt context revision changed".into()));
                    }
                    let envelope = envelope.expect("checked");
                    let observed = V::object(vec![("attempt", attempt), ("sequence", sequence), ("observedAt", V::Num(s.now()?))]);
                    let next = with(&envelope, vec![("promptObserved", observed)]);
                    pol(envelope::validate_managed_task_result_envelope(&tree(&next)))?;
                    pending.borrow_mut().set(js_str(&id), next);
                    Ok(V::Undef)
                })
            };
            let context = V::object(vec![
                ("tasks", V::array(scoped.iter().map(clone_task).collect())),
                ("envelopes", V::array(envelopes.iter().map(|envelope| V::from_tree(&tree(envelope))).collect())),
                ("readBarrier", read_barrier),
                ("markPromptObserved", mark),
            ]);
            let value = match s.call_fn(&action, vec![context]) {
                Ok(answer) => wait(answer).await, // await scheduler.js:4468
                Err(error) => Err(error),
            };
            active.set(false); // finally, scheduler.js:4487
            let value = value?;
            wait(s.call_fn(&authorize, Vec::new())?).await?; // await scheduler.js:4488
            s.prompt_scope(&root, &directory, &authorize, &action)?;
            if !pending.borrow().is_empty() {
                let ids = pending.borrow().keys();
                let previous: Vec<(super::JsStr, Option<V>)> = ids.iter().map(|id| (id.clone(), s.result_envelopes.borrow().get(id))).collect();
                for id in &ids {
                    let next = pending.borrow().get(id).expect("listed");
                    s.result_envelopes.borrow_mut().set(id.clone(), next);
                }
                if let Err(error) = s.persist_locked().await {
                    // await scheduler.js:4492
                    for (id, envelope) in previous {
                        match envelope {
                            Some(envelope) => s.result_envelopes.borrow_mut().set(id, envelope),
                            None => refuse("a prompt observation of an envelope that went away"),
                        }
                    }
                    return Err(error);
                }
            }
            done(value)
        })
    }
}
