//! The waits (`scheduler.js:2854-3109`): `waitForTask` with its signal and
//! its wait slice, `waitForResultCommit`, `waitForAnyTask` (the managed-wait
//! cursor and the collection waiters), `waitForResultAction` and
//! `waitForDispatchBarrier`; the notifications that settle them
//! (`notifyResultActionWaiters`, `notifyResultCollectionWaiters`) and their
//! rejection at shutdown; and the projections of `managed-wait.js` the waits
//! answer with. A wait's signal is the host's (protocol version 2): its state
//! is read where the JavaScript reads `signal?.aborted`, and its listeners
//! run when the host aborts it. Every await is marked `// await
//! scheduler.js:N`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use devryan_js_layer::jobs::{Promise, Resolution, Resolvers, async_fn};
use devryan_js_layer::js::{self, JsStr, Value};

use super::{OMap, Op, P, R, Sched, Waiter, clone_task, done, is_terminal, js_str, js_trim, refuse, resume, task_id, tree};
use crate::value::{HostSignal, Props, V};

const CURSOR_PREFIX: &str = "dvr_wait_v2:";
const LEGACY_CURSOR_PREFIX: &str = "dvr_wait_v1:";

// ------------------------------------------------------------------ signals

/// `signal?.aborted` of a wait's signal: the host's signal's state; a nullish signal is not aborted.
pub(super) fn aborted(signal: &V) -> bool {
    match signal {
        V::Undef | V::Null => false,
        V::HostSignal(signal) => signal.0.aborted.get(),
        _ => refuse("a wait whose signal is no abort signal of the host"),
    }
}

/// `signal?.throwIfAborted()` of a host signal: its reason, when it is aborted.
pub(super) fn throw_if_aborted(signal: &V) -> Result<(), V> {
    if !aborted(signal) {
        return Ok(());
    }
    match signal {
        V::HostSignal(signal) => Err(signal.0.reason.borrow().clone()),
        _ => Ok(()),
    }
}

/// `signal.reason ?? new Error(message)`.
fn reason_or(signal: &V, message: &str) -> V {
    let reason = match signal {
        V::HostSignal(signal) => signal.0.reason.borrow().clone(),
        _ => V::Undef,
    };
    if reason.is_nullish() {
        V::error("Error", message, Props::new())
    } else {
        reason
    }
}

/// `signal?.addEventListener('abort', onAbort, { once: true })`, kept so `settle` can remove it.
fn listen(signal: &V, held: &RefCell<Option<(HostSignal, u64)>>, on_abort: Rc<dyn Fn()>) {
    if let V::HostSignal(signal) = signal {
        let handle = signal.add_abort_listener(on_abort);
        *held.borrow_mut() = Some((signal.clone(), handle));
    }
}

/// `signal?.removeEventListener('abort', onAbort)`.
fn unlisten(held: &RefCell<Option<(HostSignal, u64)>>) {
    if let Some((signal, handle)) = held.borrow().as_ref() {
        signal.remove_abort_listener(*handle);
    }
}

/// `Number.isSafeInteger(value)`.
fn is_safe_integer(value: &V) -> bool {
    matches!(value, V::Num(n) if n.is_finite() && n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0)
}

fn type_error(message: &str) -> V {
    V::error("TypeError", message, Props::new())
}

fn range_error(message: &str) -> V {
    V::error("RangeError", message, Props::new())
}

/// `typeof value === 'string' && value.trim()`.
fn non_blank(value: &V) -> bool {
    matches!(value, V::Str(text) if !js_trim(text).is_empty())
}

// ------------------------------------------------------------------ the waiters of collections and commits

/// What a collection or commit waiter projects (`snapshot`) and when it may answer (`canReturn`).
enum Scope {
    /// `waitForAnyTask`: the root, its task IDs (deduplicated), the cursor and `until`.
    Collection { root: V, ids: Vec<JsStr>, after: V, settled_only: bool },
    /// `waitForResultCommit`: the directory and the cursor.
    Commit { directory: V, after: V },
}

/// A collection or commit waiter (`{ check, reject }` with its promise's settle, scheduler.js:2948-2963, 3005-3024).
pub(super) struct Watch {
    scope: Scope,
    resolvers: Resolvers<V, V>,
    settled: Cell<bool>,
    timer: RefCell<Option<V>>,
    abort: RefCell<Option<(HostSignal, u64)>>,
}

/// One result action waiter (scheduler.js:3058-3088).
pub(super) struct ActionWaiter {
    resolvers: Resolvers<V, V>,
    settled: Cell<bool>,
    abort: RefCell<Option<(HostSignal, u64)>>,
}

/// The waiters of results and commits (`resultActionWaiters`, `resultCollectionWaiters`, `resultCommitWaiters`).
#[derive(Default)]
pub(super) struct Waits {
    pub(super) actions: RefCell<OMap<Vec<Rc<ActionWaiter>>>>,
    pub(super) collections: RefCell<OMap<Vec<Rc<Watch>>>>,
    pub(super) commits: RefCell<Vec<Rc<Watch>>>,
}

impl Waits {
    /// The count `getDiagnostics` reports with the task waiters.
    pub(super) fn count(&self) -> usize {
        self.actions.borrow().values().iter().map(Vec::len).sum::<usize>()
            + self.collections.borrow().values().iter().map(Vec::len).sum::<usize>()
            + self.commits.borrow().len()
    }
}

impl Sched {
    // -------------------------------------------------------------- waitForTask

    /// `waitForTask(taskId, { signal, timeoutMs } = {})` (scheduler.js:2854-2930).
    pub(super) fn wait_for_task(self: &Rc<Self>, id: V, options: V) -> R<V> {
        if matches!(options, V::Null) {
            refuse("waitForTask with null options (a TypeError at destructuring)");
        }
        let (signal, timeout) = if options.is_nullish() {
            (V::Undef, V::Undef)
        } else {
            (self.member(&options, "signal"), self.member(&options, "timeoutMs"))
        };
        let s = self.clone();
        Ok(V::Promise(async_fn(async move {
            let timeout_ms = match timeout {
                V::Undef => None,
                V::Num(ms) if ms.is_finite() && ms > 0.0 => Some(ms),
                _ => return Err(range_error("timeoutMs must be a positive finite number")),
            };
            s.ensure_initialized().await?; // await scheduler.js:2859
            if s.shut_down.get() {
                return Err(s.error("scheduler_shut_down", "managed orchestration scheduler is shut down".into()));
            }
            let key = js_str(&id);
            let task = if matches!(id, V::Str(_)) { s.tasks.borrow().get(&key) } else { None };
            let Some(task) = task else {
                return Err(s.error("task_not_found", format!("managed task {key} was not found")));
            };
            if is_terminal(&task) {
                return done(clone_task(&task));
            }
            if aborted(&signal) {
                return Err(reason_or(&signal, "Task wait aborted"));
            }
            // `await new Promise(…)`: the waiter registers synchronously after the terminal check.
            let (promise, resolvers) = Promise::<V, V>::with_resolvers();
            let waiter = Rc::new(Waiter {
                resolvers,
                timer: RefCell::new(None),
                settled: Cell::new(false),
                abort: RefCell::new(None),
            });
            let mut list = s.task_waiters.borrow().get(&key).unwrap_or_default();
            list.push(waiter.clone());
            s.task_waiters.borrow_mut().set(key.clone(), list);
            let (w, held, task_key, abort_signal) = (s.clone(), waiter.clone(), key.clone(), signal.clone());
            listen(
                &signal,
                &waiter.abort,
                Rc::new(move || {
                    // onAbort: removeWaiter(), then the rejection.
                    w.remove_task_waiter(&task_key, &held);
                    if w.settle_waiter(&held, Err(reason_or(&abort_signal, "Task wait aborted"))).is_err() {
                        refuse("a task wait's abort whose settlement threw");
                    }
                }),
            );
            if let Some(ms) = timeout_ms {
                let (w, held, task_key) = (s.clone(), waiter.clone(), key.clone());
                // onWaitTimeout (scheduler.js:2905-2916): the wait slice ends with the latest task.
                let callback = V::func("onWaitTimeout", move |_| {
                    w.remove_task_waiter(&task_key, &held);
                    let latest = w.tasks.borrow().get(&task_key);
                    match latest {
                        None => w.settle_waiter(&held, Err(w.error("task_not_found", format!("managed task {task_key} was not found"))))?,
                        Some(latest) => w.settle_waiter(&held, Ok(clone_task(&latest)))?,
                    }
                    Ok(V::Undef)
                });
                match s.set_timer(callback, ms) {
                    Ok(handle) => {
                        *waiter.timer.borrow_mut() = Some(handle);
                        if waiter.settled.get() {
                            refuse("a task wait settled while its wait slice was set (no recorded case reaches it)");
                        }
                    }
                    // A throw in the executor rejects the promise itself (not through settle).
                    Err(error) => waiter.resolvers.reject(error),
                }
            }
            let value = promise.await?; // await scheduler.js:2872
            done(value)
        })))
    }

    /// `removeWaiter()` of a task waiter (scheduler.js:2889-2892).
    fn remove_task_waiter(&self, key: &JsStr, waiter: &Rc<Waiter>) {
        let list = self.task_waiters.borrow().get(key);
        let Some(mut list) = list else { return };
        list.retain(|held| !Rc::ptr_eq(held, waiter));
        if list.is_empty() {
            self.task_waiters.borrow_mut().delete(key);
        } else {
            self.task_waiters.borrow_mut().set(key.clone(), list);
        }
    }

    /// `notifyTaskWaiters(task)` (scheduler.js:670-675).
    pub(super) fn notify_task_waiters(&self, task: &V) -> R<()> {
        let waiters = self.task_waiters.borrow_mut().remove(&task_id(task));
        for waiter in waiters.unwrap_or_default() {
            self.settle_waiter(&waiter, Ok(clone_task(task)))?;
        }
        Ok(())
    }

    /// `settle(callback, value)` of a task waiter (scheduler.js:2882-2888): once; the abort listener removed and
    /// the wait-slice timer cleared first.
    pub(super) fn settle_waiter(&self, waiter: &Waiter, outcome: R<V>) -> R<()> {
        if waiter.settled.replace(true) {
            return Ok(());
        }
        unlisten(&waiter.abort);
        let timer = waiter.timer.borrow_mut().take();
        if let Some(timer) = timer {
            self.cancel(timer)?;
        }
        match outcome {
            Ok(value) => waiter.resolvers.fulfill(value),
            Err(error) => waiter.resolvers.reject(error),
        }
        Ok(())
    }

    // -------------------------------------------------------------- waitForResultCommit

    /// `waitForResultCommit({ directory, afterCursor, signal, timeoutMs } = {})` (scheduler.js:2932-2972).
    pub(super) fn wait_for_result_commit(self: &Rc<Self>, options: V) -> R<V> {
        if matches!(options, V::Null) {
            refuse("waitForResultCommit(null) (a TypeError at destructuring)");
        }
        let read = |key: &str| if options.is_nullish() { V::Undef } else { self.member(&options, key) };
        let (directory, after, signal, timeout) = (read("directory"), read("afterCursor"), read("signal"), read("timeoutMs"));
        let s = self.clone();
        Ok(V::Promise(async_fn(async move {
            if !non_blank(&directory) {
                return Err(type_error("directory is required"));
            }
            if !matches!(timeout, V::Undef) && (!is_safe_integer(&timeout) || timeout.as_num().is_some_and(|ms| ms < 1.0)) {
                return Err(range_error("timeoutMs must be a positive safe integer"));
            }
            s.ensure_initialized().await?; // await scheduler.js:2937
            let inner = s.clone();
            let operation: Op = Box::new(move || inner.register_watch(Scope::Commit { directory, after }, signal, timeout, "Result watch aborted"));
            let registered = s.run_exclusive(operation)?.await?; // await scheduler.js:2938
            s.answer_registered(registered).await
        })))
    }

    // -------------------------------------------------------------- waitForAnyTask

    /// `waitForAnyTask({ rootSessionId, taskIds, afterCursor, signal, timeoutMs, until } = {})` (scheduler.js:2974-3035).
    pub(super) fn wait_for_any_task(self: &Rc<Self>, options: V) -> R<V> {
        if matches!(options, V::Null) {
            refuse("waitForAnyTask(null) (a TypeError at destructuring)");
        }
        let read = |key: &str| if options.is_nullish() { V::Undef } else { self.member(&options, key) };
        let (root, ids, after, signal, timeout, until) = (
            read("rootSessionId"),
            read("taskIds"),
            read("afterCursor"),
            read("signal"),
            read("timeoutMs"),
            read("until"),
        );
        let s = self.clone();
        Ok(V::Promise(async_fn(async move {
            if !non_blank(&root) {
                return Err(type_error("rootSessionId is required"));
            }
            let items = ids.items();
            if !ids.is_array() || items.is_empty() || items.iter().any(|id| !non_blank(id)) {
                return Err(type_error("taskIds must contain managed task identifiers"));
            }
            if !matches!(timeout, V::Undef) && (!is_safe_integer(&timeout) || timeout.as_num().is_some_and(|ms| ms < 1.0)) {
                return Err(range_error("timeoutMs must be a positive safe integer"));
            }
            if !matches!(until, V::Undef) && !until.is_str("settled") {
                return Err(type_error("until must be settled"));
            }
            s.ensure_initialized().await?; // await scheduler.js:2983
            let inner = s.clone();
            let settled_only = until.is_str("settled");
            let operation: Op = Box::new(move || {
                if inner.shut_down.get() {
                    return Err(inner.error("scheduler_shut_down", "managed orchestration scheduler is shut down".into()));
                }
                if aborted(&signal) {
                    return Err(reason_or(&signal, "Task wait aborted"));
                }
                // `[...new Set(taskIds)]`, each a task of this root.
                let mut unique: Vec<JsStr> = Vec::new();
                for id in &items {
                    let id = js_str(id);
                    if !unique.contains(&id) {
                        unique.push(id);
                    }
                }
                for id in &unique {
                    let task = inner.tasks.borrow().get(id);
                    let Some(task) = task else {
                        return Err(inner.error("task_not_found", format!("managed task {id} was not found")));
                    };
                    if !task.get("rootSessionId").same(&root) {
                        return Err(inner.error("task_scope_mismatch", "managed wait tasks must belong to the requested root".into()));
                    }
                }
                inner.register_watch(
                    Scope::Collection {
                        root,
                        ids: unique,
                        after,
                        settled_only,
                    },
                    signal,
                    timeout,
                    "Task wait aborted",
                )
            });
            let registered = s.run_exclusive(operation)?.await?; // await scheduler.js:2986
            s.answer_registered(registered).await
        })))
    }

    /// `return registered.promise ? await registered.promise : registered.value` (scheduler.js:2971, 3034).
    async fn answer_registered(self: &Rc<Self>, registered: V) -> R<Resolution<V, V>> {
        match registered.get("promise") {
            V::Promise(promise) => {
                let value = promise.await?; // await scheduler.js:2971 (waitForResultCommit), 3034 (waitForAnyTask)
                done(value)
            }
            _ => done(registered.get("value")),
        }
    }

    /// The exclusive section of both watches (scheduler.js:2938-2970, 2986-3033), from after its argument checks: the
    /// initial snapshot answers at once when it may; otherwise the waiter is registered, with its abort listener and
    /// its timer, and its promise returned.
    fn register_watch(self: &Rc<Self>, scope: Scope, signal: V, timeout: V, abort_message: &'static str) -> R<P> {
        if let Scope::Commit { .. } = scope {
            if self.shut_down.get() {
                return Err(self.error("scheduler_shut_down", "managed orchestration scheduler is shut down".into()));
            }
            if aborted(&signal) {
                return Err(reason_or(&signal, abort_message));
            }
        }
        let initial = self.watch_snapshot(&scope)?;
        if can_return(&scope, &initial) {
            return Ok(devryan_js_layer::jobs::value(V::object(vec![("value", initial)])));
        }
        let (promise, resolvers) = Promise::<V, V>::with_resolvers();
        let watch = Rc::new(Watch {
            scope,
            resolvers,
            settled: Cell::new(false),
            timer: RefCell::new(None),
            abort: RefCell::new(None),
        });
        match &watch.scope {
            Scope::Collection { root, .. } => {
                let key = js_str(root);
                let mut list = self.waits.collections.borrow().get(&key).unwrap_or_default();
                list.push(watch.clone());
                self.waits.collections.borrow_mut().set(key, list);
            }
            Scope::Commit { .. } => self.waits.commits.borrow_mut().push(watch.clone()),
        }
        let (w, held, abort_signal) = (self.clone(), watch.clone(), signal.clone());
        listen(
            &signal,
            &watch.abort,
            Rc::new(move || {
                // onAbort: `waiter.reject(signal.reason ?? new Error(message))`
                if w.settle_watch(&held, Err(reason_or(&abort_signal, abort_message))).is_err() {
                    refuse("a watch's abort whose settlement threw");
                }
            }),
        );
        if let V::Num(ms) = timeout {
            let (w, held) = (self.clone(), watch.clone());
            // `void runExclusive(() => settle(resolve, snapshot())).catch((error) => waiter.reject(error))`
            let callback = V::func("", move |_| {
                let (inner, watch) = (w.clone(), held.clone());
                let operation: Op = Box::new(move || {
                    let value = inner.watch_snapshot(&watch.scope)?;
                    inner.settle_watch(&watch, Ok(value))?;
                    Ok(devryan_js_layer::jobs::value(V::Undef))
                });
                let result = w.run_exclusive(operation)?;
                let _ = result.catch(move |_| refuse("a watch's timed snapshot that failed (no recorded case reaches it)"));
                Ok(V::Undef)
            });
            let handle = self.set_timer(callback, ms)?;
            *watch.timer.borrow_mut() = Some(handle);
        }
        Ok(devryan_js_layer::jobs::value(V::object(vec![("promise", V::Promise(promise))])))
    }

    /// `settle(callback, value)` of a watch: once; out of its collection, its timer cancelled (even one that
    /// fired), its abort listener removed, then the callback.
    fn settle_watch(&self, watch: &Rc<Watch>, outcome: R<V>) -> R<()> {
        if watch.settled.replace(true) {
            return Ok(());
        }
        match &watch.scope {
            Scope::Collection { root, .. } => {
                let key = js_str(root);
                let list = self.waits.collections.borrow().get(&key);
                if let Some(mut list) = list {
                    list.retain(|held| !Rc::ptr_eq(held, watch));
                    if list.is_empty() {
                        self.waits.collections.borrow_mut().delete(&key);
                    } else {
                        self.waits.collections.borrow_mut().set(key, list);
                    }
                }
            }
            Scope::Commit { .. } => self.waits.commits.borrow_mut().retain(|held| !Rc::ptr_eq(held, watch)),
        }
        let timer = watch.timer.borrow().clone();
        if let Some(timer) = timer {
            self.cancel(timer)?;
        }
        unlisten(&watch.abort);
        match outcome {
            Ok(value) => watch.resolvers.fulfill(value),
            Err(error) => watch.resolvers.reject(error),
        }
        Ok(())
    }

    /// A watch's `snapshot()`.
    fn watch_snapshot(&self, scope: &Scope) -> R<V> {
        let envelopes = self.result_envelopes.borrow().values();
        let all = self.tasks.borrow().values();
        match scope {
            Scope::Collection { root, ids, after, .. } => {
                let tasks: Vec<V> = ids.iter().filter_map(|id| self.tasks.borrow().get(id)).collect();
                project_managed_wait_snapshot(root, &tasks, &envelopes, after, &all)
            }
            Scope::Commit { directory, after } => project_managed_commit_snapshot(directory, &all, &envelopes, after),
        }
    }

    /// `waiter.check()` of each collection waiter of the root, then of each commit waiter (`notifyResultCollectionWaiters`,
    /// scheduler.js:685-688), over copies of the lists.
    pub(super) fn notify_result_collection_waiters(&self, root: &V) -> R<()> {
        let collections = self.waits.collections.borrow().get(&js_str(root)).unwrap_or_default();
        let commits = self.waits.commits.borrow().clone();
        for watch in collections {
            self.check_watch(&watch)?;
        }
        for watch in commits {
            self.check_watch(&watch)?;
        }
        Ok(())
    }

    fn check_watch(&self, watch: &Rc<Watch>) -> R<()> {
        let value = self.watch_snapshot(&watch.scope)?;
        if can_return(&watch.scope, &value) {
            self.settle_watch(watch, Ok(value))?;
        }
        Ok(())
    }

    // -------------------------------------------------------------- waitForResultAction

    /// `waitForResultAction(taskId, { signal } = {})` (scheduler.js:3037-3090).
    pub(super) fn wait_for_result_action(self: &Rc<Self>, id: V, options: V) -> R<V> {
        if matches!(options, V::Null) {
            refuse("waitForResultAction with null options (a TypeError at destructuring)");
        }
        let signal = if options.is_nullish() { V::Undef } else { self.member(&options, "signal") };
        let s = self.clone();
        Ok(V::Promise(async_fn(async move {
            s.ensure_initialized().await?; // await scheduler.js:3038
            if s.shut_down.get() {
                return Err(s.error("scheduler_shut_down", "managed orchestration scheduler is shut down".into()));
            }
            let key = js_str(&id);
            if !matches!(id, V::Str(_)) || !s.tasks.borrow().has(&key) {
                return Err(s.error("task_not_found", format!("managed task {key} was not found")));
            }
            let envelope = s.result_envelopes.borrow().get(&key);
            let Some(envelope) = envelope else {
                return Err(s.error("result_not_found", format!("managed task result {key} was not found")));
            };
            if !matches!(envelope.get("action"), V::Null) {
                return done(V::from_tree(&tree(&envelope)));
            }
            if aborted(&signal) {
                return Err(reason_or(&signal, "Result action wait aborted"));
            }
            let (promise, resolvers) = Promise::<V, V>::with_resolvers();
            let waiter = Rc::new(ActionWaiter {
                resolvers,
                settled: Cell::new(false),
                abort: RefCell::new(None),
            });
            let mut list = s.waits.actions.borrow().get(&key).unwrap_or_default();
            list.push(waiter.clone());
            s.waits.actions.borrow_mut().set(key.clone(), list);
            let (w, held, abort_signal) = (s.clone(), waiter.clone(), signal.clone());
            listen(
                &signal,
                &waiter.abort,
                Rc::new(move || {
                    // onAbort: removeWaiter(), then the rejection.
                    let list = w.waits.actions.borrow().get(&key);
                    if let Some(mut list) = list {
                        list.retain(|other| !Rc::ptr_eq(other, &held));
                        if list.is_empty() {
                            w.waits.actions.borrow_mut().delete(&key);
                        } else {
                            w.waits.actions.borrow_mut().set(key.clone(), list);
                        }
                    }
                    settle_action(&held, Err(reason_or(&abort_signal, "Result action wait aborted")));
                }),
            );
            let value = promise.await?; // await scheduler.js:3057
            done(value)
        })))
    }

    /// `notifyResultActionWaiters(envelope)` (scheduler.js:677-683): each waiter its own `structuredClone`.
    pub(super) fn notify_result_action_waiters(&self, envelope: &V) {
        if matches!(envelope.get("action"), V::Null) {
            return;
        }
        let waiters = self.waits.actions.borrow_mut().remove(&task_id(envelope));
        for waiter in waiters.unwrap_or_default() {
            settle_action(&waiter, Ok(V::from_tree(&tree(envelope))));
        }
    }

    // -------------------------------------------------------------- waitForDispatchBarrier

    /// `waitForDispatchBarrier(rootSessionId, { signal } = {})` (scheduler.js:3092-3109).
    pub(super) fn wait_for_dispatch_barrier(self: &Rc<Self>, root: V, options: V) -> R<V> {
        if matches!(options, V::Null) {
            refuse("waitForDispatchBarrier with null options (a TypeError at destructuring)");
        }
        let signal = if options.is_nullish() { V::Undef } else { self.member(&options, "signal") };
        let s = self.clone();
        Ok(V::Promise(async_fn(async move {
            s.ensure_initialized().await?; // await scheduler.js:3093
            if !non_blank(&root) {
                return Err(s.error("missing_root_session_id", "rootSessionId is required".into()));
            }
            loop {
                if aborted(&signal) {
                    return Err(reason_or(&signal, "Dispatch barrier wait aborted"));
                }
                let (state, ids) = s.dispatch_barrier_locked(&root)?;
                if state == "clear" || state == "awaiting_acknowledgement" {
                    return done(V::object(vec![("state", V::str(state)), ("taskIds", V::array(ids))]));
                }
                if !ids.is_empty() {
                    let mut waits = Vec::new();
                    for id in ids {
                        let options = V::object(vec![("signal", signal.clone())]);
                        let wait = match s.wait_for_task(id, options)? {
                            V::Promise(promise) => promise,
                            other => devryan_js_layer::jobs::value(other),
                        };
                        waits.push(Resolution::Promise(wait));
                    }
                    Promise::all(waits).await?; // await scheduler.js:3105
                    continue;
                }
                refuse("a dispatch barrier active with no task (the JavaScript loops)");
            }
        })))
    }

    // -------------------------------------------------------------- shutdown

    /// The waiters' rejection at shutdown (scheduler.js:3372-3388), with the one shutdown error: the task waiters, the
    /// collection waiters, the commit waiters, then the action waiters; each map cleared after.
    pub(super) fn reject_waiters_at_shutdown(&self, error: &V) -> R<()> {
        let tasks = self.task_waiters.borrow().values();
        for waiters in tasks {
            for waiter in waiters {
                self.settle_waiter(&waiter, Err(error.clone()))?;
            }
        }
        self.task_waiters.borrow_mut().clear();
        let collections = self.waits.collections.borrow().values();
        for waiters in collections {
            for watch in waiters {
                self.settle_watch(&watch, Err(error.clone()))?;
            }
        }
        self.waits.collections.borrow_mut().clear();
        let commits = self.waits.commits.borrow().clone();
        for watch in commits {
            self.settle_watch(&watch, Err(error.clone()))?;
        }
        let actions = self.waits.actions.borrow().values();
        for waiters in actions {
            for waiter in waiters {
                settle_action(&waiter, Err(error.clone()));
            }
        }
        self.waits.actions.borrow_mut().clear();
        Ok(())
    }
}

/// `settle(callback, value)` of a result action waiter (scheduler.js:3060-3065).
fn settle_action(waiter: &ActionWaiter, outcome: R<V>) {
    if waiter.settled.replace(true) {
        return;
    }
    unlisten(&waiter.abort);
    match outcome {
        Ok(value) => waiter.resolvers.fulfill(value),
        Err(error) => waiter.resolvers.reject(error),
    }
}

/// `canReturn(value)` of a watch.
fn can_return(scope: &Scope, value: &V) -> bool {
    match scope {
        Scope::Commit { .. } => value.get("cursorReset").truthy() || !value.get("rootSessionIds").items().is_empty(),
        Scope::Collection { settled_only, .. } => {
            if value.get("cursorReset").truthy() || value.get("settled").truthy() {
                return true;
            }
            let changed = value.get("changedTaskIds").items();
            if *settled_only {
                value
                    .get("attention")
                    .items()
                    .iter()
                    .any(|item| changed.iter().any(|id| id.same(&item.get("taskId"))))
            } else {
                !changed.is_empty()
            }
        }
    }
}

// ------------------------------------------------------------------ managed-wait.js

/// `selectedScope(taskIds)`: the IDs deduplicated and sorted by code units, or null.
fn selected_scope(ids: Option<&[V]>) -> Option<Vec<JsStr>> {
    let ids = ids?;
    let mut unique: Vec<JsStr> = Vec::new();
    for id in ids {
        let id = js_str(id);
        if !unique.contains(&id) {
            unique.push(id);
        }
    }
    unique.sort_by(|a, b| a.units().cmp(b.units()));
    Some(unique)
}

/// `encodeURIComponent(text)` of a JSON text (well formed: `JSON.stringify` escapes lone surrogates).
fn encode_uri_component(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &byte in bytes {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `createManagedWaitCursor(rootSessionId, envelope, taskIds = null)` (managed-wait.js:18-22).
fn create_managed_wait_cursor(root: &V, envelope: Option<&V>, ids: Option<&[V]>) -> R<V> {
    let sequence = envelope
        .map(|envelope| envelope.get("sequence"))
        .filter(|value| !value.is_nullish())
        .unwrap_or(V::Num(0.0));
    let id = envelope
        .map(|envelope| envelope.get("envelopeId"))
        .filter(|value| !value.is_nullish())
        .unwrap_or(V::Null);
    let scope = match selected_scope(ids) {
        None => Value::Null,
        Some(ids) => Value::Array(ids.into_iter().map(Value::String).collect()),
    };
    let list = Value::Array(vec![tree(root), tree(&sequence), tree(&id), scope]);
    let Ok(Some(text)) = js::stringify_utf8(&list) else {
        refuse("a managed wait cursor that does not stringify")
    };
    Ok(V::str(&format!("{CURSOR_PREFIX}{}", encode_uri_component(&text))))
}

/// `decodeURIComponent(text)` (ECMA-262 Decode with an empty reserved set): `None` where it throws a URIError (a `%`
/// not followed by two hex digits, a byte that starts no UTF-8 sequence, a sequence cut short, overlong, a surrogate
/// or past U+10FFFF).
fn decode_uri_component(units: &[u16]) -> Option<Vec<u16>> {
    let hex = |unit: u16| char::from_u32(u32::from(unit)).and_then(|c| c.to_digit(16));
    let byte_at = |at: usize| -> Option<u8> {
        if units.get(at) != Some(&u16::from(b'%')) {
            return None;
        }
        let (high, low) = (hex(*units.get(at + 1)?)?, hex(*units.get(at + 2)?)?);
        Some((high * 16 + low) as u8)
    };
    let mut out = Vec::with_capacity(units.len());
    let mut at = 0;
    while at < units.len() {
        if units[at] != u16::from(b'%') {
            out.push(units[at]);
            at += 1;
            continue;
        }
        let first = byte_at(at)?;
        at += 3;
        if first < 0x80 {
            out.push(u16::from(first));
            continue;
        }
        let length = first.leading_ones() as usize;
        if !(2..=4).contains(&length) {
            return None;
        }
        let mut bytes = vec![first];
        for _ in 1..length {
            let next = byte_at(at)?;
            if next & 0xC0 != 0x80 {
                return None;
            }
            bytes.push(next);
            at += 3;
        }
        // UTF-8 decoding rejects overlong forms, surrogates and code points past U+10FFFF, as the specification does.
        let text = std::str::from_utf8(&bytes).ok()?;
        let mut buffer = [0u16; 2];
        out.extend_from_slice(text.chars().next()?.encode_utf16(&mut buffer));
    }
    Some(out)
}

/// `resolveManagedWaitCursor(cursor, rootSessionId, envelopes, taskIds = null)` (managed-wait.js:24-47): `(sequence, reset)`.
fn resolve_managed_wait_cursor(cursor: &V, root: &V, envelopes: &[V], ids: Option<&[V]>) -> R<(f64, bool)> {
    if cursor.is_nullish() {
        return Ok((0.0, false));
    }
    let selection = selected_scope(ids);
    let invalid = || Err(type_error("afterCursor must be a managed wait cursor"));
    let V::Str(text) = cursor else { return invalid() };
    let units = text.units();
    let starts = |prefix: &str| units.starts_with(&prefix.encode_utf16().collect::<Vec<u16>>());
    let legacy = starts(LEGACY_CURSOR_PREFIX);
    let prefix = if legacy { LEGACY_CURSOR_PREFIX } else { CURSOR_PREFIX };
    if !starts(prefix) {
        return invalid();
    }
    // `JSON.parse(decodeURIComponent(cursor.slice(prefix.length)))`, either throwing: the same TypeError.
    let Some(decoded) = decode_uri_component(&units[prefix.encode_utf16().count()..]) else {
        return invalid();
    };
    let Ok(value) = js::parse(&decoded) else { return invalid() };
    let Value::Array(ref value) = value else { return invalid() };
    let safe = |n: &f64| n.is_finite() && n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0;
    let scope_ok = |scope: &Value| match scope {
        Value::Null => true,
        Value::Array(items) => items.iter().all(|item| matches!(item, Value::String(id) if !id.is_empty())),
        _ => false,
    };
    let well_formed = value.len() == if legacy { 3 } else { 4 }
        && matches!(&value[0], Value::String(_))
        && matches!(&value[1], Value::Number(n) if safe(n) && *n >= 0.0)
        && matches!(&value[2], Value::Null | Value::String(_))
        && (legacy || scope_ok(&value[3]));
    if !well_formed {
        return invalid();
    }
    if !V::from_tree(&value[0]).same(root) {
        return Err(type_error("afterCursor belongs to another root session"));
    }
    // `JSON.stringify(value[3]) !== JSON.stringify(selection)`: null, or the same task IDs in the same order.
    let same_scope = match (&value.get(3), &selection) {
        (Some(Value::Null), None) => true,
        (Some(Value::Array(items)), Some(selected)) => {
            items.len() == selected.len() && items.iter().zip(selected).all(|(item, id)| matches!(item, Value::String(text) if text == id))
        }
        _ => false,
    };
    if legacy || !same_scope {
        return Ok((0.0, true));
    }
    let Value::Number(sequence) = value[1] else { return invalid() };
    if sequence == 0.0 && matches!(value[2], Value::Null) {
        return Ok((0.0, false));
    }
    let id = V::from_tree(&value[2]);
    let retained = envelopes.iter().any(|entry| {
        entry.get("envelopeId").same(&id)
            && match entry.get("sequence") {
                V::Num(at) => at >= sequence,
                _ => refuse("an envelope whose sequence is no number, read by a managed wait cursor (no recorded case reaches it)"),
            }
    });
    Ok(if retained { (sequence, false) } else { (0.0, true) })
}

/// `projectManagedWaitSnapshot({ rootSessionId, tasks, envelopes, afterCursor, allTasks })` (managed-wait.js:49-91).
fn project_managed_wait_snapshot(root: &V, tasks: &[V], envelopes: &[V], after: &V, all: &[V]) -> R<V> {
    let scoped: Vec<V> = envelopes.iter().filter(|entry| entry.get("rootSessionId").same(root)).cloned().collect();
    let ids: Vec<V> = tasks.iter().map(|task| task.get("taskId")).collect();
    let selected = |id: &V| ids.iter().any(|known| known.same(id));
    let (sequence, reset) = resolve_managed_wait_cursor(after, root, &scoped, Some(&ids))?;
    let by_task = |id: &V| scoped.iter().rev().find(|entry| entry.get("taskId").same(id)).cloned();
    let (mut ready, mut attention, mut pending, mut unacknowledged, mut changed, mut dispositioned) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for task in tasks {
        let id = task.get("taskId");
        let envelope = by_task(&id);
        let state = match &envelope {
            Some(envelope) => resume::collection_state(Some(task), envelope)?,
            None => resume::collection_state(Some(task), &V::Undef)?,
        };
        let newer = |envelope: &V| envelope.get("sequence").as_num().is_some_and(|value| value > sequence);
        if let Some(envelope) = &envelope
            && newer(envelope)
            && (state != "dispositioned" || envelope.get("followUpTaskId").truthy())
        {
            changed.push(id.clone());
        }
        if state == "pending" {
            pending.push(id.clone());
        }
        if state == "ready" {
            unacknowledged.push(id.clone());
            if envelope.as_ref().is_some_and(newer) {
                ready.push(id.clone());
            }
        }
        if state == "scheduled" || state == "attention" {
            attention.push(V::object(vec![("taskId", id.clone()), ("state", V::str(state))]));
        }
        if state == "dispositioned"
            && let Some(envelope) = &envelope
        {
            // `{ taskId, action: envelope.action, followUpTaskId: envelope.followUpTaskId }` (managed-wait.js:71)
            dispositioned.push(V::object(vec![
                ("taskId", id.clone()),
                ("action", envelope.get("action")),
                ("followUpTaskId", envelope.get("followUpTaskId")),
            ]));
        }
    }
    let mut latest: Option<V> = None;
    for entry in scoped.iter().filter(|entry| selected(&entry.get("taskId"))) {
        let better = match &latest {
            None => true,
            Some(best) => matches!((entry.get("sequence"), best.get("sequence")), (V::Num(a), V::Num(b)) if a > b),
        };
        if better {
            latest = Some(entry.clone());
        }
    }
    let mut available = Vec::new();
    for task in all {
        let id = task.get("taskId");
        if !task.get("rootSessionId").same(root) || selected(&id) {
            continue;
        }
        let state = match by_task(&id) {
            Some(envelope) => resume::collection_state(Some(task), &envelope)?,
            None => resume::collection_state(Some(task), &V::Undef)?,
        };
        if state == "ready" {
            available.push(id);
        }
    }
    let active = !pending.is_empty();
    Ok(V::object(vec![
        ("schemaVersion", V::Num(2.0)),
        ("rootSessionId", root.clone()),
        ("cursor", create_managed_wait_cursor(root, latest.as_ref(), Some(&ids))?),
        ("cursorReset", V::Bool(reset)),
        ("readyTaskIds", V::array(ready)),
        ("attention", V::array(attention)),
        ("pendingTaskIds", V::array(pending)),
        ("unacknowledgedTaskIds", V::array(unacknowledged)),
        ("changedTaskIds", V::array(changed)),
        ("dispositioned", V::array(dispositioned)),
        ("availableTaskIds", V::array(available)),
        ("activeWork", V::Bool(active)),
        ("settled", V::Bool(!active)),
    ]))
}

/// `projectManagedCommitSnapshot({ directory, tasks, envelopes, afterCursor })` (managed-wait.js:95-107).
fn project_managed_commit_snapshot(directory: &V, tasks: &[V], envelopes: &[V], after: &V) -> R<V> {
    let ids: Vec<V> = tasks
        .iter()
        .filter(|task| task.get("directory").same(directory))
        .map(|task| task.get("taskId"))
        .collect();
    let scoped: Vec<V> = envelopes
        .iter()
        .filter(|entry| ids.iter().any(|id| id.same(&entry.get("taskId"))))
        .cloned()
        .collect();
    let scope = V::str(&format!("directory:{}", js_str(directory)));
    let (sequence, reset) = resolve_managed_wait_cursor(after, &scope, &scoped, None)?;
    let mut latest: Option<V> = None;
    for entry in &scoped {
        let better = match &latest {
            None => true,
            Some(best) => matches!((entry.get("sequence"), best.get("sequence")), (V::Num(a), V::Num(b)) if a > b),
        };
        if better {
            latest = Some(entry.clone());
        }
    }
    let mut roots: Vec<V> = Vec::new();
    for entry in &scoped {
        if entry.get("sequence").as_num().is_some_and(|value| value > sequence) {
            let root = entry.get("rootSessionId");
            if !roots.iter().any(|known| known.same(&root)) {
                roots.push(root);
            }
        }
    }
    Ok(V::object(vec![
        ("cursor", create_managed_wait_cursor(&scope, latest.as_ref(), None)?),
        ("cursorReset", V::Bool(reset)),
        ("rootSessionIds", V::array(roots)),
    ]))
}
