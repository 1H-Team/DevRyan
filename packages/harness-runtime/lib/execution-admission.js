import { AsyncLocalStorage } from 'node:async_hooks';
import { hostDeadlineExpired } from './host-stall-clock.js';

const context = new AsyncLocalStorage();
export const executionRemainingMs = () => Math.max(0, (context.getStore()?.deadline ?? Infinity) - Date.now());
export const executionDiagnostic = (record) => context.getStore()?.report?.(record);
// True while an admission, summary or observation journals this work.
export const executionReporting = () => typeof context.getStore()?.report === 'function';
export const executionSignal = () => context.getStore()?.signal;
export const checkExecutionAdmission = () => executionSignal()?.throwIfAborted();
export const executionProgressMeter = () => context.getStore()?.meter;
// Optional private-companion observations, never authorization inputs. Older
// companions remain valid and report unknown origin rather than a guessed one.
// Native host kinds (shell, writer, read) each run one confined process.
const NATIVE_PROCESS_KINDS = new Set(['shell', 'writer', 'read']);
export const executionToolMetadata = (input) => ({
  ...(['builtin', 'custom'].includes(input?.toolOrigin) ? { toolOrigin: input.toolOrigin } : {}),
  ...(['direct-admit', 'direct-finish'].includes(input?.action) ? { executionTier: 'direct' }
    : ['control', 'process'].includes(input?.kind) ? { executionTier: input.kind }
      : NATIVE_PROCESS_KINDS.has(input?.kind) ? { executionTier: 'process' } : {}),
  ...(['custom_tool', 'native_reads_disabled', 'direct_admission_failed'].includes(input?.fallbackReason)
    ? { fallbackReason: input.fallbackReason } : {}),
});
export const executionProgress = () => { const meter = executionProgressMeter(); if (meter) meter.progress = Date.now(); };
export const withExecutionSlotWait = async (action) => {
  const current = executionProgressMeter();
  if (current) current.waiters++;
  try { return await action(); }
  finally { if (current) { current.waiters--; current.progress = Date.now(); } }
};
export const withoutExecutionDeadline = (action) => context.run(context.getStore() ? { ...context.getStore(), signal: undefined, deadline: undefined } : undefined, action);

// Latest progress across a meter and the meters it follows (queued callers
// follow the current lock holder). A meter waiting on a bounded I/O slot is
// making progress by definition.
const followedProgress = (start) => {
  let progress = start.progress, waiting = false;
  const seen = new Set();
  for (let meter = start; meter && !seen.has(meter); meter = meter.following) {
    seen.add(meter); progress = Math.max(progress, meter.progress); waiting ||= meter.waiters > 0;
  }
  return { progress, waiting };
};

// With a summary, an admission journals one record carrying per-phase counts
// and time, and only when it failed or took at least `minMs`. A phase is still
// journaled immediately when it fails, and as started/completed once it runs
// for `slowMs` (default 2 s), so a hang remains visible while it happens.
const SLOW_PHASE_MS = 2_000;
const MAX_SUMMARY_STEPS = 32;
const recordStep = (current, phase, elapsedMs, count = 1) => {
  const steps = current?.summary?.steps;
  if (!steps || (!steps.has(phase) && steps.size >= MAX_SUMMARY_STEPS)) return;
  const step = steps.get(phase) ?? { count: 0, elapsedMs: 0 };
  step.count += count; step.elapsedMs += elapsedMs;
  steps.set(phase, step);
};
const formatSteps = (steps) => [...steps].map(([phase, step]) => `${phase}:${step.count}/${step.elapsedMs}`).join(',');
const createSummary = (summary, root) => ({ root, steps: new Map(), minMs: Math.max(0, Number(summary.minMs) || 0),
  slowMs: Number(summary.slowMs) > 0 ? Number(summary.slowMs) : SLOW_PHASE_MS });
const createReport = (input, onDiagnostic) => {
  const identity = { ...executionToolMetadata(input), ...Object.fromEntries(['sessionID', 'userMessageID', 'messageID', 'callID'].flatMap((key) =>
    typeof input[key] === 'string' && input[key].length <= 512 ? [[key, input[key]]] : [])) };
  return (record) => {
    try { onDiagnostic?.({ event: 'session_execution', ...identity, ...record }); } catch { /* Observer only. */ }
  };
};

// Never race active work against a timer: the caller retains ownership until
// its filesystem operations, child processes and finalizers have settled.
// `timeoutMs` is an absolute cap. With `idleMs`, admission also expires once
// neither this work nor the lock holder it waits behind has progressed for
// that long, so queueing behind productive work does not end a turn.
// `phase` names the root record (default `admission`); a preparation is its
// own root, so its time is never reported twice (admission and preparation).
export async function withExecutionAdmission(input, action, { timeoutMs = 25_000, idleMs, onDiagnostic, signal, summary, phase = 'admission' } = {}) {
  const controller = new AbortController();
  const expired = Object.assign(new Error('local_execution_timeout'), { code: 'local_execution_timeout', status: 503 });
  const started = Date.now();
  const meter = { progress: started, waiters: 0 };
  const idle = Number.isFinite(idleMs) && idleMs > 0 && idleMs < timeoutMs ? idleMs : null;
  // The idle limit counts only time this host could run: while its event loop
  // is stalled, the work cannot report progress. `timeoutMs` stays a
  // wall-clock cap.
  const timer = idle === null ? setTimeout(() => controller.abort(expired), timeoutMs) : setInterval(() => {
    const now = Date.now(), observed = followedProgress(meter);
    if (now - started >= timeoutMs || (!observed.waiting && hostDeadlineExpired(observed.progress, idle, timeoutMs))) controller.abort(expired);
  }, Math.min(idle, 1000));
  const combined = signal ? AbortSignal.any([signal, controller.signal]) : controller.signal;
  const report = createReport(input, onDiagnostic);
  const summarized = summary ? createSummary(summary, phase) : undefined;
  try {
    return await context.run({ signal: combined, deadline: started + timeoutMs, report, meter, summary: summarized }, () => executionPhase(phase, action));
  } finally { clearTimeout(timer); clearInterval(timer); }
}

// Observation only: journals one `phase` record with per-step timings when the
// action failed or took at least `minMs`, exactly like an admission summary,
// but adds no signal, deadline or meter. Work that ran without an admission
// keeps its cancellation and queueing behaviour.
export async function withExecutionSummary(input, action, { phase, onDiagnostic, minMs, slowMs } = {}) {
  if (typeof phase !== 'string' || !phase) throw new TypeError('withExecutionSummary requires a phase');
  const report = createReport(input, onDiagnostic);
  return context.run({ ...context.getStore(), report, summary: createSummary({ minMs, slowMs }, phase) }, () => executionPhase(phase, action));
}

// Like withExecutionSummary, for paths that ran without any execution context
// (native direct admissions and finishes): failures keep their original error
// and code, because timeout errors are rewrapped only for work that had a
// context before. Inside an existing context it is withExecutionSummary.
export async function withExecutionObservation(input, action, { phase, onDiagnostic, minMs, slowMs } = {}) {
  if (context.getStore()) return withExecutionSummary(input, action, { phase, onDiagnostic, minMs, slowMs });
  if (typeof phase !== 'string' || !phase) throw new TypeError('withExecutionObservation requires a phase');
  const report = createReport(input, onDiagnostic);
  return context.run({ report, summary: createSummary({ minMs, slowMs }, phase), observeOnly: true }, () => executionPhase(phase, action));
}

// Publication already owns its cancellation boundaries. Timing its root must
// neither reject a committed result nor replace the original failure.
export async function withExecutionTiming(input, action, { phase, onDiagnostic, minMs, slowMs } = {}) {
  if (typeof phase !== 'string' || !phase) throw new TypeError('withExecutionTiming requires a phase');
  const report = createReport(input, onDiagnostic);
  const summary = createSummary({ minMs, slowMs }, phase);
  return context.run({ ...context.getStore(), report, summary }, async () => {
    const started = Date.now();
    let completed = false;
    const timer = setTimeout(() => report({ phase, state: 'started', slow: true }), summary.slowMs);
    timer.unref?.();
    try { const result = await action(); completed = true; return result; }
    finally {
      clearTimeout(timer);
      const elapsedMs = Date.now() - started;
      if (!completed || elapsedMs >= summary.minMs) report({ phase, state: completed ? 'completed' : 'failed', elapsedMs,
        steps: formatSteps(summary.steps), ...(!completed ? { code: 'local_execution_failed' } : {}) });
    }
  });
}

// Timing-only steps for an active summary. Unlike executionPhase, they never
// check the admission signal, so code that did not observe cancellation
// before (for example the session-changes queue) cannot start throwing.
// `count` (default 1) lets one call record many units, such as files copied.
export const executionStep = (phase, elapsedMs, count = 1) => recordStep(context.getStore(), phase, elapsedMs,
  Number.isSafeInteger(count) && count >= 0 ? count : 1);
export async function timedExecutionStep(phase, action) {
  const current = context.getStore();
  if (!current?.summary) return action();
  const started = Date.now();
  try { return await action(); }
  finally { recordStep(current, phase, Date.now() - started); }
}

export async function executionPhase(phase, action) {
  const current = context.getStore();
  const started = Date.now();
  const summary = current?.summary;
  const slow = { reported: false, timer: null };
  if (!summary) current?.report?.({ phase, state: 'started' });
  else {
    slow.timer = setTimeout(() => { slow.reported = true; current.report?.({ phase, state: 'started', slow: true }); }, summary.slowMs);
    slow.timer.unref?.();
  }
  const settle = (record) => {
    clearTimeout(slow.timer);
    if (!summary) return current?.report?.(record);
    if (phase === summary.root) {
      if (record.state === 'failed' || record.elapsedMs >= summary.minMs) current.report?.({ ...record, steps: formatSteps(summary.steps) });
      return;
    }
    recordStep(current, phase, record.elapsedMs);
    if (slow.reported || record.state === 'failed' || record.elapsedMs >= summary.slowMs) current.report?.(record);
  };
  try {
    checkExecutionAdmission();
    const result = await action();
    checkExecutionAdmission();
    settle({ phase, state: 'completed', elapsedMs: Date.now() - started });
    return result;
  } catch (cause) {
    const failure = current?.signal?.aborted ? current.signal.reason
      : current && !current.observeOnly && (cause?.name === 'TimeoutError' || ['capture_timeout', 'LOCK_TIMEOUT'].includes(cause?.code))
        ? Object.assign(new Error('local_execution_timeout', { cause }), { code: 'local_execution_timeout', status: 503 }) : cause;
    settle({ phase, state: 'failed', elapsedMs: Date.now() - started,
      code: ['local_execution_timeout', 'execution_preparation_stalled', 'execution_poller_lost',
        'workspace_changing', 'local_execution_cleanup_timeout'].includes(failure?.code) ? failure.code : 'local_execution_failed' });
    throw failure;
  }
}

// Diagnostics for high-frequency phases inside a transaction: only a failure,
// or a completion slower than `slowMs`, reaches the journal. Errors and
// cancellation semantics are identical to executionPhase.
export async function quietExecutionPhase(phase, action, slowMs = 250) {
  const current = context.getStore();
  const started = Date.now();
  try {
    checkExecutionAdmission();
    const result = await action();
    checkExecutionAdmission();
    const elapsedMs = Date.now() - started;
    recordStep(current, phase, elapsedMs);
    if (elapsedMs >= slowMs) current?.report?.({ phase, state: 'completed', elapsedMs, slow: true });
    return result;
  } catch (cause) {
    const failure = current?.signal?.aborted ? current.signal.reason
      : current && !current.observeOnly && (cause?.name === 'TimeoutError' || ['capture_timeout', 'LOCK_TIMEOUT'].includes(cause?.code))
        ? Object.assign(new Error('local_execution_timeout', { cause }), { code: 'local_execution_timeout', status: 503 }) : cause;
    current?.report?.({ phase, state: 'failed', elapsedMs: Date.now() - started,
      code: ['local_execution_timeout', 'execution_preparation_stalled', 'execution_poller_lost',
        'workspace_changing', 'local_execution_cleanup_timeout'].includes(failure?.code) ? failure.code : 'local_execution_failed' });
    throw failure;
  }
}

// Only queue waiting may return early. The queued callback must still check
// the signal before acquiring a lock or changing durable state.
export async function waitForExecutionQueue(previous, progress) {
  const meter = executionProgressMeter();
  const following = meter?.following;
  if (meter && progress && meter !== progress) meter.following = progress;
  try { return await waitForQueue(previous); }
  finally {
    // Leaving the queue is progress: while queued, this caller followed the
    // holder, so its own meter is as old as its admission.
    if (meter) { meter.following = following; meter.progress = Date.now(); }
  }
}

// Work without an admission context still reports progress to callers that
// queue behind it (for example publication and revert transactions).
export const withExecutionMeter = (action) => {
  const current = context.getStore();
  if (current?.meter) return action();
  return context.run({ ...(current ?? {}), meter: { progress: Date.now(), waiters: 0 } }, action);
};

function waitForQueue(previous) {
  const signal = executionSignal();
  if (!signal) return previous;
  signal.throwIfAborted();
  return new Promise((resolve, reject) => {
    const abort = () => { cleanup(); reject(signal.reason); };
    const cleanup = () => signal.removeEventListener('abort', abort);
    signal.addEventListener('abort', abort, { once: true });
    previous.then((value) => { cleanup(); resolve(value); }, (error) => { cleanup(); reject(error); });
  });
}

// Cleanup gets 5 s of time this host could run, and at most 60 s.
export async function executionCleanup(action, { timeoutMs = 5_000, capMs = 60_000 } = {}) {
  const controller = new AbortController();
  const started = Date.now();
  const timer = setInterval(() => {
    if (hostDeadlineExpired(started, timeoutMs, capMs)) controller.abort(Object.assign(new Error('local_execution_cleanup_timeout'), {
      code: 'local_execution_cleanup_timeout', status: 503,
    }));
  }, Math.min(timeoutMs, 250));
  timer.unref?.();
  try {
    return await context.run({ ...context.getStore(), signal: controller.signal }, () => executionPhase('cleanup', action));
  } finally { clearInterval(timer); }
}

export async function withExecutionPreparation(input, action, { signal, onDiagnostic, summary, timeoutMs = 15 * 60_000, stallMs = 60_000 } = {}) {
  const controller = new AbortController();
  return withExecutionAdmission(input, async () => {
    const current = executionProgressMeter();
    const timer = setInterval(() => {
      // Copied admission contexts retain this meter. Joiners follow actual
      // producer progress without borrowing its cancellation or deadline.
      const { progress, waiting } = followedProgress(current);
      // Stalled means no progress during `stallMs` of time this host could
      // run, or during three times that long by the wall clock.
      if (!waiting && hostDeadlineExpired(progress, stallMs, stallMs * 3)) controller.abort(Object.assign(new Error('execution_preparation_stalled'), {
        code: 'execution_preparation_stalled', status: 503,
      }));
    }, Math.min(stallMs, 1000));
    try { return await action(); }
    finally { clearInterval(timer); }
  }, { timeoutMs, onDiagnostic, summary, phase: 'preparation', signal: signal ? AbortSignal.any([signal, controller.signal]) : controller.signal });
}

// Execution context across a thread boundary (session-mutation-host.js). The
// caller's context is reduced to plain values: deadline, whether it is
// cancellable, journaled, metered or summarized. The worker runs the call in
// an equivalent context, forwards its progress, reports and summary steps, and
// the caller applies them in its own context, so a remote call looks to
// admission, idle and stall timers exactly like local work.
export const captureExecutionContext = () => {
  const current = context.getStore();
  if (!current) return null;
  return {
    deadline: Number.isFinite(current.deadline) ? current.deadline : null,
    cancellable: Boolean(current.signal),
    reporting: typeof current.report === 'function',
    metered: Boolean(current.meter),
    summary: current.summary ? { minMs: current.summary.minMs, slowMs: current.summary.slowMs } : null,
    observeOnly: current.observeOnly === true,
  };
};
// The caller's side: the live context plus appliers for forwarded events.
export const remoteExecutionTarget = () => {
  const current = context.getStore();
  let waiting = false;
  return {
    signal: current?.signal,
    report: (record) => current?.report?.(record),
    progress: (state) => {
      const meter = current?.meter;
      if (!meter) return;
      meter.progress = Date.now();
      // Remote queue waits count as waiting, as a local slot wait does.
      if (state.waiting !== waiting) { meter.waiters += state.waiting ? 1 : -1; waiting = state.waiting; }
    },
    steps: (steps) => { for (const [phase, step] of steps) recordStep(current, phase, step.elapsedMs, step.count); },
    settle: () => { if (waiting && current?.meter) { current.meter.waiters -= 1; current.meter.progress = Date.now(); } waiting = false; },
  };
};
// The caller's side of a host callback the remote work made (an observer
// such as onMaterialize, or a function in the call's input): runs `action` in
// the current context with a meter whose progress and slot waits also reach
// the context's own meter and `onProgress(waiting)`, at most once per
// microtask. The remote side moves the meter of the context that called back,
// so callers queued behind that work follow the callback's progress, as they
// do when the ledger runs in this process.
export const withForwardedProgress = (onProgress, action) => {
  const current = context.getStore(), own = current?.meter;
  const local = { progress: Date.now(), waiters: 0, following: undefined };
  let scheduled = false;
  const notify = () => {
    if (scheduled) return;
    scheduled = true;
    queueMicrotask(() => { scheduled = false; try { onProgress(local.waiters > 0); } catch { /* Observer only. */ } });
  };
  const meter = {
    get progress() { return local.progress; },
    set progress(value) { local.progress = value; if (own) own.progress = value; notify(); },
    get waiters() { return local.waiters; },
    set waiters(value) { if (own) own.waiters += value - local.waiters; local.waiters = value; notify(); },
    get following() { return local.following; },
    set following(value) { local.following = value; },
  };
  return context.run({ ...(current ?? {}), meter }, action);
};
// The worker's side: runs `action` in a context equivalent to `captured`.
// `onReport` and `onProgress` forward records and meter state. Resolves
// `{ failed, result | failure, steps }`, the summary steps recorded either way.
const REMOTE_ROOT = '\0remote';
export async function runInRemoteExecutionContext(captured, action, { signal, onReport, onProgress, progressMs = 250 } = {}) {
  if (!captured) {
    try { return { failed: false, result: await action(), steps: [] }; }
    catch (failure) { return { failed: true, failure, steps: [] }; }
  }
  const meter = captured.metered ? { progress: Date.now(), waiters: 0 } : undefined;
  const summary = captured.summary ? createSummary(captured.summary, REMOTE_ROOT) : undefined;
  let last = null;
  const forward = () => {
    if (!meter) return;
    const state = followedProgress(meter), next = `${state.progress}:${state.waiting}`;
    if (next !== last) { last = next; try { onProgress?.({ waiting: state.waiting }); } catch { /* Observer only. */ } }
  };
  const timer = meter ? setInterval(forward, progressMs) : null;
  timer?.unref?.();
  const steps = () => (summary ? [...summary.steps] : []);
  try {
    const result = await context.run({ signal: captured.cancellable ? signal : undefined, deadline: captured.deadline ?? undefined,
      report: captured.reporting ? (record) => { try { onReport?.(record); } catch { /* Observer only. */ } } : undefined,
      meter, summary, ...(captured.observeOnly ? { observeOnly: true } : {}) }, action);
    return { failed: false, result, steps: steps() };
  } catch (failure) { return { failed: true, failure, steps: steps() }; }
  finally { clearInterval(timer); forward(); }
}
