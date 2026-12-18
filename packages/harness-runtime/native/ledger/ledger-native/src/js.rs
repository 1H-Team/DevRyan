//! JavaScript's jobs, as V8 and Node run them: promises, the microtask queue,
//! Node's tick queue, async functions and `await`, the promise combinators,
//! unhandled rejections and the async context frame. No ledger type is used
//! here; the ledger's ports are written on it (the porting rule is in
//! `packages/harness-runtime/DOCUMENTATION.md`, "Native ledger process").
//!
//! - A [`Promise`] is single-threaded (`Rc`, never `Send`): pending with an
//!   ordered list of reactions, or settled. Settling queues its reactions as
//!   jobs in registration order; reacting to a settled promise queues the
//!   job at once. Resolving with a promise takes the specification's two
//!   extra jobs (NewPromiseResolveThenableJob, then the reaction).
//! - One microtask queue (FIFO) and the tick queue (`process.nextTick`),
//!   drained by [`checkpoint`] in Node's order (`processTicksAndRejections`):
//!   every tick, then every microtask, again until both are empty, with the
//!   unhandled rejections reported once both are.
//! - [`async_fn`] is an async function call: its body runs at once, up to its
//!   first `await`, and its return value resolves the call's promise by the
//!   resolve steps above (so `return promise` costs two jobs more than
//!   `return await promise`).
//! - `promise.await` (or [`value`]`(v).await`) is JavaScript's `await`: it
//!   always suspends, and the task resumes in the job of the promise's
//!   reaction. A task suspends only on such an await: a task that returns
//!   `Pending` on anything else, or with two awaits outstanding (a `join!`
//!   or `select!`), panics, because no waker exists that could resume it.
//! - The combinators follow the specification's steps: [`Promise::all`],
//!   [`Promise::all_settled`], [`Promise::race`], `then`, `catch`,
//!   `finally`, [`Promise::resolve`], [`Promise::reject`],
//!   [`Promise::executor`], [`queue_microtask`], [`next_tick`].
//! - [`Frame`] is Node's `AsyncContextFrame`: a map from each
//!   [`Store`] (`AsyncLocalStorage`) to its value, captured by every job,
//!   tick, timer and immediate when it is queued and restored when it runs;
//!   [`Store::run`] sets one key for what runs inside it, [`snapshot`] and
//!   [`run_in_frame`] are `AsyncLocalStorage.snapshot()` and its call.
//! - Two additive hooks let another job queue run this one's microtasks
//!   among its own (the scheduler core's option B, decision OD-X3-2):
//!   [`on_queue`] hears every microtask job as it is queued, and
//!   [`run_next`] runs the oldest one alone. A host that queues one job of
//!   its own for each job it hears of, and runs `run_next` in it, runs both
//!   queues in the one order a single FIFO queue gives them. Neither is set
//!   unless a host asks; the ledger never does. Two more carry a settlement
//!   across to the other queue with no job of their own (X3b-2d): a
//!   [`Promise::watch`] hears its promise settle at that moment, in its
//!   place among the promise's reactions (those before it queued and heard
//!   first), and [`settle_in_place`] runs, in the
//!   host's job that settles a promise, the reactions the settlement queues.
//!   The ledger uses neither.
//! - Depth: an async function started when the loop thread's stack budget
//!   is spent returns a promise rejected with a `RangeError` ("Maximum call
//!   stack size exceeded", JavaScript's catchable failure) instead of
//!   overflowing the stack; a pending chain is dropped iteratively, so a
//!   chain of any length is freed without recursion.
//!
//! Work on another thread never touches any of this: it posts a unit to the
//! loop's inbox (`host`), and the loop settles the promise on its thread.
#![forbid(unsafe_code)]

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::{Future, IntoFuture};
use std::marker::PhantomData;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll, Waker};

/// Node's async context frame (`AsyncContextFrame`): the value of every
/// [`Store`] that code runs with. A job, a tick, a timer or an immediate
/// captures the frame current when it is queued and runs in it. Frames are
/// immutable: [`Store::run`] makes a copy with one key set, as Node's
/// `new AsyncContextFrame(store, value)` copies the current map.
#[derive(Clone, Default)]
pub struct Frame(Option<Rc<Vec<StoreEntry>>>);

/// One store's key and value in a frame (`None`: set to `undefined`).
type StoreEntry = (u64, Option<Rc<dyn Any>>);

impl Frame {
    /// The value of the store `key`: `None` when the frame never set it,
    /// `Some(None)` when it set it to `undefined` (`exit`).
    fn lookup(&self, key: u64) -> Option<Option<Rc<dyn Any>>> {
        let entries = self.0.as_ref()?;
        entries
            .iter()
            .find(|(known, _)| *known == key)
            .map(|(_, value)| value.clone())
    }

    /// A copy with `key` set to `value`.
    fn with(&self, key: u64, value: Option<Rc<dyn Any>>) -> Frame {
        let mut entries: Vec<_> = self.0.as_deref().cloned().unwrap_or_default();
        match entries.iter_mut().find(|(known, _)| *known == key) {
            Some(entry) => entry.1 = value,
            None => entries.push((key, value)),
        }
        Frame(Some(Rc::new(entries)))
    }

    /// Whether no store is set (the top-level frame).
    pub fn is_empty(&self) -> bool {
        self.0.as_ref().is_none_or(|entries| entries.is_empty())
    }
}

static NEXT_STORE: AtomicU64 = AtomicU64::new(0);

/// An `AsyncLocalStorage` of `T`: `static S: Store<T> = Store::new();`.
/// Its identity is the store itself (a key drawn on first use).
pub struct Store<T> {
    key: AtomicU64,
    of: PhantomData<fn() -> T>,
}

impl<T> Default for Store<T> {
    fn default() -> Self {
        Store::new()
    }
}

impl<T> Store<T> {
    pub const fn new() -> Store<T> {
        Store {
            key: AtomicU64::new(0),
            of: PhantomData,
        }
    }

    fn key(&self) -> u64 {
        let known = self.key.load(Ordering::Acquire);
        if known != 0 {
            return known;
        }
        let fresh = NEXT_STORE.fetch_add(1, Ordering::AcqRel) + 1;
        match self
            .key
            .compare_exchange(0, fresh, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => fresh,
            Err(existing) => existing,
        }
    }
}

impl<T: Clone + 'static> Store<T> {
    /// `store.run(value, f)`: `f`, and what it queues, starts or awaits,
    /// sees `value`; the other stores keep theirs.
    pub fn run<R>(&self, value: T, f: impl FnOnce() -> R) -> R {
        let frame = current_frame().with(self.key(), Some(Rc::new(value)));
        run_in_frame(frame, f)
    }

    /// `store.exit(f)` (`run(undefined, f)`).
    pub fn exit<R>(&self, f: impl FnOnce() -> R) -> R {
        let frame = current_frame().with(self.key(), None);
        run_in_frame(frame, f)
    }

    /// `store.getStore()`.
    pub fn get(&self) -> Option<T> {
        current_frame()
            .lookup(self.key())
            .flatten()
            .and_then(|value| value.downcast_ref::<T>().cloned())
    }
}

/// A queued job. A reaction is its own job (one allocation for both), and
/// the job of an await of a plain value only resumes its task (the value
/// waits in the await): neither changes which jobs run, or when.
enum Job {
    Call(Box<dyn FnOnce()>),
    React(Rc<dyn Runnable>),
    Resume(Rc<Task>),
}

/// A reaction holding its outcome, run as a job.
trait Runnable {
    fn run(self: Rc<Self>);
}

/// A promise reaction: given the outcome, the job that runs it.
trait Reaction<T, E> {
    fn job(self: Rc<Self>, outcome: Result<T, E>) -> Job;
    /// A watch ([`Promise::watch`]): it runs when the promise settles, not
    /// as a job.
    fn immediate(&self) -> bool {
        false
    }
}

/// A watch: a reaction that runs at the settlement itself ([`Promise::watch`]).
struct Watch<F, T, E>(Closure<F, T, E>);

impl<F: FnOnce(Result<T, E>) + 'static, T: 'static, E: 'static> Reaction<T, E> for Watch<F, T, E> {
    fn job(self: Rc<Self>, outcome: Result<T, E>) -> Job {
        self.0.outcome.set(Some(outcome));
        Job::React(self)
    }

    fn immediate(&self) -> bool {
        true
    }
}

impl<F: FnOnce(Result<T, E>) + 'static, T: 'static, E: 'static> Runnable for Watch<F, T, E> {
    fn run(self: Rc<Self>) {
        let call = self.0.call.take().expect("a watch runs once");
        let outcome = self.0.outcome.take().expect("a watch runs settled");
        call(outcome);
    }
}

/// A reaction made of a closure (PerformPromiseThen's handlers).
struct Closure<F, T, E> {
    call: Cell<Option<F>>,
    outcome: Cell<Option<Result<T, E>>>,
}

impl<F: FnOnce(Result<T, E>) + 'static, T: 'static, E: 'static> Reaction<T, E>
    for Closure<F, T, E>
{
    fn job(self: Rc<Self>, outcome: Result<T, E>) -> Job {
        self.outcome.set(Some(outcome));
        Job::React(self)
    }
}

impl<F: FnOnce(Result<T, E>) + 'static, T: 'static, E: 'static> Runnable for Closure<F, T, E> {
    fn run(self: Rc<Self>) {
        let call = self.call.take().expect("a reaction runs once");
        let outcome = self.outcome.take().expect("a reaction runs settled");
        call(outcome);
    }
}

/// What `process.on('unhandledRejection')` gets: the reason (the promise's
/// rejection type, as `Any`). It runs in the frame current when the promise
/// was rejected.
pub type RejectionHook = Rc<dyn Fn(Rc<dyn Any>)>;

struct Pending {
    id: u64,
    reason: Rc<dyn Any>,
    frame: Frame,
}

/// The job queues of one loop.
pub struct Jobs {
    micro: RefCell<VecDeque<(Frame, Job)>>,
    ticks: RefCell<VecDeque<(Frame, Job)>>,
    /// Rejected promises with no handler yet, in rejection order (Node's
    /// `pendingUnhandledRejections`).
    rejections: RefCell<Vec<Pending>>,
    rejection_to_warn: Cell<bool>,
    hook: RefCell<Option<RejectionHook>>,
    frame: RefCell<Frame>,
    /// Called before each job: the process ends itself here once stdin has
    /// closed.
    halt: Rc<dyn Fn()>,
    /// Hears how many microtask jobs were just queued ([`on_queue`]).
    queued: RefCell<Option<QueueHook>>,
    next_promise: Cell<u64>,
    draining: Cell<bool>,
    /// How many checkpoints have ended: everything a unit of work runs, its
    /// checkpoint included, sees one value ([`checkpoint_epoch`]).
    epoch: Cell<u64>,
}

impl Jobs {
    pub fn new(halt: Rc<dyn Fn()>) -> Rc<Jobs> {
        Rc::new(Jobs {
            micro: RefCell::new(VecDeque::new()),
            ticks: RefCell::new(VecDeque::new()),
            rejections: RefCell::new(Vec::new()),
            rejection_to_warn: Cell::new(false),
            hook: RefCell::new(None),
            frame: RefCell::new(Frame::default()),
            halt,
            queued: RefCell::new(None),
            next_promise: Cell::new(0),
            draining: Cell::new(false),
            epoch: Cell::new(0),
        })
    }

    fn run(&self, frame: Frame, job: Job) {
        (self.halt)();
        let prior = self.frame.replace(frame);
        match job {
            Job::Call(call) => call(),
            Job::React(reaction) => reaction.run(),
            Job::Resume(task) => resume(&task),
        }
        *self.frame.borrow_mut() = prior;
    }

    /// V8's `PerformCheckpoint`: every microtask, those queued meanwhile too.
    fn run_microtasks(&self) {
        loop {
            let next = self.micro.borrow_mut().pop_front();
            let Some((frame, job)) = next else { return };
            self.run(frame, job);
        }
    }

    /// Node's `processPromiseRejections`: reports every rejection still
    /// unhandled; true when it reported one or more remain.
    fn process_rejections(&self) -> bool {
        let pending = std::mem::take(&mut *self.rejections.borrow_mut());
        let reported = !pending.is_empty();
        for Pending { reason, frame, .. } in pending {
            let hook = self.hook.borrow().clone();
            let prior = self.frame.replace(frame);
            match hook {
                Some(hook) => hook(reason),
                // Node's default mode with no listener: an uncaught
                // exception, which ends a worker thread.
                None => panic!(
                    "a promise rejection nothing handled, and no unhandledRejection listener"
                ),
            }
            *self.frame.borrow_mut() = prior;
        }
        reported || !self.rejections.borrow().is_empty()
    }

    /// Node's checkpoint after a callback from the loop (`runNextTicks`, the
    /// close of an `InternalCallbackScope`): every tick, then every
    /// microtask, until both queues are empty, then the unhandled
    /// rejections, and again while they queued more. Inside a job it does
    /// nothing, as V8's checkpoint does while microtasks run.
    pub fn checkpoint(&self) {
        if self.draining.replace(true) {
            return;
        }
        loop {
            loop {
                let next = self.ticks.borrow_mut().pop_front();
                let Some((frame, tick)) = next else { break };
                self.run(frame, tick);
            }
            self.run_microtasks();
            if !self.ticks.borrow().is_empty() {
                continue;
            }
            if self.rejection_to_warn.get() && self.process_rejections() {
                continue;
            }
            break;
        }
        self.rejection_to_warn.set(false);
        self.draining.set(false);
        self.epoch.set(self.epoch.get() + 1);
    }

    /// Whether a job or tick is queued.
    pub fn idle(&self) -> bool {
        self.micro.borrow().is_empty() && self.ticks.borrow().is_empty()
    }

    /// Tells the [`on_queue`] hook that `count` microtask jobs were just
    /// queued, in queue order.
    fn note_queued(&self, count: usize) {
        if count == 0 {
            return;
        }
        let hook = self.queued.borrow().clone();
        if let Some(hook) = hook {
            hook(count);
        }
    }

    /// See [`settle_in_place`].
    fn settle_in_place(&self, settle: impl FnOnce()) {
        if self.draining.get() {
            settle();
            return;
        }
        let before = self.micro.borrow().len();
        let hook = self.queued.borrow_mut().take();
        settle();
        *self.queued.borrow_mut() = hook;
        let settled: Vec<(Frame, Job)> = self.micro.borrow_mut().drain(before..).collect();
        self.draining.set(true);
        for (frame, job) in settled {
            self.run(frame, job);
        }
        if self.idle() && self.rejection_to_warn.replace(false) {
            self.process_rejections();
        }
        self.draining.set(false);
    }

    /// See [`run_next`].
    fn run_next(&self) -> bool {
        if self.draining.replace(true) {
            return false;
        }
        let next = self.micro.borrow_mut().pop_front();
        let ran = match next {
            Some((frame, job)) => {
                self.run(frame, job);
                true
            }
            None => false,
        };
        if self.idle() && self.rejection_to_warn.replace(false) {
            self.process_rejections();
        }
        self.draining.set(false);
        ran
    }
}

/// What [`on_queue`] calls: how many microtask jobs were just queued.
pub type QueueHook = Rc<dyn Fn(usize)>;

type ErrorMaker = Rc<dyn Fn(&str, &str) -> Rc<dyn Any>>;
type Outcomes<T, E> = Rc<RefCell<Vec<Option<Result<T, E>>>>>;

thread_local! {
    static ERRORS: RefCell<Vec<(std::any::TypeId, ErrorMaker)>> = const { RefCell::new(Vec::new()) };
    static JOBS: RefCell<Option<Rc<Jobs>>> = const { RefCell::new(None) };
    static TASKS: RefCell<Vec<Rc<Task>>> = const { RefCell::new(Vec::new()) };
    /// Tasks (async function calls and coroutines) not yet freed.
    static LIVE_TASKS: Cell<usize> = const { Cell::new(0) };
    /// The lowest stack address an async function may start at (0: none).
    static STACK_LIMIT: Cell<usize> = const { Cell::new(0) };
    static STACK_BUDGET: Cell<usize> = const { Cell::new(DEFAULT_STACK_BUDGET) };
    /// Reaction lists of dropped promises, freed one at a time.
    static DROPS: RefCell<Vec<Box<dyn Any>>> = const { RefCell::new(Vec::new()) };
    static DROPPING: Cell<bool> = const { Cell::new(false) };
}

/// The stack an install leaves async functions on its thread, unless the
/// thread's owner gives another ([`set_stack_budget`]): about what V8 has
/// (984 KiB).
pub const DEFAULT_STACK_BUDGET: usize = 1 << 20;

/// The stack budget of this thread from its next [`install`] on: the bytes
/// below the install's own frame that nested async function starts may
/// use. The loop thread's owner sets it from the stack it gave the thread.
pub fn set_stack_budget(bytes: usize) {
    STACK_BUDGET.with(|budget| budget.set(bytes));
}

/// An address in the caller's frame (the stack grows down on every target
/// this builds for).
#[inline(never)]
fn stack_address() -> usize {
    let marker = 0u8;
    std::hint::black_box(&marker) as *const u8 as usize
}

pub(crate) fn stack_exhausted() -> bool {
    let limit = STACK_LIMIT.with(Cell::get);
    limit != 0 && stack_address() < limit
}

/// How many async function calls and coroutines are alive on this thread:
/// suspended ones included, finished ones freed. A census for tests and
/// reviews (an await that can never settle and is never freed shows here).
pub fn live_tasks() -> usize {
    LIVE_TASKS.with(Cell::get)
}

pub(crate) fn defer_drop(item: Box<dyn Any>) {
    // A thread ending: free inline.
    if DROPS
        .try_with(|drops| drops.borrow_mut().push(item))
        .is_err()
    {
        return;
    }
    if DROPPING.with(|dropping| dropping.replace(true)) {
        return;
    }
    loop {
        let next = DROPS.with(|drops| drops.borrow_mut().pop());
        match next {
            Some(item) => drop(item),
            None => break,
        }
    }
    DROPPING.with(|dropping| dropping.set(false));
}

/// How a rejection type makes the errors JavaScript throws itself, by
/// name and message: a `TypeError` (a promise resolved with itself rejects
/// with one) and a `RangeError` (an async function started with the stack
/// spent).
pub fn register_errors<E: 'static>(make: impl Fn(&str, &str) -> E + 'static) {
    let id = std::any::TypeId::of::<E>();
    ERRORS.with(|errors| {
        let mut errors = errors.borrow_mut();
        errors.retain(|(known, _)| *known != id);
        errors.push((
            id,
            Rc::new(move |name, message| Rc::new(make(name, message)) as Rc<dyn Any>),
        ));
    });
}

pub(crate) fn js_error<E: Clone + 'static>(name: &str, message: &str) -> E {
    let id = std::any::TypeId::of::<E>();
    let make = ERRORS
        .with(|errors| {
            errors
                .borrow()
                .iter()
                .find(|(known, _)| *known == id)
                .map(|(_, make)| make.clone())
        })
        .unwrap_or_else(|| panic!("no {name} for this rejection type: {message}"));
    make(name, message)
        .downcast_ref::<E>()
        .expect("the registered error")
        .clone()
}

/// Makes `jobs` this thread's queues (the loop's `install` calls it), and
/// the stack below this call the async functions' budget.
pub fn install(jobs: Rc<Jobs>) {
    let budget = STACK_BUDGET.with(Cell::get);
    STACK_LIMIT.with(|limit| limit.set(stack_address().saturating_sub(budget)));
    let old = JOBS.with(|slot| slot.borrow_mut().replace(jobs));
    drop(old);
}

fn jobs() -> Rc<Jobs> {
    JOBS.with(|slot| slot.borrow().clone())
        .expect("no event loop installed on this thread")
}

/// The checkpoint of this thread's loop (see [`Jobs::checkpoint`]).
pub fn checkpoint() {
    jobs().checkpoint();
}

/// The checkpoint epoch: how many checkpoints of this thread's loop have
/// ended. A unit of work and the checkpoint after it see one value, the next
/// unit a larger one; so an I/O promise that records it where it starts and
/// finds it unchanged where it settles was settled in the checkpoint that
/// started it, an order Node never gives (`node::io` panics on it).
pub fn checkpoint_epoch() -> u64 {
    jobs().epoch.get()
}

/// `queueMicrotask(job)`.
pub fn queue_microtask(job: impl FnOnce() + 'static) {
    let jobs = jobs();
    let frame = jobs.frame.borrow().clone();
    jobs.micro
        .borrow_mut()
        .push_back((frame, Job::Call(Box::new(job))));
    jobs.note_queued(1);
}

/// The first hook of option B: `hook` hears, as they are queued, how many
/// microtask jobs were queued (a promise's reactions, an await, a
/// `queueMicrotask`), in queue order; `None` takes it off. Ticks are not
/// counted: they still run at a [`checkpoint`].
pub fn on_queue(hook: Option<QueueHook>) {
    *jobs().queued.borrow_mut() = hook;
}

/// The second hook of option B: runs the oldest queued microtask job alone
/// and returns whether there was one. Once it leaves both queues empty, the
/// rejections nothing handled are reported, as a checkpoint reports them
/// when its queues are empty. Inside a job it runs nothing (as a checkpoint
/// does nothing there) and returns false.
pub fn run_next() -> bool {
    jobs().run_next()
}

/// The third hook of option B (X3b-2d): `settle` settles a promise from a
/// host's job that is itself the reaction the settlement answers (the host's
/// reaction to its own promise), and the reactions that settlement queues
/// here run now, in that job, oldest first, unheard by [`on_queue`]: as
/// V8 runs an `await` of the host's promise in the job of its reaction, with
/// no job between. What they queue is heard as usual. Inside a job it only
/// settles (the reactions stay queued and heard).
pub fn settle_in_place(settle: impl FnOnce()) {
    jobs().settle_in_place(settle);
}

/// `process.nextTick(job)`.
pub fn next_tick(job: impl FnOnce() + 'static) {
    let jobs = jobs();
    let frame = jobs.frame.borrow().clone();
    jobs.ticks
        .borrow_mut()
        .push_back((frame, Job::Call(Box::new(job))));
}

/// `process.on('unhandledRejection', hook)` (one listener).
pub fn on_unhandled_rejection(hook: RejectionHook) {
    *jobs().hook.borrow_mut() = Some(hook);
}

/// The current async context frame.
pub fn current_frame() -> Frame {
    jobs().frame.borrow().clone()
}

/// `AsyncLocalStorage.snapshot()`: the current frame, to replay with
/// [`run_in_frame`].
pub fn snapshot() -> Frame {
    current_frame()
}

/// The call of a snapshot (`AsyncLocalStorage.snapshot()(f)`): `f` runs in
/// `frame`, and what it queues, starts or awaits keeps it.
pub fn run_in_frame<R>(frame: Frame, f: impl FnOnce() -> R) -> R {
    let jobs = jobs();
    let prior = jobs.frame.replace(frame);
    let result = f();
    *jobs.frame.borrow_mut() = prior;
    result
}

/// Runs `f` in `frame`, from a callback of the loop (a timer, an immediate).
pub(crate) fn with_frame(frame: Frame, f: impl FnOnce()) {
    run_in_frame(frame, f);
}

/// What a promise is resolved with: a plain value fulfils it at once; a
/// promise makes it follow that one, two jobs later.
pub enum Resolution<T: 'static, E: 'static> {
    Value(T),
    Promise(Promise<T, E>),
}

/// One registered reaction and the frame it runs in.
type Registered<T, E> = (Frame, Rc<dyn Reaction<T, E>>);

/// A pending promise's reactions in registration order; most promises get
/// one, which needs no list of its own.
enum Reactions<T: 'static, E: 'static> {
    None,
    One(Registered<T, E>),
    Many(Vec<Registered<T, E>>),
}

impl<T: 'static, E: 'static> Reactions<T, E> {
    fn push(&mut self, reaction: Registered<T, E>) {
        *self = match std::mem::replace(self, Reactions::None) {
            Reactions::None => Reactions::One(reaction),
            Reactions::One(first) => Reactions::Many(vec![first, reaction]),
            Reactions::Many(mut all) => {
                all.push(reaction);
                Reactions::Many(all)
            }
        };
    }

    fn is_empty(&self) -> bool {
        match self {
            Reactions::None => true,
            Reactions::One(_) => false,
            Reactions::Many(all) => all.is_empty(),
        }
    }
}

enum State<T: 'static, E: 'static> {
    Pending(Reactions<T, E>),
    Fulfilled(T),
    Rejected(E),
    /// Settled by its last handle: every reaction has its outcome, and no
    /// handle is left to react to it or read it again.
    Spent,
}

struct Inner<T: 'static, E: 'static> {
    id: u64,
    state: RefCell<State<T, E>>,
    handled: Cell<bool>,
    /// The resolving functions made for it, numbered from 1, and the
    /// newest that acted (0: none). Each set is made only after the set
    /// before it acted (`with_resolvers`, then each resolution with a
    /// promise), so "no set as new as mine acted" is exactly "my set has
    /// not acted": each set acts once, as its own flag would allow.
    resolvers_made: Cell<u32>,
    resolved_by: Cell<u32>,
}

impl<T: 'static, E: 'static> Drop for Inner<T, E> {
    /// A pending promise's reactions hold what follows it (derived
    /// promises, suspended tasks, theirs in turn): they are freed one list
    /// at a time, so a chain of any length drops without recursion.
    fn drop(&mut self) {
        let state = std::mem::replace(self.state.get_mut(), State::Pending(Reactions::None));
        if let State::Pending(reactions) = state
            && !reactions.is_empty()
        {
            defer_drop(Box::new(reactions));
        }
    }
}

/// A JavaScript promise of `T`, rejected with `E`. Clones are the same
/// promise.
pub struct Promise<T: 'static, E: 'static>(Rc<Inner<T, E>>);

impl<T: 'static, E: 'static> Clone for Promise<T, E> {
    fn clone(&self) -> Self {
        Promise(self.0.clone())
    }
}

/// The resolving functions of one promise (`resolve`, `reject`); only the
/// first call does anything. Clones are the same functions.
pub struct Resolvers<T: 'static, E: 'static> {
    promise: Promise<T, E>,
    /// Which of the promise's sets these are (`Inner::resolvers_made`).
    set: u32,
}

impl<T: 'static, E: 'static> Clone for Resolvers<T, E> {
    fn clone(&self) -> Self {
        Resolvers {
            promise: self.promise.clone(),
            set: self.set,
        }
    }
}

impl<T: Clone + 'static, E: Clone + 'static> Resolvers<T, E> {
    fn fresh(promise: Promise<T, E>) -> Resolvers<T, E> {
        let set = promise.0.resolvers_made.get() + 1;
        promise.0.resolvers_made.set(set);
        Resolvers { promise, set }
    }

    /// Whether these functions already acted; marks them as acting now.
    fn acted(&self) -> bool {
        if self.promise.0.resolved_by.get() >= self.set {
            return true;
        }
        self.promise.0.resolved_by.set(self.set);
        false
    }

    /// Whether these functions hold the promise's only handle: once they
    /// are gone, nothing can react to it or read it again.
    fn last_handle(&self) -> bool {
        Rc::strong_count(&self.promise.0) == 1
    }

    /// `resolve(resolution)`.
    pub fn resolve(&self, resolution: Resolution<T, E>) {
        self.resolve_kept(resolution, true);
    }

    /// `resolve(resolution)` by functions used for the last time: when no
    /// other handle on the promise exists, its outcome goes to its
    /// reactions only (nothing could read a kept copy).
    pub fn resolve_last(self, resolution: Resolution<T, E>) {
        let keep = !self.last_handle();
        self.resolve_kept(resolution, keep);
    }

    fn resolve_kept(&self, resolution: Resolution<T, E>, keep: bool) {
        if self.acted() {
            return;
        }
        match resolution {
            Resolution::Value(value) => self.promise.fulfill(value, keep),
            Resolution::Promise(thenable) => {
                if Rc::ptr_eq(&thenable.0, &self.promise.0) {
                    self.promise.reject_now(
                        js_error(
                            "TypeError",
                            "Chaining cycle detected for promise #<Promise>",
                        ),
                        keep,
                    );
                    return;
                }
                // NewPromiseResolveThenableJob: `thenable.then(resolve,
                // reject)` with fresh resolving functions, one job later.
                let target = self.promise.clone();
                queue_microtask(move || {
                    let follow = Resolvers::fresh(target);
                    thenable.react(move |result| match result {
                        Ok(value) => follow.resolve_last(Resolution::Value(value)),
                        Err(reason) => follow.reject_last(reason),
                    });
                });
            }
        }
    }

    /// `resolve(value)` with a plain value.
    pub fn fulfill(&self, value: T) {
        self.resolve(Resolution::Value(value));
    }

    /// `resolve(value)` by functions used for the last time (`resolve_last`).
    pub fn fulfill_last(self, value: T) {
        self.resolve_last(Resolution::Value(value));
    }

    /// `reject(reason)`.
    pub fn reject(&self, reason: E) {
        if self.acted() {
            return;
        }
        self.promise.reject_now(reason, true);
    }

    /// `reject(reason)` by functions used for the last time (`resolve_last`).
    pub fn reject_last(self, reason: E) {
        if self.acted() {
            return;
        }
        let keep = !self.last_handle();
        self.promise.reject_now(reason, keep);
    }

    /// The promise these functions settle.
    pub fn promise(&self) -> Promise<T, E> {
        self.promise.clone()
    }
}

impl<T: Clone + 'static, E: Clone + 'static> Promise<T, E> {
    fn pending() -> Promise<T, E> {
        Promise(Rc::new(Inner {
            id: next_promise_id(),
            state: RefCell::new(State::Pending(Reactions::None)),
            handled: Cell::new(false),
            resolvers_made: Cell::new(0),
            resolved_by: Cell::new(0),
        }))
    }

    /// `Promise.withResolvers()`.
    pub fn with_resolvers() -> (Promise<T, E>, Resolvers<T, E>) {
        let promise = Promise::pending();
        let resolvers = Resolvers::fresh(promise.clone());
        (promise, resolvers)
    }

    /// `new Promise(executor)`: the executor runs now; a throw rejects.
    pub fn executor(executor: impl FnOnce(Resolvers<T, E>) -> Result<(), E>) -> Promise<T, E> {
        let (promise, resolvers) = Promise::with_resolvers();
        if let Err(reason) = executor(resolvers.clone()) {
            resolvers.reject(reason);
        }
        promise
    }

    /// `Promise.resolve(x)`: a promise is returned as it is, a value is
    /// wrapped in a fulfilled promise.
    pub fn resolve(resolution: Resolution<T, E>) -> Promise<T, E> {
        match resolution {
            Resolution::Promise(promise) => promise,
            Resolution::Value(value) => {
                let promise = Promise::pending();
                promise.fulfill(value, true);
                promise
            }
        }
    }

    /// `Promise.reject(reason)`.
    pub fn reject(reason: E) -> Promise<T, E> {
        let promise = Promise::pending();
        promise.reject_now(reason, true);
        promise
    }

    /// Whether two handles are the same promise (`a === b`).
    pub fn same(&self, other: &Promise<T, E>) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    /// Whether it is settled (tests and diagnostics; JavaScript cannot ask).
    pub fn is_settled(&self) -> bool {
        !matches!(*self.0.state.borrow(), State::Pending(_))
    }

    /// Fulfils it: one job per reaction, in order. `keep`: the state keeps
    /// the value for later reactions (false only when no handle is left
    /// that could react).
    fn fulfill(&self, value: T, keep: bool) {
        let settled = if keep {
            State::Fulfilled(value.clone())
        } else {
            State::Spent
        };
        let reactions = match std::mem::replace(&mut *self.0.state.borrow_mut(), settled) {
            State::Pending(reactions) => reactions,
            _ => unreachable!("a promise settles once"),
        };
        Promise::<T, E>::queue_reactions(reactions, Ok(value));
    }

    fn reject_now(&self, reason: E, keep: bool) {
        let settled = if keep {
            State::Rejected(reason.clone())
        } else {
            State::Spent
        };
        let reactions = match std::mem::replace(&mut *self.0.state.borrow_mut(), settled) {
            State::Pending(reactions) => reactions,
            _ => unreachable!("a promise settles once"),
        };
        let jobs = jobs();
        if !self.0.handled.get() {
            // HostPromiseRejectionTracker(promise, "reject").
            let frame = jobs.frame.borrow().clone();
            jobs.rejections.borrow_mut().push(Pending {
                id: self.0.id,
                reason: Rc::new(reason.clone()),
                frame,
            });
            jobs.rejection_to_warn.set(true);
        }
        Promise::<T, E>::queue_reactions(reactions, Err(reason));
    }

    /// Queues each reaction's job with its own copy of the outcome; the
    /// last one takes the outcome itself. A watch ([`Promise::watch`]) runs
    /// in its place among them: the jobs queued before it are heard first.
    fn queue_reactions(reactions: Reactions<T, E>, outcome: Result<T, E>) {
        let jobs = jobs();
        let mut queued = 0;
        let mut queue = |frame: Frame, reaction: Rc<dyn Reaction<T, E>>, outcome: Result<T, E>| {
            let immediate = reaction.immediate();
            let job = reaction.job(outcome);
            if !immediate {
                jobs.micro.borrow_mut().push_back((frame, job));
                queued += 1;
                return;
            }
            jobs.note_queued(std::mem::take(&mut queued));
            if let Job::React(watch) = job {
                watch.run();
            }
        };
        match reactions {
            Reactions::None => {}
            Reactions::One((frame, reaction)) => queue(frame, reaction, outcome),
            Reactions::Many(all) => {
                let mut outcome = Some(outcome);
                let last = all.len().saturating_sub(1);
                for (index, (frame, reaction)) in all.into_iter().enumerate() {
                    let outcome = if index == last {
                        outcome.take().expect("the outcome, once")
                    } else {
                        outcome.clone().expect("the outcome")
                    };
                    queue(frame, reaction, outcome);
                }
            }
        }
        jobs.note_queued(queued);
    }

    /// PerformPromiseThen without a derived promise: `reaction` runs in a
    /// job of its own once the promise settles (at once when it has).
    pub(crate) fn react(&self, reaction: impl FnOnce(Result<T, E>) + 'static) {
        self.react_with(Rc::new(Closure {
            call: Cell::new(Some(reaction)),
            outcome: Cell::new(None),
        }));
    }

    fn react_with(&self, reaction: Rc<dyn Reaction<T, E>>) {
        let jobs = jobs();
        let frame = jobs.frame.borrow().clone();
        let settled = match &mut *self.0.state.borrow_mut() {
            State::Pending(reactions) => {
                reactions.push((frame, reaction));
                None
            }
            State::Fulfilled(value) => Some((frame, Ok(value.clone()), reaction)),
            State::Rejected(reason) => Some((frame, Err(reason.clone()), reaction)),
            State::Spent => unreachable!("a spent promise has no handle to react with"),
        };
        if !self.0.handled.replace(true) && matches!(*self.0.state.borrow(), State::Rejected(_)) {
            // HostPromiseRejectionTracker(promise, "handle").
            let id = self.0.id;
            jobs.rejections
                .borrow_mut()
                .retain(|pending| pending.id != id);
        }
        if let Some((frame, outcome, reaction)) = settled {
            if reaction.immediate() {
                if let Job::React(watch) = reaction.job(outcome) {
                    watch.run();
                }
                return;
            }
            jobs.micro
                .borrow_mut()
                .push_back((frame, reaction.job(outcome)));
            jobs.note_queued(1);
        }
    }

    /// Hears the promise settle (X3b-2d, option B): `watch` runs at the
    /// settlement itself, in its place among the promise's reactions (the
    /// jobs of those registered before it queued and heard, [`on_queue`],
    /// those after it not yet), or at once when it has settled; never as a
    /// job. Like
    /// a reaction it handles a rejection. It is how a host promise that
    /// stands for this one settles in the same instant, so the host's own
    /// reactions to it are queued where V8 would queue them.
    pub fn watch(&self, watch: impl FnOnce(Result<T, E>) + 'static) {
        self.react_with(Rc::new(Watch(Closure {
            call: Cell::new(Some(watch)),
            outcome: Cell::new(None),
        })));
    }

    /// `promise.then(onFulfilled, onRejected)`.
    pub fn then<U: Clone + 'static>(
        &self,
        on_fulfilled: impl FnOnce(T) -> Result<Resolution<U, E>, E> + 'static,
        on_rejected: impl FnOnce(E) -> Result<Resolution<U, E>, E> + 'static,
    ) -> Promise<U, E> {
        let (derived, resolvers) = Promise::with_resolvers();
        self.react(move |result| {
            let outcome = match result {
                Ok(value) => on_fulfilled(value),
                Err(reason) => on_rejected(reason),
            };
            match outcome {
                Ok(resolution) => resolvers.resolve_last(resolution),
                Err(reason) => resolvers.reject_last(reason),
            }
        });
        derived
    }

    /// `promise.then(onFulfilled)`: a rejection passes through.
    pub fn then_ok<U: Clone + 'static>(
        &self,
        on_fulfilled: impl FnOnce(T) -> Result<Resolution<U, E>, E> + 'static,
    ) -> Promise<U, E> {
        self.then(on_fulfilled, Err)
    }

    /// `promise.catch(onRejected)`: a value passes through.
    pub fn catch(
        &self,
        on_rejected: impl FnOnce(E) -> Result<Resolution<T, E>, E> + 'static,
    ) -> Promise<T, E> {
        self.then(|value| Ok(Resolution::Value(value)), on_rejected)
    }

    /// `promise.finally(onFinally)`, by the specification's thenFinally and
    /// catchFinally: what `onFinally` returns is awaited through
    /// `Promise.resolve(result).then(…)`, so the outcome comes later than a
    /// `then` would give it.
    pub fn finally<V: Clone + 'static>(
        &self,
        on_finally: impl FnOnce() -> Result<Resolution<V, E>, E> + 'static,
    ) -> Promise<T, E> {
        let shared = Rc::new(RefCell::new(Some(on_finally)));
        let again = shared.clone();
        self.then(
            move |value: T| {
                let on_finally = shared.borrow_mut().take().expect("finally runs once");
                let settled = Promise::resolve(on_finally()?);
                Ok(Resolution::Promise(
                    settled.then_ok(move |_| Ok(Resolution::Value(value))),
                ))
            },
            move |reason: E| {
                let on_finally = again.borrow_mut().take().expect("finally runs once");
                let settled = Promise::resolve(on_finally()?);
                Ok(Resolution::Promise(settled.then_ok(move |_| Err(reason))))
            },
        )
    }

    /// `Promise.all(items)`.
    pub fn all(items: Vec<Resolution<T, E>>) -> Promise<Vec<T>, E> {
        Promise::all_into(items, |values| values)
    }

    /// `Promise.all(items)` whose array is held as `U` (`into` shapes the
    /// values when it fulfils, adding no job).
    pub fn all_into<U: Clone + 'static>(
        items: Vec<Resolution<T, E>>,
        into: impl FnOnce(Vec<T>) -> U + 'static,
    ) -> Promise<U, E> {
        let (promise, resolvers) = Promise::with_resolvers();
        let into = Rc::new(RefCell::new(Some(into)));
        let values: Rc<RefCell<Vec<Option<T>>>> = Rc::new(RefCell::new(Vec::new()));
        let remaining = Rc::new(Cell::new(1usize));
        let finish = {
            let (values, resolvers) = (values.clone(), resolvers.clone());
            move || {
                let values = values
                    .borrow_mut()
                    .drain(..)
                    .map(|value| value.expect("every element"))
                    .collect();
                let into = into.borrow_mut().take().expect("all settles once");
                resolvers.fulfill(into(values));
            }
        };
        let finish = Rc::new(finish);
        for (index, item) in items.into_iter().enumerate() {
            values.borrow_mut().push(None);
            let next = Promise::resolve(item);
            remaining.set(remaining.get() + 1);
            let called = Rc::new(Cell::new(false));
            let (values, remaining, finish, reject) = (
                values.clone(),
                remaining.clone(),
                finish.clone(),
                resolvers.clone(),
            );
            let _ = next.then::<()>(
                move |value| {
                    if !called.replace(true) {
                        values.borrow_mut()[index] = Some(value);
                        remaining.set(remaining.get() - 1);
                        if remaining.get() == 0 {
                            finish();
                        }
                    }
                    Ok(Resolution::Value(()))
                },
                move |reason| {
                    reject.reject(reason);
                    Ok(Resolution::Value(()))
                },
            );
        }
        remaining.set(remaining.get() - 1);
        if remaining.get() == 0 {
            finish();
        }
        promise
    }

    /// `Promise.allSettled(items)`: each outcome, in order.
    pub fn all_settled(items: Vec<Resolution<T, E>>) -> Promise<Vec<Result<T, E>>, E> {
        let (promise, resolvers) = Promise::with_resolvers();
        let values: Outcomes<T, E> = Rc::new(RefCell::new(Vec::new()));
        let remaining = Rc::new(Cell::new(1usize));
        let finish = Rc::new({
            let (values, resolvers) = (values.clone(), resolvers.clone());
            move || {
                let values = values
                    .borrow_mut()
                    .drain(..)
                    .map(|value| value.expect("every element"))
                    .collect();
                resolvers.fulfill(values);
            }
        });
        for (index, item) in items.into_iter().enumerate() {
            values.borrow_mut().push(None);
            let next = Promise::resolve(item);
            remaining.set(remaining.get() + 1);
            let called = Rc::new(Cell::new(false));
            let record = {
                let (values, remaining, finish) =
                    (values.clone(), remaining.clone(), finish.clone());
                Rc::new(move |outcome: Result<T, E>| {
                    if !called.replace(true) {
                        values.borrow_mut()[index] = Some(outcome);
                        remaining.set(remaining.get() - 1);
                        if remaining.get() == 0 {
                            finish();
                        }
                    }
                })
            };
            let on_rejected = record.clone();
            let _ = next.then::<()>(
                move |value| {
                    record(Ok(value));
                    Ok(Resolution::Value(()))
                },
                move |reason| {
                    on_rejected(Err(reason));
                    Ok(Resolution::Value(()))
                },
            );
        }
        remaining.set(remaining.get() - 1);
        if remaining.get() == 0 {
            finish();
        }
        promise
    }

    /// `Promise.race(items)`.
    pub fn race(items: Vec<Resolution<T, E>>) -> Promise<T, E> {
        let (promise, resolvers) = Promise::with_resolvers();
        for item in items {
            let (resolve, reject) = (resolvers.clone(), resolvers.clone());
            let _ = Promise::resolve(item).then::<()>(
                move |value| {
                    resolve.fulfill(value);
                    Ok(Resolution::Value(()))
                },
                move |reason| {
                    reject.reject(reason);
                    Ok(Resolution::Value(()))
                },
            );
        }
        promise
    }
}

/// `await value` for a plain value: a promise fulfilled with it.
pub fn value<T: Clone + 'static, E: Clone + 'static>(value: T) -> Promise<T, E> {
    Promise::resolve(Resolution::Value(value))
}

/// The next promise's identity (what the rejection tracker matches), drawn
/// for every promise JavaScript would make, kept or not.
fn next_promise_id() -> u64 {
    let jobs = jobs();
    let id = jobs.next_promise.get() + 1;
    jobs.next_promise.set(id);
    id
}

/// `Promise.resolve(resolution)` reacted to at once (PerformPromiseThen
/// on it, with no other handle): a plain value queues the reaction's job
/// now, in the current frame, as reacting to a promise fulfilled with it
/// does, without making that promise.
pub(crate) fn react_to<T: Clone + 'static, E: Clone + 'static>(
    resolution: Resolution<T, E>,
    reaction: impl FnOnce(Result<T, E>) + 'static,
) {
    match resolution {
        Resolution::Promise(promise) => promise.react(reaction),
        Resolution::Value(value) => {
            next_promise_id();
            queue_microtask(move || reaction(Ok(value)));
        }
    }
}

/// One async function call in progress.
struct Task {
    body: RefCell<Option<Pin<Box<dyn Future<Output = ()>>>>>,
    /// Awaits begun during the current resumption.
    awaits: Cell<u32>,
}

impl Task {
    fn new(body: Pin<Box<dyn Future<Output = ()>>>) -> Rc<Task> {
        LIVE_TASKS.with(|live| live.set(live.get() + 1));
        Rc::new(Task {
            body: RefCell::new(Some(body)),
            awaits: Cell::new(0),
        })
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        let _ = LIVE_TASKS.try_with(|live| live.set(live.get() - 1));
    }
}

fn resume(task: &Rc<Task>) {
    let mut body = task
        .body
        .borrow_mut()
        .take()
        .expect("an async function resumed while it runs");
    TASKS.with(|tasks| tasks.borrow_mut().push(task.clone()));
    task.awaits.set(0);
    let polled = body.as_mut().poll(&mut Context::from_waker(Waker::noop()));
    TASKS.with(|tasks| tasks.borrow_mut().pop());
    if polled.is_pending() {
        match task.awaits.get() {
            1 => *task.body.borrow_mut() = Some(body),
            0 => panic!(
                "an async function suspended on something other than a JavaScript await (a plain Rust future)"
            ),
            _ => panic!("an async function suspended on two awaits at once (join! or select!)"),
        }
    }
}

/// An async function call: `body` runs now up to its first await; what it
/// returns resolves the returned promise (a promise returned is followed,
/// two jobs later), what it throws rejects it.
///
/// Started with this thread's stack budget spent (an async recursion far
/// deeper than the ledger's own), it does not run `body`: the promise it
/// returns is rejected with a `RangeError`, which the caller's await
/// throws, as JavaScript throws one at the call (there with no job before
/// the caller sees it).
pub fn async_fn<T: Clone + 'static, E: Clone + 'static>(
    body: impl Future<Output = Result<Resolution<T, E>, E>> + 'static,
) -> Promise<T, E> {
    if stack_exhausted() {
        return Promise::reject(js_error("RangeError", "Maximum call stack size exceeded"));
    }
    let (promise, resolvers) = Promise::with_resolvers();
    let task = Task::new(Box::pin(async move {
        match body.await {
            Ok(resolution) => resolvers.resolve_last(resolution),
            Err(reason) => resolvers.reject_last(reason),
        }
    }));
    resume(&task);
    promise
}

/// The task running now, which an await suspends.
fn awaiting_task() -> Rc<Task> {
    let task = TASKS
        .with(|tasks| tasks.borrow().last().cloned())
        .expect("await outside an async function");
    task.awaits.set(task.awaits.get() + 1);
    task
}

/// An await's reaction: the outcome it receives and the task it resumes.
/// The reaction (held by the promise, then by its job) holds the task; the
/// await holds the reaction weakly, so an await whose promise is dropped
/// by everyone frees its task, as before.
struct AwaitSlot<T, E> {
    task: Cell<Option<Rc<Task>>>,
    outcome: Cell<Option<Result<T, E>>>,
}

impl<T: 'static, E: 'static> Reaction<T, E> for AwaitSlot<T, E> {
    fn job(self: Rc<Self>, outcome: Result<T, E>) -> Job {
        self.outcome.set(Some(outcome));
        Job::React(self)
    }
}

impl<T: 'static, E: 'static> Runnable for AwaitSlot<T, E> {
    fn run(self: Rc<Self>) {
        let task = self.task.take().expect("an await resumes once");
        resume(&task);
    }
}

/// `await promise`: suspends always; resumes in the job of the promise's
/// reaction with its value or reason.
pub struct Await<T: 'static, E: 'static> {
    promise: Option<Promise<T, E>>,
    slot: std::rc::Weak<AwaitSlot<T, E>>,
}

impl<T: Clone + 'static, E: Clone + 'static> Future for Await<T, E> {
    type Output = Result<T, E>;

    fn poll(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Result<T, E>> {
        if let Some(promise) = self.promise.take() {
            let slot = Rc::new(AwaitSlot {
                task: Cell::new(Some(awaiting_task())),
                outcome: Cell::new(None),
            });
            self.slot = Rc::downgrade(&slot);
            promise.react_with(slot);
            return Poll::Pending;
        }
        match self.slot.upgrade().and_then(|slot| slot.outcome.take()) {
            Some(result) => Poll::Ready(result),
            None => panic!(
                "an await polled before its promise settled (join!, select! or a plain future)"
            ),
        }
    }
}

impl<T: Clone + 'static, E: Clone + 'static> IntoFuture for Promise<T, E> {
    type Output = Result<T, E>;
    type IntoFuture = Await<T, E>;

    fn into_future(self) -> Await<T, E> {
        Await {
            promise: Some(self),
            slot: std::rc::Weak::new(),
        }
    }
}

/// `await value` of a plain value (`await js::value(v)`): suspends always,
/// and resumes in a job queued now, in the current frame (or `frame`), as
/// the reaction to a promise fulfilled with `value` is; the value waits in
/// the await itself, and no promise is made (its identity is drawn, as
/// JavaScript makes one).
pub struct AwaitValue<T: 'static, E: 'static> {
    value: Option<T>,
    frame: Option<Frame>,
    waiting: bool,
    error: PhantomData<fn() -> E>,
}

// The value is moved out, never pinned: the await is `Unpin` whatever `T` is.
impl<T: 'static, E: 'static> Unpin for AwaitValue<T, E> {}

/// `await value` (see [`AwaitValue`]).
pub fn await_value<T: Clone + 'static, E: Clone + 'static>(value: T) -> AwaitValue<T, E> {
    AwaitValue {
        value: Some(value),
        frame: None,
        waiting: false,
        error: PhantomData,
    }
}

/// `await value` whose continuation runs in `frame`: V8's `yield` of a
/// value that is not a promise (`agen`), whose job carries no async
/// context frame.
pub(crate) fn await_value_in<T: Clone + 'static, E: Clone + 'static>(
    value: T,
    frame: Frame,
) -> AwaitValue<T, E> {
    AwaitValue {
        value: Some(value),
        frame: Some(frame),
        waiting: false,
        error: PhantomData,
    }
}

impl<T: Clone + 'static, E: Clone + 'static> Future for AwaitValue<T, E> {
    type Output = Result<T, E>;

    fn poll(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Result<T, E>> {
        if !self.waiting {
            self.waiting = true;
            next_promise_id();
            let task = awaiting_task();
            let jobs = jobs();
            let frame = match self.frame.take() {
                Some(frame) => frame,
                None => jobs.frame.borrow().clone(),
            };
            jobs.micro
                .borrow_mut()
                .push_back((frame, Job::Resume(task)));
            jobs.note_queued(1);
            return Poll::Pending;
        }
        // `Unpin`: the value is moved out of the future.
        let value = self.value.take();
        match value {
            Some(value) => Poll::Ready(Ok(value)),
            None => panic!("an await of a value polled twice after it resumed"),
        }
    }
}

/// `await Promise.resolve(resolution)` (`await x`): a promise is awaited,
/// a plain value as [`AwaitValue`].
pub enum Awaited<T: 'static, E: 'static> {
    Promise(Await<T, E>),
    Value(AwaitValue<T, E>),
}

/// `await resolution`.
pub fn awaited<T: Clone + 'static, E: Clone + 'static>(
    resolution: Resolution<T, E>,
) -> Awaited<T, E> {
    match resolution {
        Resolution::Promise(promise) => Awaited::Promise(promise.into_future()),
        Resolution::Value(value) => Awaited::Value(await_value(value)),
    }
}

impl<T: Clone + 'static, E: Clone + 'static> Future for Awaited<T, E> {
    type Output = Result<T, E>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<T, E>> {
        match self.get_mut() {
            Awaited::Promise(promise) => Pin::new(promise).poll(cx),
            Awaited::Value(value) => Pin::new(value).poll(cx),
        }
    }
}

impl<T: Clone + 'static, E: Clone + 'static> IntoFuture for &Promise<T, E> {
    type Output = Result<T, E>;
    type IntoFuture = Await<T, E>;

    fn into_future(self) -> Await<T, E> {
        self.clone().into_future()
    }
}

/// A body resumed synchronously by its owner, as a generator is by `next()`
/// (the base an async generator is built on; `async_fn` is resumed by jobs
/// only). It starts at its first `resume`; inside, [`suspend`] stops it
/// until the next `resume`, and its awaits are JavaScript awaits.
#[derive(Clone)]
pub struct Coroutine(Rc<Task>);

impl Coroutine {
    pub fn new(body: impl Future<Output = ()> + 'static) -> Coroutine {
        Coroutine(Task::new(Box::pin(body)))
    }

    /// Runs the body now up to its next suspension (an await or `suspend`).
    pub fn resume(&self) {
        resume(&self.0);
    }
}

/// The identity of the async function call or coroutine running now (0
/// outside any): `for await`'s close guard tells a loop its own body left
/// from one dropped with an abandoned task.
pub(crate) fn running_task() -> usize {
    TASKS.with(|tasks| {
        tasks
            .borrow()
            .last()
            .map_or(0, |task| Rc::as_ptr(task) as usize)
    })
}

/// The coroutine running now, as a handle its owner can resume later (an
/// async generator takes its body's task back when the body suspends).
pub(crate) fn running_coroutine() -> Coroutine {
    Coroutine(
        TASKS
            .with(|tasks| tasks.borrow().last().cloned())
            .expect("a coroutine is running"),
    )
}

/// Stops the current coroutine until its owner resumes it.
pub fn suspend() -> Suspend {
    Suspend { suspended: false }
}

pub struct Suspend {
    suspended: bool,
}

impl Future for Suspend {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<()> {
        if self.suspended {
            return Poll::Ready(());
        }
        self.suspended = true;
        let task = TASKS
            .with(|tasks| tasks.borrow().last().cloned())
            .expect("suspend outside a coroutine");
        task.awaits.set(task.awaits.get() + 1);
        Poll::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::testing::test_loop;
    use crate::value::W;

    /// `f(n) = async () => n === 0 ? 0 : 1 + await f(n - 1)`.
    fn nest(n: u32) -> Promise<f64, W> {
        async_fn(async move {
            if n == 0 {
                return Ok(Resolution::Value(0.0));
            }
            let below = nest(n - 1).await?;
            Ok(Resolution::Value(below + 1.0))
        })
    }

    fn outcome<T: Clone + 'static>(promise: &Promise<T, W>) -> Rc<RefCell<Option<Result<T, W>>>> {
        let seen = Rc::new(RefCell::new(None));
        let (ok, err) = (seen.clone(), seen.clone());
        let _ = promise.then::<()>(
            move |value| {
                *ok.borrow_mut() = Some(Ok(value));
                Ok(Resolution::Value(()))
            },
            move |reason| {
                *err.borrow_mut() = Some(Err(reason));
                Ok(Resolution::Value(()))
            },
        );
        seen
    }

    /// Runs `test` on a thread with the loop thread's stack and budget
    /// (`process::LOOP_STACK`), as the shipped process runs its loop.
    fn on_loop_thread(test: impl FnOnce() + Send + 'static) {
        std::thread::Builder::new()
            .stack_size(crate::process::LOOP_STACK)
            .spawn(move || {
                set_stack_budget(crate::process::LOOP_STACK_BUDGET);
                test();
            })
            .expect("a thread")
            .join()
            .expect("the test passed");
    }

    /// The ledger's recursions go a directory tree deep; 10,000 nested async
    /// calls (where the review's probe overflowed the 8 MiB main thread)
    /// complete on the loop thread.
    #[test]
    fn ten_thousand_nested_async_calls_complete_on_the_loop_thread() {
        on_loop_thread(|| {
            let (event_loop, _) = test_loop();
            let seen = outcome(&nest(10_000));
            event_loop.checkpoint();
            assert!(matches!(*seen.borrow(), Some(Ok(depth)) if depth == 10_000.0));
        });
    }

    /// Past the budget a start fails with a catchable `RangeError` that
    /// every level rethrows, as in JavaScript; the process lives on.
    #[test]
    fn an_async_recursion_past_the_stack_budget_rejects_with_a_range_error() {
        on_loop_thread(|| {
            set_stack_budget(256 << 10);
            let (event_loop, _) = test_loop();
            let seen = outcome(&nest(1_000_000));
            event_loop.checkpoint();
            let failure = seen.borrow_mut().take();
            let Some(Err(W::Error(error))) = failure else {
                panic!("no RangeError");
            };
            assert_eq!(error.name.to_string_lossy(), "RangeError");
            assert_eq!(
                error.message.to_string_lossy(),
                "Maximum call stack size exceeded"
            );
            // The budget is spent no more: the loop goes on.
            let after = outcome(&nest(10));
            event_loop.checkpoint();
            assert!(matches!(*after.borrow(), Some(Ok(depth)) if depth == 10.0));
            assert_eq!(live_tasks(), 0);
        });
    }

    /// A pending chain of a million links (`tail = tail.then(…)`, and
    /// async functions each awaiting the one before) drops without
    /// recursion, on the 2 MiB stack of a test thread.
    #[test]
    fn a_pending_chain_of_a_million_links_drops_without_recursion() {
        let _ = test_loop();
        let (head, settle) = Promise::<u32, W>::with_resolvers();
        let mut tail = head.clone();
        for _ in 0..1_000_000 {
            tail = tail.then_ok(|value| Ok(Resolution::Value(value + 1)));
        }
        let mut waiting = tail;
        for _ in 0..100_000 {
            let previous = waiting.clone();
            waiting = async_fn(async move { Ok(Resolution::Value(previous.await? + 1)) });
        }
        assert_eq!(live_tasks(), 100_000);
        drop((head, settle, waiting));
        assert_eq!(live_tasks(), 0);
    }

    /// Option B's hooks: every microtask job is heard as it is queued, in
    /// queue order (a reaction to a settled promise, an await of a value,
    /// `queueMicrotask`, a settlement's reactions), and `run_next` runs only
    /// the oldest; a host queue that mirrors each one runs both in one order.
    #[test]
    fn option_b_hears_each_job_as_it_is_queued_and_runs_the_oldest_alone() {
        let (event_loop, _) = test_loop();
        let heard = Rc::new(Cell::new(0usize));
        let counter = heard.clone();
        on_queue(Some(Rc::new(move |count| {
            counter.set(counter.get() + count)
        })));
        let order = Rc::new(RefCell::new(Vec::new()));
        let (head, settle) = Promise::<u32, W>::with_resolvers();
        for name in ["first", "second"] {
            let order = order.clone();
            let _ = head.then_ok(move |value| {
                order.borrow_mut().push(format!("{name} {value}"));
                Ok(Resolution::Value(()))
            });
        }
        assert_eq!(
            heard.get(),
            0,
            "reactions to a pending promise queue nothing"
        );
        let early = order.clone();
        queue_microtask(move || early.borrow_mut().push("queued".to_string()));
        assert_eq!(heard.get(), 1);
        settle.fulfill(7);
        assert_eq!(heard.get(), 3, "both reactions, as the promise settles");
        let task = order.clone();
        let _ = async_fn::<(), W>(async move {
            await_value::<u32, W>(1).await?;
            task.borrow_mut().push("resumed".to_string());
            Ok(Resolution::Value(()))
        });
        assert_eq!(heard.get(), 4, "the await of a value");
        assert!(run_next());
        assert_eq!(*order.borrow(), ["queued"], "the oldest job alone");
        assert!(run_next() && run_next() && run_next());
        assert_eq!(
            *order.borrow(),
            ["queued", "first 7", "second 7", "resumed"]
        );
        assert!(!run_next(), "nothing left");
        on_queue(None);
        queue_microtask(|| {});
        assert_eq!(heard.get(), 4, "taken off");
        event_loop.checkpoint();
    }

    /// X3b-2d: a watch runs at the settlement in its place among the
    /// promise's reactions (the jobs before it heard first, those after it
    /// not yet), at once on a settled promise, and never as a job; and
    /// `settle_in_place` runs the reactions a settlement queues in the
    /// caller's job, unheard, while what they queue is heard.
    #[test]
    fn a_watch_runs_in_its_place_and_settle_in_place_runs_the_awaiters_now() {
        let (event_loop, _) = test_loop();
        let heard = Rc::new(Cell::new(0usize));
        let counter = heard.clone();
        on_queue(Some(Rc::new(move |count| {
            counter.set(counter.get() + count)
        })));
        let order = Rc::new(RefCell::new(Vec::new()));
        let (head, settle) = Promise::<u32, W>::with_resolvers();
        let before = order.clone();
        let _ = head.then_ok(move |value| {
            before.borrow_mut().push(format!("before {value}"));
            Ok(Resolution::Value(()))
        });
        let (watched, seen) = (order.clone(), heard.clone());
        head.watch(move |outcome| {
            let heard_then = seen.get();
            watched
                .borrow_mut()
                .push(format!("watch {:?} heard {heard_then}", outcome.ok()));
        });
        let after = order.clone();
        let _ = head.then_ok(move |value| {
            after.borrow_mut().push(format!("after {value}"));
            Ok(Resolution::Value(()))
        });
        settle.fulfill(3);
        assert_eq!(
            *order.borrow(),
            ["watch Some(3) heard 1"],
            "in its place, not a job"
        );
        assert_eq!(heard.get(), 2);
        let late = order.clone();
        head.watch(move |_| late.borrow_mut().push("late watch".to_string()));
        assert_eq!(
            heard.get(),
            2,
            "a watch of a settled promise runs at once, queuing nothing"
        );
        assert!(run_next() && run_next() && !run_next());
        assert_eq!(
            *order.borrow(),
            ["watch Some(3) heard 1", "late watch", "before 3", "after 3"]
        );

        order.borrow_mut().clear();
        let (port, answer) = Promise::<u32, W>::with_resolvers();
        let awaiter = order.clone();
        let _ = async_fn::<(), W>(async move {
            let value = port.await?;
            awaiter.borrow_mut().push(format!("resumed {value}"));
            queue_microtask({
                let next = awaiter.clone();
                move || next.borrow_mut().push("queued by the awaiter".to_string())
            });
            Ok(Resolution::Value(()))
        });
        let heard_before = heard.get();
        settle_in_place(move || answer.fulfill(9));
        assert_eq!(
            *order.borrow(),
            ["resumed 9"],
            "the awaiter ran in the caller's job"
        );
        assert_eq!(
            heard.get(),
            heard_before + 1,
            "only what the awaiter queued is heard"
        );
        assert!(run_next() && !run_next());
        assert_eq!(*order.borrow(), ["resumed 9", "queued by the awaiter"]);
        on_queue(None);
        event_loop.checkpoint();
    }

    /// The same chain settled: one job per link, iteratively.
    #[test]
    fn a_chain_of_a_hundred_thousand_links_settles() {
        let (event_loop, _) = test_loop();
        let (head, settle) = Promise::<u32, W>::with_resolvers();
        let mut tail = head;
        for _ in 0..100_000 {
            tail = tail.then_ok(|value| Ok(Resolution::Value(value + 1)));
        }
        let seen = outcome(&tail);
        settle.fulfill(0);
        event_loop.checkpoint();
        assert!(matches!(*seen.borrow(), Some(Ok(100_000))));
    }
}
