import { awaitVerificationPublications } from './native-verification-order.js';
import { readOnlyShellLease } from './native-readonly-shell.js';
import { executionSignal, executionProgress, withExecutionMeter, checkExecutionAdmission, executionPhase, executionStep, timedExecutionStep, withExecutionAdmission, withExecutionObservation, withExecutionPreparation, withExecutionSummary, withExecutionTiming } from '@devryan/harness-runtime/lib/execution-admission.js';
import { classifySessionChangeTool } from '@devryan/harness-runtime/lib/session-changes-tools.js';
import { reviewedToolEffect } from '@devryan/harness-runtime/lib/session-tool-effects.js';
import { cleanupExecutionLease } from '@devryan/harness-runtime/lib/execution-cleanup.js';
import { createHash, randomUUID } from 'node:crypto';
import fs from 'node:fs/promises';
import {constants as fsConstants, createReadStream} from 'node:fs';
import path from 'node:path';
import { StringDecoder } from 'node:string_decoder';
import { createSessionMutationHost } from '@devryan/harness-runtime';
import { prepareSessionExecution, readSessionExecutionReceipt, verifySessionExecutionLauncher, startSessionExecution, startReadOnlySessionExecution, runReadOnlySessionExecution, sweepExecutionSocketDirectories, executionViewMarker } from '@devryan/harness-runtime/lib/session-execution.js';
import { browserOpenTargets, createServedIdentity, loopbackPorts, previewStaleMessage, publicServedIdentity, servedFreshness } from './native-served-identity.js';
import { createScopedRevertCoordinator } from './session-revert-coordinator.js';
import { awaitCancelledExecutions, createSessionExecutionOwner } from '@devryan/harness-runtime/lib/session-execution-owner.js';
import { CURSOR_PROVIDER_ID } from '@devryan/cursor-sdk-runtime';
import { createExecutionHostOwner, executionHostOwnerLost, executionOwnerFactory } from '@devryan/harness-runtime/lib/execution-host-owner.js';
import { createExecutionPreparations, recoverExecutionLeases } from './execution-preparations.js';
import { createExecutionIdleWatchdog } from '@devryan/harness-runtime/lib/execution-idle-watchdog.js';
import { isOpenCodeNotFoundError } from './opencode-client/index.js';
import { createCapabilityAbsentError, resolveOpenCodeGeneration } from './opencode-generation.js';
import { toV1ToolName } from './v2/projection/tools.js';
import { isReviewedControllerGitArgs } from './execution-helper-policy.js';
import { resolveControllerGitCommand } from './execution-helper-command.js';
import { executeNativeContextAssets } from './runtime-host/native-context-assets.js';
import { executeNativeInterviewDocument } from './runtime-host/native-interview-document.js';
import { canonicalTarget } from './runtime-host/native-read-paths.js';
import { planWriteDenied } from './runtime-host/native-plan-denial-owner.js';
import { createCursorExecutionReceipts } from './cursor-execution-receipts.js';
import { createNativeSearchOutput } from './native-search-output.js';
import {projectNativeMutationResult} from './native-mutation-result.js';

const failure = (code, status = 409) => Object.assign(new Error(code), { code, status, statusCode: status });
// A delegated task's background shell would outlive the call that started it:
// its runs end with the task attempt and never wake it (D2).
const BACKGROUND_UNAVAILABLE = 'native_shell_background_unavailable: a delegated task cannot leave a process running after its call. '
  + 'Run the server and its checks in one foreground call (timeout up to 3600000 ms): start the server inside the command, stop it on exit, '
  + 'wait until it answers, then check, writing evidence to $DEVRYAN_ARTIFACT_DIR. Example: '
  + '`npm run dev -- --port 4173 & server=$!; trap \'kill $server\' EXIT; for i in $(seq 60); do curl -fs localhost:4173 >/dev/null && break; sleep 1; done; '
  + 'PLAYWRIGHT_BASE_URL=http://localhost:4173 npx playwright test --output "$DEVRYAN_ARTIFACT_DIR/test-results"`';
// Built-in tools the companion may run with a direct receipt: audited
// read-only. The companion selects them by object
// identity; the name check here is defense in depth.
const DIRECT_RECEIPT_TOOLS = new Set(['read', 'glob', 'grep', 'skill']);
const NATIVE_AST_TOOLS = new Set(['ast_grep_search', 'ast_grep_replace']);
// Admission times of direct calls, keyed by admission token, so a finish can
// journal how long the tool ran in the companion. Bounded; a call that never
// finishes (cancelled, crashed) is evicted by later admissions.
const DIRECT_ADMISSIONS_MAX = 1024;
const identity = (value) => typeof value === 'string' && /^[a-zA-Z0-9_-]{1,512}$/.test(value);
const guardedNativeReadArgs = (tool, args, { projectDirectory, readDirectory }) => {
  if (!Array.isArray(args) || !args.every(arg => typeof arg === 'string')) throw failure('native_execution_input_invalid', 400);
  const separator = args.indexOf('--');
  const flags = separator < 0 ? args.slice(0, -1) : args.slice(0, separator);
  // Native glob can request following directory symlinks. Its traversal has
  // no per-entry canonical authorization, so retain the closed default.
  if (flags.includes('--follow') || flags.includes('-L')) throw failure('native_read_follow_denied', 403);
  const reviewedFlags = tool === 'glob' ? new Set(['--no-config', '--files', '--hidden'])
    : new Set(['--no-config', '--json', '--hidden', '--no-messages', '--fixed-strings', '--ignore-case']);
  if (flags.some(flag => !reviewedFlags.has(flag) && !flag.startsWith('--glob='))) throw failure('native_read_arguments_denied', 403);
  if (!flags.includes('--no-config') || (tool === 'glob' && (separator >= 0 || args.at(-1) !== '.' || !flags.includes('--files')))
    || (tool === 'grep' && (separator < 0 || args.length !== separator + 3 || !flags.includes('--json')))) {
    throw failure('native_read_arguments_denied', 403);
  }
  // Ripgrep globs use last-match precedence. Put mandatory exclusions after
  // native/user include globs, but before positional operands or `--`.
  const index = separator < 0 ? args.length - 1 : separator;
  // Closed B policy: rg must not read implicit ignore inputs (including their
  // symlink targets). --no-ignore implies all dot/exclude/global/parent/VCS
  // ignore-file closures; explicit --ignore-file flags are rejected above.
  // Expansion is a real, authorized directory scope, never an include glob.
  // A scoped dependency/cache inspection keeps other expensive trees closed.
  const scopedComponents = new Set(path.relative(projectDirectory, readDirectory).split(path.sep).map(component => component.toLowerCase()));
  const defaults = ['node_modules', '.cache', 'dist', '.worktrees', 'generated-worktree', 'generated-worktrees', 'worktrees', '.artifacts'];
  const exclusions = ['.git', ...defaults.filter(component => !scopedComponents.has(component))]
    .flatMap(component => [`--iglob=!**/${component}`, `--iglob=!**/${component}/**`]);
  return [...args.slice(0, index), '--no-ignore', ...exclusions, ...args.slice(index)];
};
// Ignored folders a command replaced (an input root deleted and recreated, as
// Playwright does with test-results/): what it wrote inside them is never
// published, so the model must be told rather than look for it later.
const ignoredInputsNotice = (ignored) => `Not published: this command replaced these ignored folders, so what it wrote inside them was dropped: ${ignored.slice(0, 20).join(', ')}${ignored.length > 20 ? ` (${ignored.length - 20} more)` : ''}. Write output to a new path instead of deleting and recreating these folders.`;
// The files a call left in its own artifact folder ($DEVRYAN_ARTIFACT_DIR,
// session-execution.js): path, size and SHA-256, so evidence read back later can
// be checked byte for byte. Links are not followed; at most 200 files, eight
// levels and 256 MiB are hashed (`truncated` past that).
const ARTIFACT_MANIFEST_FILES = 200, ARTIFACT_MANIFEST_DEPTH = 8, ARTIFACT_MANIFEST_BYTES = 256 * 1024 * 1024;
const artifactManifest = async (directory) => {
  const files = [];
  let bytes = 0, truncated = false;
  const walk = async (relative, depth) => {
    if (depth > ARTIFACT_MANIFEST_DEPTH) { truncated = true; return; }
    const entries = await fs.readdir(path.join(directory, relative), { withFileTypes: true }).catch(() => []);
    for (const entry of entries.sort((left, right) => left.name.localeCompare(right.name))) {
      const name = relative ? path.join(relative, entry.name) : entry.name;
      if (entry.isDirectory()) { await walk(name, depth + 1); continue; }
      if (!entry.isFile()) continue;
      if (files.length >= ARTIFACT_MANIFEST_FILES) { truncated = true; return; }
      const stat = await fs.lstat(path.join(directory, name)).catch(() => null);
      if (!stat?.isFile()) continue;
      if (bytes + stat.size > ARTIFACT_MANIFEST_BYTES) { truncated = true; files.push({ path: name, size: stat.size }); continue; }
      bytes += stat.size;
      const hash = createHash('sha256');
      try { for await (const chunk of createReadStream(path.join(directory, name))) hash.update(chunk); } catch { continue; }
      files.push({ path: name, size: stat.size, sha256: hash.digest('hex') });
    }
  };
  await walk('', 0);
  return { directory, files, ...(truncated ? { truncated: true } : {}) };
};
const artifactsOf = async (job) => (job.artifactDirectory ? { artifacts: await artifactManifest(job.artifactDirectory) } : {});
const nativeSettledPublication = (publication) => ({ outcome: publication?.outcome === 'partial' ? 'partial' : 'complete',
  conflicts: (publication?.conflicts ?? []).map(item => item.path),
  ...(publication?.ignoredInputs?.length ? { ignoredInputs: publication.ignoredInputs } : {}) });
const nativePublicationResult = (result, publication, lease, tool, served) => {
  result=projectNativeMutationResult(result,publication,lease,tool);
  // Which process served each loopback address the browser opened.
  if (result && tool === 'devryan_browser' && served?.length) result = { ...result, metadata: { ...result.metadata, servedIdentity: publicServedIdentity(served) } };
  if(result&&tool==='gpt_imagegen'){
    const canonical=value=>typeof value==='string'?value.split(lease.viewDirectory).join(lease.projectDirectory):value;
    result={...result,output:canonical(result.output),metadata:{...result.metadata,out:canonical(result.metadata?.out)}};
  }
  if (result && tool === 'devryan_browser') {
    const paths = (publication?.files ?? []).filter(file => file.status !== 'deleted'
      && typeof file.path === 'string' && !path.isAbsolute(file.path) && !file.path.split(/[\\/]/).includes('..'))
      .map(file => path.join(lease.projectDirectory, file.path));
    if (paths.length) {
      const artifacts = paths.slice(0, 100);
      const notice = `Published browser files: ${artifacts.join(', ')}${paths.length > artifacts.length ? ` (${paths.length - artifacts.length} more)` : ''}.`;
      result = { ...result, content: Array.isArray(result.content) ? [...result.content, { type: 'text', text: notice }]
        : `${result.content ?? ''}\n\n${notice}`, metadata: { ...result.metadata, browserArtifacts: artifacts } };
    }
  }
  if (result && publication?.ignoredInputs?.length) {
    const notice = ignoredInputsNotice(publication.ignoredInputs);
    result = { ...result, content: Array.isArray(result.content) ? [...result.content, { type: 'text', text: notice }]
      : `${result.content ?? ''}\n\n${notice}`, metadata: { ...result.metadata, ignoredInputs: publication.ignoredInputs } };
  }
  if (!result || publication?.outcome !== 'partial') return result;
  const notice = `Some changes were not published because these files changed during execution: ${(publication.conflicts ?? []).map(item => item.path).join(', ')}. Proposed contents were retained for recovery.`;
  return { ...result, content: Array.isArray(result.content) ? [...result.content, { type: 'text', text: notice }]
    : `${result.content ?? ''}\n\n${notice}`, metadata: { ...result.metadata,
      publication: { outcome: 'partial', conflicts: publication.conflicts ?? [] } } };
};

/** Private bridge for the pinned companion. Its bearer credential belongs to
 * the model/control process and must never enter a confined tool's environment.
 * Every writer, including a failed command, needs a native termination receipt
 * before publication. Legacy observations never become ownership evidence.
 *
 * Generation 2 reads use canonical native-sequence ownership projected by the
 * generation client. Native execution shares this host's ledger and launcher;
 * confinement is advertised only after its explicitly injected host is ready.
 * Cursor execution requires its constructor-owned native authority.
 */
export function createSessionExecutionHost(options) {
  // The ledger runs in its own process, devryan-ledger (createSessionMutationHost
  // under Node on macOS and Linux; inline with DEVRYAN_LEDGER_WORKER=0, under
  // Bun or on Windows), off the event loop that serves UI IPC and SSE.
  const runtime = createSessionMutationHost({ directory: path.join(options.dataDirectory, 'harness', 'session-mutations'),
    windowsOwner: options.windowsOwner, windowsLauncher: options.windowsLauncher,
    onMaterialize: options.onMaterialize,
    // Ledger maintenance and input-classification failures reach the journal.
    onDiagnostic: (record) => { try { options.onDiagnostic?.({ event: 'session_execution', ...record }); } catch { /* Observer only. */ } },
    // Every ledger lock's wait and hold time (turn timing; observer only).
    onLockTiming: (timing) => { try { options.onLockTiming?.(timing); } catch { /* Observer only. */ } },
    // Stalls of the ledger worker's own event loop (observer only).
    onWorkerStall: (stall) => { try { options.onWorkerStall?.(stall); } catch { /* Observer only. */ } } });
  const generation = () => resolveOpenCodeGeneration(options.openCodeClient);
  const requestSignal = () => AbortSignal.any([AbortSignal.timeout(30_000), ...(executionSignal() ? [executionSignal()] : [])]);
  // Gen 2 reads keep the gen-1 failure codes.
  const clientRead = async (read) => {
    try {
      return await read({ signal: requestSignal() });
    } catch (cause) {
      throw Object.assign(failure(isOpenCodeNotFoundError(cause) ? 'mutation_history_unavailable' : 'mutation_runtime_unavailable'), { cause });
    }
  };
  const readSession = (sessionID, directory) => {
    generation();
    return clientRead((read) => options.openCodeClient.sessions.get(sessionID, { ...read, directory }));
  };
  const readMessage = (sessionID, messageID, directory) => {
    generation();
    return clientRead((read) => options.openCodeClient.sessions.message(sessionID, messageID, { ...read, directory }));
  };
  const session = async (input) => {
    if (!identity(input.sessionID) || !path.isAbsolute(input.directory ?? '')) throw failure('invalid_capture_identity', 400);
    const info = await readSession(input.sessionID, input.directory);
    if (info?.id !== input.sessionID || typeof info.directory !== 'string'
      || await fs.realpath(info.directory) !== await fs.realpath(input.directory)) throw failure('session_directory_mismatch');
    return info;
  };
  const launcher = () => options.getLauncher();
  // Ends a confined command whose whole process tree has been idle for ten
  // minutes (execution-idle-watchdog.js). It never touches a launch.
  const idleWatchdog = options.idleWatchdog ?? createExecutionIdleWatchdog({ onDiagnostic: options.onDiagnostic });
  const launchWatched = async (lease, input) => {
    rememberServedView(lease, input);
    const launch = await prepareSessionExecution({ launcher: launcher(), lease });
    idleWatchdog.watch({ token: lease.token, profile: launch.profile,
      identity: { sessionID: input.sessionID, messageID: input.messageID, callID: input.callID } });
    return launch;
  };
  const directAdmissions = new Map();
  const directIdentity = (input) => JSON.stringify([input.directory, input.sessionID, input.messageID, input.callID, input.tool]);
  // Claim times of control and process calls, keyed by lease token, so a
  // finish can journal how long the tool ran between its claim and its finish.
  // Bounded like directAdmissions.
  const claims = new Map();
  const claimed = (lease) => {
    claims.set(lease.token, Date.now());
    while (claims.size > DIRECT_ADMISSIONS_MAX) claims.delete(claims.keys().next().value);
  };
  const ownerDirectory = path.join(options.dataDirectory, 'harness', 'execution-owners');
  let preparationHost;
  // Preparations of a lost keeper already observe its aborted signal; they
  // finish draining in the background and remain part of shutdown drain.
  const retiredPreparations = new Set();
  const createPreparations = executionOwnerFactory(async () => {
    const owner = await createExecutionHostOwner({ directory: ownerDirectory, launcher: launcher() });
    return { owner, jobs: createExecutionPreparations({ runtime, owner, onDiagnostic: options.onDiagnostic }) };
  }, {
    retire: async ({ owner, jobs }) => {
      const draining = jobs.drain().finally(() => retiredPreparations.delete(draining));
      retiredPreparations.add(draining);
      try { options.onDiagnostic?.({ event: 'session_execution', phase: 'owner_replacement', state: 'started' }); } catch { /* Observer only. */ }
      await owner.close();
    },
  });
  const preparations = () => preparationHost = createPreparations();
  const cleanup = (lease) => cleanupExecutionLease(runtime, lease, options.onDiagnostic);
  // A cancelled confined call published nothing: its private view was
  // discarded. Record that, or the conversation's change record stays
  // incomplete ("a tool did not provide a complete record of its file edits")
  // after every Stop and every task deadline. Best effort: the cancellation
  // itself is already durable. Kill switch: DEVRYAN_CANCELLED_RECEIPTS=0.
  const recordCancelled = async (lease, tool) => {
    if (process.env.DEVRYAN_CANCELLED_RECEIPTS === '0' || !lease?.scope?.sessionID || !lease.scope.messageID || !lease.scope.callID
      // A tool that is read-only for session changes has no change record.
      || classifySessionChangeTool(tool ?? lease.scope.tool) === 'read-only') return;
    try {
      await options.recordReceipt?.({ ...lease.scope, directory: lease.directory, source: 'confined-execution', complete: true, files: [], tool });
    } catch (cause) {
      try { options.onDiagnostic?.({ event: 'session_execution', sessionID: lease.scope.sessionID, callID: lease.scope.callID,
        phase: 'cancelled_receipt', state: 'failed', code: cause?.code || 'change_receipt_failed' }); } catch { /* Observer only. */ }
    }
  };
  // Removing a published call's private view (12,000 files take about 0.8 s)
  // no longer withholds the tool result: publication is already durable, the
  // view is not read again, and cleanup is retryable work that recovery
  // finishes after a crash. Shutdown waits for the removals in flight.
  // Kill switch, read per call: DEVRYAN_DEFERRED_LEASE_CLEANUP=0.
  const cleanups = new Set();
  // Journal identity of a lease's own records: tier plus bounded scope IDs.
  const leaseIdentity = (lease) => ({ executionTier: lease?.executionKind === 'control' ? 'control' : 'process',
    ...Object.fromEntries(['sessionID', 'userMessageID', 'messageID', 'callID'].flatMap(key =>
      typeof lease?.scope?.[key] === 'string' && lease.scope[key].length <= 512 ? [[key, lease.scope[key]]] : [])) });
  // `owner` is the durable lease when `lease` carries only its directory and token.
  const cleanupAfterPublication = (lease, owner = lease) => {
    if (process.env.DEVRYAN_DEFERRED_LEASE_CLEANUP === '0') return timedExecutionStep('lease_cleanup', () => cleanup(lease));
    const started = Date.now();
    const work = cleanup(lease).then(() => {
      try { options.onDiagnostic?.({ event: 'session_execution', ...leaseIdentity(owner), phase: 'lease_cleanup', state: 'completed', elapsedMs: Date.now() - started, deferred: true }); }
      catch { /* Observer only. */ }
    }).finally(() => cleanups.delete(work));
    cleanups.add(work);
    return undefined;
  };
  const cursorOwners = new Map();
  // These handles own supervised process lifetimes, not another ledger. The
  // existing mutation runtime owns admission, leases, receipts and publication.
  const nativeHandles = new Map();
  // The lease behind each execution marker this host handed out, so a
  // loopback listener can be traced to the view it serves
  // (native-served-identity.js). Bounded; a marker outliving its lease's
  // process is reported as orphaned.
  const servedViews = new Map();
  const rememberServedView = (lease, input) => {
    servedViews.set(executionViewMarker(lease.token), { token: lease.token, directory: input.directory, sessionID: input.sessionID, callID: input.callID });
    while (servedViews.size > 4096) servedViews.delete(servedViews.keys().next().value);
  };
  const servedIdentity = createServedIdentity({ ...options.servedIdentity, views: servedViews,
    freshness: (view) => runtime.viewFreshness({ directory: view.directory, token: view.token }) });
  // The loopback servers a shell command or browser open names. Kill switch:
  // DEVRYAN_SERVED_FRESHNESS=0.
  const servedTargets = async (input, browser) => {
    if (process.env.DEVRYAN_SERVED_FRESHNESS === '0') return [];
    const ports = loopbackPorts(browser ? browserOpenTargets(input.input) : input.kind === 'shell' ? input.authorization?.input?.input?.command : undefined);
    return ports.length ? Promise.all(ports.map((port) => servedIdentity(port))) : [];
  };
  // A server whose view fell behind while the check ran fails it too.
  const servedFreshnessNow = async (targets) => servedFreshness(await Promise.all((targets ?? []).map(async (target) => target.identity !== 'owned' ? target
    : { ...target, freshness: (await runtime.viewFreshness({ directory: target.view.directory, token: target.view.token }).catch(() => null))?.state ?? 'unknown' })));
  // The original image hook has small presentation maps. A location mutex
  // preserves their order across private workers; process/lease scheduling
  // remains entirely with the existing execution owner.
  const contextImageQueues = new Map(), contextAssetWorks = new Set();
  let contextAssetLifetime = new AbortController();
  let controllerSettlement, terminalDrain, terminal = false;
  const nativeAdmissions = new Set(), unsettledAdmissions = new Set();
  // Native control leases begun and not yet finished or settled, by token, with
  // the acquisition lifetime that admitted them and their finish work.
  const openControls = new Map();
  const acquireController = action => {
    const lifetime = contextAssetLifetime, signal = lifetime.signal;
    signal.throwIfAborted();
    const work = Promise.resolve().then(() => { signal.throwIfAborted(); return action(signal); }).catch(cause => {
      if (cause?.nativeProcessUnsettled || ['mutation_termination_unconfirmed', 'execution_owner_termination_unconfirmed'].includes(cause?.code)) {
        unsettledAdmissions.add(cause); lifetime.abort(failure('execution_cancelled'));
      }
      throw cause;
    });
    nativeAdmissions.add(work);
    void work.finally(() => nativeAdmissions.delete(work)).catch(() => {});
    return work;
  };
  const nativeOptions = options.nativeExecution;
  const trustedEffect = input => {
    const auth = input?.authorization?.input, origin = auth?.provenance;
    if (!origin || auth.toolID !== input.tool || auth.callID !== input.callID) return undefined;
    const reviewedOrigin = nativeOptions?.reviewedToolOrigins?.find(row => row.kind === origin.kind && row.id === origin.id);
    const descriptor = { tool: input.tool, origin, reviewedOrigin };
    return reviewedToolEffect(descriptor) ? descriptor : undefined;
  };
  const nativeRecheck = async (input) => {
    if (!nativeOptions || typeof nativeOptions.recheckPermit !== 'function') throw failure('native_execution_authority_unavailable', 503);
    await nativeOptions.recheckPermit(input);
  };
  // A replacement owns a new acquisition lifetime only after the old keeper,
  // workers, publication and callbacks have settled. Final drain never reopens it.
  const settleOwnedExecutions = async () => {
    // Admission may be awaiting canonical reads before a handle exists. Abort
    // its captured lifetime and join it before taking the process snapshot.
    await Promise.allSettled([...nativeAdmissions]);
    // The controller that would finish these control leases is gone, and its
    // RPC handlers unwind on their own schedule. The replacement verifies the
    // bundle at once, so settle every lease it began before returning.
    await Promise.allSettled([...openControls.values()].filter(entry => entry.lifetime.aborted).map(settleOpenControl));
    const warming = ledgerWarm;
    warming?.controller.abort(Object.assign(new Error('ledger_warm_stopped'), { code: 'ledger_warm_stopped' }));
    const results = await Promise.allSettled([
      ...[...nativeHandles.values()].map(job => { job.controller.abort(failure('execution_cancelled')); return job.settled; }),
      ...[...contextAssetWorks].map(work => work.catch(cause => { if (cause?.nativeProcessUnsettled) throw cause; })),
      warming?.work,
      ...[...cursorOwners.values()].map(owner => owner.drain()),
    ]);
    const queued = await runtime.drain();
    // A paused context acquisition can still be awaiting canonical capture.
    // Join it before selecting/closing the keeper so it cannot create an
    // unobserved preparation owner after the settlement snapshot.
    const preparationsSettled = await Promise.allSettled([
      ...cleanups,
      preparationHost?.then(async host => {
        try { return await host.jobs.drain(); } finally { await host.owner.close(); }
      }, cause => { if (cause?.code === 'execution_owner_termination_unconfirmed') throw cause; }),
      ...retiredPreparations,
    ]);
    const failures = [...unsettledAdmissions];
    const collect = rows => {
      for (const result of rows ?? []) {
        if (result?.status === 'rejected') failures.push(result.reason);
        else if (result?.status === 'fulfilled' && Array.isArray(result.value)) collect(result.value);
      }
    };
    collect(results); collect(queued); collect(preparationsSettled);
    const unique = [...new Set(failures)];
    if (unique.length === 1) throw unique[0];
    if (unique.length) throw new AggregateError(unique, 'Execution settlement failed');
  };
  const settleController = () => {
    if (terminal) return terminalDrain;
    if (controllerSettlement) return controllerSettlement;
    const previous = contextAssetLifetime;
    previous.abort(failure('execution_cancelled'));
    controllerSettlement = settleOwnedExecutions().then(() => {
      if (!terminal) contextAssetLifetime = new AbortController();
      controllerSettlement = undefined;
    });
    // Failed settlement retains the aborted lifetime and its failure fence.
    void controllerSettlement.catch(() => {});
    return controllerSettlement;
  };
  const drain = () => {
    terminal = true; idleWatchdog.stop(); contextAssetLifetime.abort(failure('execution_cancelled'));
    return terminalDrain ??= (async () => {
      const failures = [];
      try { await controllerSettlement; } catch (cause) { failures.push(cause); }
      try { await settleOwnedExecutions(); } catch (cause) { failures.push(cause); }
      const unique = [...new Set(failures)];
      if (unique.length === 1) throw unique[0];
      if (unique.length) throw new AggregateError(unique, 'Final execution settlement failed');
    })();
  };
  const nativeEvent = (job, event, terminal = false) => {
    const bytes = Buffer.byteLength(JSON.stringify(event));
    if (!terminal && (job.bytes + bytes > (nativeOptions.maxEventBytes ?? 1024 * 1024) || job.events.length >= 512)) {
      job.failure ??= failure('native_execution_event_overflow', 503);
      job.controller.abort(job.failure);
      return;
    }
    job.events.push({ cursor: ++job.cursor, ...event }); job.bytes += bytes;
    for (const wake of job.waiters) wake(); job.waiters.clear();
  };
  let nativeGitCommand;
  const executeNativeExecution = async (input, { signal } = {}) => {
    options.assertExecutionReady?.();
    if (input.action === 'context-assets') {
      const scope = { ...input }; delete scope.action;
      return nativeContextAssets(scope, { signal });
    }
    if (input.action === 'helper') {
      if (nativeHandles.size >= 128) throw failure('native_execution_capacity_exceeded', 503);
      if (!nativeOptions || !['git', 'git.exe'].includes(path.basename(input.command ?? '')) || !Array.isArray(input.args)) throw failure('native_helper_denied', 403);
      if (!isReviewedControllerGitArgs(input.args)) throw failure('native_helper_denied', 403);
      if (input.timeoutMs !== undefined && (!Number.isSafeInteger(input.timeoutMs) || input.timeoutMs < 1 || input.timeoutMs > 10_000)) throw failure('native_helper_timeout_invalid', 400);
      if (!path.isAbsolute(input.cwd ?? '') || !Array.isArray(nativeOptions.helperRoots)) throw failure('native_helper_directory_denied', 403);
      const cwd = await fs.realpath(input.cwd);
      const roots = (await Promise.all(nativeOptions.helperRoots.map((root) => fs.realpath(root).catch((error) => {
        if (error.code !== 'ENOENT') throw error;
        return null;
      })))).filter((root) => root !== null);
      const owning = roots.filter((root) => cwd === root || cwd.startsWith(`${root}${path.sep}`));
      if (!owning.length) throw failure('native_helper_directory_denied', 403);
      // Discovery never walks above the outermost registered root that owns cwd: a registered
      // folder nested in an unregistered repository is not a work tree (that repository's root
      // is outside every helper root and would be refused), while a registered repository
      // root keeps discovery for itself and its nested registered folders.
      const ceiling = path.dirname(owning.reduce((outer, root) => (root.length < outer.length ? root : outer)));
      const command = await (nativeGitCommand ??= resolveControllerGitCommand(nativeOptions.gitCommand ?? '/usr/bin/git')
        .catch(cause => { nativeGitCommand = undefined; throw cause; }));
      if (!path.isAbsolute(command) || !await verifySessionExecutionLauncher({ launcher: launcher() })) throw failure('mutation_runtime_unsupported');
      signal?.throwIfAborted();
      const controller = new AbortController(), handle = randomUUID();
      const job = { input, controller, done: false, cursor: 0, acknowledged: 0 };
      nativeHandles.set(handle, job);
      job.settled = runReadOnlySessionExecution({ launcher: launcher(), windowsOwner: options.windowsOwner, storage: path.join(options.dataDirectory, 'harness', 'native-helpers'),
        logicalDirectory: cwd, command, args: ['-c', 'core.fsmonitor=false', '-c', 'core.hooksPath=/dev/null', '-c', 'credential.helper=', ...input.args],
        env: { PATH: '/usr/bin:/bin', LANG: 'C', LC_ALL: 'C', GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_SYSTEM: '/dev/null',
          GIT_CONFIG_NOSYSTEM: '1', GIT_TERMINAL_PROMPT: '0', GIT_NO_LAZY_FETCH: '1', GIT_NO_REPLACE_OBJECTS: '1', GIT_CEILING_DIRECTORIES: ceiling },
        signal: AbortSignal.any([controller.signal, AbortSignal.timeout(input.timeoutMs ?? 10_000), ...(signal ? [signal] : [])]),
        socketDirectory: nativeOptions.socketDirectory, workerBrowsers: false, deniedReadDirectories: nativeOptions.deniedReadDirectories,
        maxOutputBytes: input.maxOutputBytes ?? 1024 * 1024, maxErrorBytes: input.maxErrorBytes ?? 64 * 1024,
        onTermination: (receipt) => { try { nativeOptions.onTermination?.({ helper: true, command: input.args[0], receipt }); } catch { /* Observer only. */ } },
      }).finally(() => { job.done = true; nativeHandles.delete(handle); });
      const result = await job.settled;
      return { exitCode: result.receipt.exitCode, receipt: result.receipt,
        stdout: result.stdout.toString('base64'), stderr: result.stderr.toString('base64') };
    }
    if (input.action === 'cancel-sessions') {
      if (!Array.isArray(input.sessions) || input.sessions.some((id) => !identity(id))) throw failure('invalid_capture_identity', 400);
      // Finished jobs stay mapped until their events are acknowledged; they
      // already ended, so a retried revert must not await them again.
      const selected = [...nativeHandles.values()].filter((job) => !job.done && input.sessions.includes(job.input.sessionID));
      for (const job of selected) job.controller.abort(failure('execution_cancelled'));
      if (!await awaitCancelledExecutions(selected.map((job) => job.settled))) throw failure('mutation_termination_unconfirmed');
      // This attests only supervised processes. The caller separately owns
      // native runner interruption and may not infer it from an empty map.
      return { processesTerminated: true, sessions: input.sessions };
    }
    if (input.action === 'bind-shell-job') {
      await nativeRecheck(input);
      const job = nativeHandles.get(input.handle);
      if (!job || job.input.kind !== 'shell' || !identity(input.jobID)
        || input.tool !== 'shell' || input.command !== job.input.args?.at(-1)
        || ['directory', 'sessionID', 'messageID', 'callID'].some(key => input[key] !== job.input[key])) throw failure('native_shell_job_identity_mismatch', 403);
      const binding = await runtime.bindNativeShellJob({ ...input, token: job.lease.token });
      job.bindingPending = false;
      // The command-deadline watchdog learns the real start and the timeout the
      // native shell enforces here, instead of inferring them from parts.
      try {
        void Promise.resolve(options.onShellJobBound?.({ directory: input.directory, sessionID: input.sessionID, messageID: input.messageID,
          callID: input.callID, partID: job.partID, tool: job.tool, startedAt: input.startedAt, requestedTimeoutMs: input.requestedTimeoutMs,
          effectiveTimeoutMs: input.effectiveTimeoutMs })).catch(() => {});
      } catch { /* Observer only. */ }
      return binding;
    }
    if (input.action === 'direct-admit' || input.action === 'direct-finish') {
      await nativeRecheck(input);
      if (generation() !== 2) throw failure('native_execution_generation_mismatch');
      signal?.throwIfAborted();
      const recheck = async () => { await nativeRecheck(input); signal?.throwIfAborted(); };
      // Journaled like the plugin path (one record with per-step time, only
      // when slow or failed), including ledger lock wait and hold. Observation
      // only: no deadline is added and failures keep their codes.
      return input.action === 'direct-finish' ? directFinish(input, recheck, withExecutionObservation, trustedEffect(input))
        : withExecutionObservation(input, () => dispatch(input, recheck),
          { phase: 'direct_admit', onDiagnostic: options.onDiagnostic, minMs: options.admissionSummaryMinMs ?? 250 });
    }
    if (input.action === 'control-begin' || input.action === 'control-finish') {
      const origin = input.authorization?.input?.provenance;
      const mcp = origin?.kind === 'native' && origin.id === 'devryan.remote-mcp'
        && input.authorization.input.nativeToolID === input.tool;
      const question = input.tool === 'question' && input.authorization?.input?.toolID === 'question'
        && !Object.hasOwn(input.authorization.input, 'nativeToolID') && origin?.kind === 'native'
        && origin.id === 'opencode.tool.question' && origin.capabilities?.length === 1 && origin.capabilities[0] === 'control';
      const slim = nativeOptions.reviewedAstOrigin;
      const webfetch = input.tool === 'webfetch' && input.authorization?.input?.toolID === 'webfetch'
        && !Object.hasOwn(input.authorization.input, 'nativeToolID') && slim?.kind === 'plugin' && slim.id === 'devryan.slim'
        && slim.capabilities.includes('network') && origin?.kind === slim.kind && origin.id === slim.id
        && origin.manifestDigest === slim.manifestDigest && JSON.stringify(origin.capabilities) === JSON.stringify(slim.capabilities);
      const reviewedDocument = nativeOptions.reviewedDocumentOrigin;
      const document = input.tool === 'devryan_document' && input.authorization?.input?.toolID === 'devryan_document'
        && !Object.hasOwn(input.authorization.input, 'nativeToolID') && reviewedDocument?.kind === 'plugin'
        && reviewedDocument.id === 'devryan.document-reader' && origin?.kind === reviewedDocument.kind
        && origin.id === reviewedDocument.id && origin.manifestDigest === reviewedDocument.manifestDigest
        && JSON.stringify(origin.capabilities) === JSON.stringify(reviewedDocument.capabilities);
      if (!mcp && !question && !webfetch && !document) throw failure('native_control_origin_denied', 403);
      const control = { action: input.action === 'control-begin' ? 'begin' : 'finish', invocation: input, token: input.token };
      try { return await nativeControl(control, signal); }
      catch (cause) {
        if (control.action === 'finish') await settleFailedNativeControl(control).catch(() => {});
        throw cause;
      }
    }
    if (input.action !== 'start') {
      const job = nativeHandles.get(input.handle);
      if (!job) throw failure('native_execution_handle_unknown', 404);
      if (input.action === 'cancel') {
        job.controller.abort(failure('execution_cancelled'));
        await job.settled; // Missing receipts reject, never become acknowledgements.
        return { terminated: true };
      }
      if (input.action === 'input') {
        if (!job.child || !job.permissions.delete(input.reply?.id) || typeof input.reply?.ok !== 'boolean') throw failure('native_execution_input_invalid', 400);
        const line = JSON.stringify(input.reply);
        if (Buffer.byteLength(line) > 64 * 1024) throw failure('native_execution_input_too_large', 413);
        await new Promise((resolve, reject) => job.child.stdin.write(`${line}\n`, (cause) => cause ? reject(cause) : resolve()));
        return { accepted: true };
      }
      if (input.action !== 'read' || !Number.isSafeInteger(input.cursor) || input.cursor < job.acknowledged || input.cursor > job.cursor) throw failure('native_execution_cursor_invalid', 400);
      // A cursor acknowledges only events previously delivered to this reader.
      if (input.cursor > job.delivered) throw failure('native_execution_cursor_invalid', 400);
      job.acknowledged = input.cursor;
      job.events = job.events.filter((event) => event.cursor > input.cursor);
      job.bytes = job.events.reduce((sum, event) => sum + Buffer.byteLength(JSON.stringify(event)), 0);
      signal?.throwIfAborted();
      if (!job.events.length && !job.done) {
        await new Promise((resolve, reject) => {
          const wake = () => { clearTimeout(timer); signal?.removeEventListener('abort', abort); job.waiters.delete(wake); resolve(); };
          const abort = () => { wake(); reject(signal.reason); };
          const timer = setTimeout(wake, 15_000);
          job.waiters.add(wake); signal?.addEventListener('abort', abort, { once: true });
          if (signal?.aborted) abort();
        });
      }
      const events = job.events.slice(0, 64);
      job.delivered = Math.max(job.delivered, events.at(-1)?.cursor ?? input.cursor);
      return { events, cursor: job.delivered, done: job.done };
    }
    await nativeRecheck(input);
    if (!['writer', 'shell', 'read', 'host-operation'].includes(input.kind) || !identity(input.agent)) throw failure('native_execution_input_invalid', 400);
    const hostOperation = input.kind === 'host-operation';
    const shellLike = input.kind === 'shell' || hostOperation;
    if(hostOperation && (input.tool!=='devryan_operation'||['command','args','env','cwd','input','hostOperationGrant'].some(key=>Object.hasOwn(input,key))
      ||typeof input.operationID!=='string'||input.authorization?.input?.input?.operationID!==input.operationID))throw failure('host_operation_input_invalid',403);
    const ast = input.kind === 'writer' && NATIVE_AST_TOOLS.has(input.tool);
    const browser=input.kind==='writer'&&input.tool==='devryan_browser';
    const imagegen=input.kind==='writer'&&input.tool==='gpt_imagegen';
    if(imagegen){
      const origin=input.authorization?.input?.provenance,expected=nativeOptions.reviewedImagegenOrigin;
      if(!expected||expected.kind!=='plugin'||expected.id!=='opencode-gpt-imagegen'||origin?.kind!==expected.kind||origin.id!==expected.id
        ||origin.manifestDigest!==expected.manifestDigest||JSON.stringify(origin.capabilities)!==JSON.stringify(expected.capabilities))throw failure('native_imagegen_registration_required',403);
      if(typeof nativeOptions.imageGeneration!=='function')throw failure('native_imagegen_owner_unavailable',503);
    }
    let reviewedBrowser;
    if(browser){
      const origin=input.authorization?.input?.provenance,expected=nativeOptions.reviewedBrowserOrigin;
      if(!expected||expected.kind!=='plugin'||expected.id!=='devryan.browser'||origin?.kind!==expected.kind||origin.id!==expected.id
        ||origin.manifestDigest!==expected.manifestDigest||JSON.stringify(origin.capabilities)!==JSON.stringify(expected.capabilities))throw failure('native_browser_registration_required',403);
      if(typeof nativeOptions.getReviewedBrowser!=='function'||typeof nativeOptions.browserOperation!=='function')throw failure('native_browser_owner_unavailable',503);
      if(['reviewedBrowser','browserSocketDirectory','userMessageID'].some(key=>Object.hasOwn(input,key)))throw failure('native_browser_caller_asset_denied',403);
      reviewedBrowser=structuredClone(await nativeOptions.getReviewedBrowser());
      const validAsset=async(file,digest,executable)=>{
        if(!path.isAbsolute(file??'')||file.includes('\0')||!/^[a-f0-9]{64}$/.test(digest??'')||await fs.realpath(file)!==file)throw failure('native_browser_asset_invalid',403);
        const stat=await fs.lstat(file);if(!stat.isFile()||stat.size>256*1024*1024||(executable&&!(stat.mode&0o111))
          ||createHash('sha256').update(await fs.readFile(file)).digest('hex')!==digest)throw failure('native_browser_asset_invalid',403);
      };
      if(!reviewedBrowser||Object.keys(reviewedBrowser).some(key=>!['binaryPath','sha256','configPath','configSha256','ffmpeg'].includes(key)))throw failure('native_browser_asset_invalid',403);
      await validAsset(reviewedBrowser.binaryPath,reviewedBrowser.sha256,true);await validAsset(reviewedBrowser.configPath,reviewedBrowser.configSha256,false);
      if(reviewedBrowser.ffmpeg){if(Object.keys(reviewedBrowser.ffmpeg).some(key=>!['path','sha256'].includes(key)))throw failure('native_browser_asset_invalid',403);
        await validAsset(reviewedBrowser.ffmpeg.path,reviewedBrowser.ffmpeg.sha256,true);}
      await nativeRecheck(input);
    }
    if (ast) {
      const origin = input.authorization?.input?.provenance, expected = nativeOptions.reviewedAstOrigin;
      if (!expected || expected.kind !== 'plugin' || expected.id !== 'devryan.slim' || origin?.kind !== expected.kind
        || origin.id !== expected.id || origin.manifestDigest !== expected.manifestDigest
        || JSON.stringify(origin.capabilities) !== JSON.stringify(expected.capabilities)) throw failure('native_ast_registration_required', 403);
      if (!nativeOptions.reviewedAst) throw failure('native_ast_asset_unavailable', 503);
    }
    if (input.kind === 'writer' && !ast && !browser && !imagegen && !['write', 'edit', 'patch'].includes(input.tool)) throw failure('native_execution_input_invalid', 400);
    if (input.kind === 'read' && (!['glob', 'grep'].includes(input.tool) || !['rg', 'rg.exe'].includes(path.basename(input.command ?? '')))) throw failure('native_execution_input_invalid', 400);
    if (input.kind === 'writer' && (!path.isAbsolute(nativeOptions.workerCommand ?? '') || !Array.isArray(nativeOptions.workerArgs))) throw failure('native_writer_unavailable', 503);
    const readOnly = await nativeOptions.readOnlyInvocation?.(input) === true;
    if (readOnly && (input.kind === 'writer'||hostOperation)) throw planWriteDenied(input.tool);
    const current = await session(input);
    const record = await readMessage(input.sessionID, input.messageID, input.directory);
    const call = record?.parts?.find((part) => part.type === 'tool' && part.callID === input.callID);
    if (generation() !== 2 || record?.info?.role !== 'assistant' || record.info.sessionID !== input.sessionID
      || !call || call.tool !== toV1ToolName(input.tool) || record.turnOwnership?.source !== 'native-sequence'
      || record.turnOwnership.userMessageID !== record.info.parentID) throw failure('capture_identity_mismatch');
    if (!await verifySessionExecutionLauncher({ launcher: launcher() })) throw failure('mutation_runtime_unsupported');
    const specification = hostOperation ? {kind:'host-operation',operationID:input.operationID} : input.kind === 'writer' ? { kind: input.kind, tool: input.tool, input: input.input }
      : { kind: input.kind, command: input.command, args: input.args, env: input.env, cwd: input.cwd };
    const fingerprint = createHash('sha256').update(JSON.stringify(specification)).digest('hex');
    if (input.argsDigest !== fingerprint) throw failure('capture_identity_mismatch');
    const registeredOperation=hostOperation?await nativeOptions.resolveHostOperation?.(input.operationID,input.directory,input):undefined;
    if(hostOperation&&!registeredOperation)throw failure('host_operation_unregistered',403);
    if(registeredOperation)input={...input,command:registeredOperation.command,args:registeredOperation.args,cwd:registeredOperation.cwd,env:{}};
    // Never evict a running process or undelivered terminal event.
    for (const [id, job] of nativeHandles) if (job.done && !job.bindingPending && job.acknowledged === job.cursor) nativeHandles.delete(id);
    if (nativeHandles.size >= 128) throw failure('native_execution_capacity_exceeded', 503);
    if (input.kind === 'read') {
      const readDirectory = await fs.realpath(input.cwd ?? input.directory);
      const location = nativeOptions.locations?.find(location => location.directory === input.directory);
      if (nativeOptions.locations && !location) throw failure('native_read_root_denied', 403);
      // Roots may not exist yet (the webfetch scratch root is created lazily); resolve them like the controller's read guard.
      const readRoots = await Promise.all((location?.readRoots ?? nativeOptions.readRoots ?? [input.directory]).map(root => canonicalTarget(path.resolve(root))));
      const protectedRoots = await Promise.all((location?.protectedRoots ?? nativeOptions.protectedRoots ?? []).map(root => canonicalTarget(path.resolve(root))));
      const within = (root) => readDirectory === root || readDirectory.startsWith(`${root}${path.sep}`);
      const containsProtected = protectedRoots.some(root => root.startsWith(`${readDirectory}${path.sep}`));
      // As in the controller guard, a read root nested in a protected root (the webfetch folder in global/tmp) opens only its subtree.
      const carved = (protectedRoot) => readRoots.some(root => root.startsWith(`${protectedRoot}${path.sep}`) && within(root));
      if (readDirectory.split(path.sep).some(component => component.toLowerCase() === '.git') || !readRoots.some(within)
        || protectedRoots.some(root => within(root) && !carved(root)) || containsProtected) throw failure('native_read_root_denied', 403);
      const readArgs = guardedNativeReadArgs(input.tool, input.args, { projectDirectory: await fs.realpath(input.directory), readDirectory });
      const controller = new AbortController();
      const searchLimit = new AbortController();
      const job = { input, controller, events: [], cursor: 0, acknowledged: 0, delivered: 0, bytes: 0,
        waiters: new Set(), permissions: new Set(), done: false, child: null, failure: null };
      signal?.throwIfAborted();
      const handle = randomUUID(); nativeHandles.set(handle, job);
      job.settled = (async () => {
        await nativeRecheck(input); signal?.throwIfAborted();
        const env = { ...nativeOptions.workerEnvironment, ...input.env };
        for (const key of Object.keys(env)) if (/TOKEN|SECRET|PASSWORD|API_KEY|CREDENTIAL|AUTHORIZATION|^DEVRYAN_.*URL/i.test(key)) delete env[key];
        const bounded = createNativeSearchOutput({ tool: input.tool,
          emit: data => nativeEvent(job, { type: 'output', stream: 'stdout', data: data.toString('base64') }),
          stop: () => { job.searchTruncated = true; searchLimit.abort(failure('native_search_truncated')); } });
        const started = await startReadOnlySessionExecution({ launcher: launcher(), windowsOwner: options.windowsOwner, storage: path.join(options.dataDirectory, 'harness', 'native-readers'),
          logicalDirectory: readDirectory, command: input.command, args: readArgs, env,
          socketDirectory: nativeOptions.socketDirectory, workerBrowsers: false, deniedReadDirectories: nativeOptions.deniedReadDirectories, signal: AbortSignal.any([controller.signal, searchLimit.signal, ...(signal ? [signal] : [])]),
          onOutput: ({ stream, data }) => stream === 'stdout' ? bounded.write(data) : nativeEvent(job, { type: 'output', stream, data: data.toString('base64') }) });
        job.child = started.child; nativeEvent(job, { type: 'started', pid: started.pid });
        const receipt = await started.result;
        bounded.finish();
        await nativeRecheck(input);
        try { nativeOptions.onTermination?.({ sessionID: input.sessionID, messageID: input.messageID, callID: input.callID, receipt }); } catch { /* Observer only. */ }
        const limited = job.searchTruncated === true && searchLimit.signal.aborted && (receipt.cancelled || receipt.exitCode === 0 || receipt.exitCode === 1)
          && !controller.signal.aborted && !signal?.aborted && !job.failure;
        nativeEvent(job, { type: 'settled', ok: receipt.terminated === true && receipt.confined && (!receipt.cancelled || limited) && !controller.signal.aborted && !signal?.aborted && !job.failure,
          receipt, ...(limited ? { truncated: true, truncation: bounded.metadata() } : {}), ...(job.failure ? { error: { message: job.failure.message } } : {}) }, true);
      })().finally(() => { job.done = true; for (const wake of job.waiters) wake(); job.waiters.clear(); });
      void job.settled.catch((cause) => { nativeReadFailure(input, cause); nativeEvent(job, { type: 'uncertain', error: { code: cause.code ?? 'mutation_termination_unconfirmed' } }, true); });
      return { handle };
    }
    await awaitVerificationPublications({ input, parts: record.parts, signal,
      leaseForCall: scope => runtime.leaseForCall(scope),
      activeJob: scope => [...nativeHandles.values()].find(job => job.input.directory === scope.directory
        && job.input.sessionID === scope.sessionID && job.input.messageID === scope.messageID && job.input.callID === scope.callID),
    });
    // A managed task child may not start a background shell; before the
    // orchestration owner is ready its role is unknown: allowed and journaled.
    // Kill switch: DEVRYAN_REFUSE_DELEGATED_BACKGROUND=0.
    if (input.kind === 'shell' && input.authorization?.input?.input?.background === true && current.parentID
      && process.env.DEVRYAN_REFUSE_DELEGATED_BACKGROUND !== '0') {
      const attempt = await attemptStamp(input);
      if (attempt?.state === 'unknown') {
        try { options.onDiagnostic?.({ event: 'session_execution', phase: 'background_policy', state: 'unknown', code: 'background_policy_unknown',
          sessionID: input.sessionID, messageID: input.messageID, callID: input.callID }); } catch { /* Observer only. */ }
      } else if (attempt) throw Object.assign(new Error(BACKGROUND_UNAVAILABLE), { code: 'native_shell_background_unavailable', status: 403, statusCode: 403 });
    }
    // A server another call started serves that call's copy of the project;
    // verifying against it once later changes are published would pass old
    // code, so refuse before any lease or view exists.
    const served = await servedTargets(input, browser);
    const stale = served.find((target) => target.freshness === 'stale');
    if (stale) throw Object.assign(new Error(previewStaleMessage(stale)), { code: 'preview_stale', status: 409, statusCode: 409 });
    await nativeRecheck(input);
    const { owner, jobs } = await preparations(); owner.assert(); signal?.throwIfAborted();
    // A read-only (Plan-mode) shell on macOS skips the private view copy and
    // runs from the live project under the read-only, network-denied profile
    // (native-readonly-shell.js). Its lease, shell-job binding, termination
    // receipt and empty publication are kept. Linux keeps the private view.
    // Kill switch: DEVRYAN_READ_ONLY_SHELL_LIVE=0.
    const liveReadOnly = readOnly && input.kind === 'shell' && process.platform === 'darwin' && process.env.DEVRYAN_READ_ONLY_SHELL_LIVE !== '0';
    const lease = await runtime.reserve({ ...input, kind: 'process', userMessageID: record.info.parentID,
      parentID: current.parentID, executionFingerprint: fingerprint, ownerID: owner.id, preparation: liveReadOnly ? 'read-only' : undefined,
      attempt: await attemptStamp(input) });
    if (lease.ownerID !== owner.id || lease.executionKind || lease.state === 'published') throw failure('execution_already_started');
    rememberServedView(lease, input);
    const job = { input, lease, partID: call.id, tool: call.tool, controller: new AbortController(), events: [], cursor: 0, acknowledged: 0,
      delivered: 0, bytes: 0, waiters: new Set(), permissions: new Set(), done: false, child: null, failure: null, result: null,
      bindingPending: input.kind === 'shell', browserOperations:new Set(), browserIDs:new Set(), served };
    job.childReady=new Promise(resolve=>{job.resolveChild=resolve;});
    const handleID = randomUUID(); nativeHandles.set(handleID, job);
    job.settled = (async () => {
      const deadline = registeredOperation ? setTimeout(()=>{job.failure??=failure('host_operation_timeout');job.controller.abort(job.failure);},registeredOperation.timeoutMs) : undefined;
      const abort = () => job.controller.abort(signal.reason);
      signal?.addEventListener('abort', abort, { once: true });
      if (signal?.aborted) abort();
      let launched = false, published = false;
      let requiredCheckSettlement, requiredCheckOutput, requiredCheckObjective;
      const checkObjective = async () => {
        if (!shellLike || current.parentID || typeof nativeOptions.captureRequiredCheckObjective !== 'function') return undefined;
        try { return await nativeOptions.captureRequiredCheckObjective({ directory: input.directory, sessionID: input.sessionID, userMessageID: record.info.parentID }); }
        catch { return undefined; }
      };
      const settleRequiredCheck = () => requiredCheckSettlement ??= (async () => {
        if (!shellLike) return;
        const receipt = job.terminationReceipt, diagnostic = requiredCheckOutput;
        requiredCheckOutput = undefined;
        // Retain only matched check diagnostics, independently of transport ACKs.
        // Raw output is ephemeral and never enters the durable check receipt.
        try {
          const currentObjective = await checkObjective();
          const objectiveId = requiredCheckObjective && currentObjective
            && requiredCheckObjective.objectiveId === currentObjective.objectiveId
            && requiredCheckObjective.cancellationGeneration === currentObjective.cancellationGeneration ? currentObjective.objectiveId : undefined;
          const observation = await nativeOptions.observeRequiredCheck?.('after', input,
            receipt?.terminated && receipt.confined && !receipt.cancelled ? receipt.exitCode : null,
            { executionDirectory: job.lease.viewDirectory, objectiveId, output: diagnostic?.buffer.subarray(0, diagnostic.bytes).toString('utf8') ?? '',
              outputComplete: diagnostic?.complete === true, servedFreshness: job.servedAtExit ?? servedFreshness(job.served) });
          if (observation?.recorded === true && observation.hints?.length) job.requiredCheckHints = observation.hints;
        } finally { diagnostic?.buffer.fill(0); }
      })().catch(() => {});
      // Timing only: an admission wrapper would recheck its inherited deadline
      // after commit or replace the original error. Cleanup keeps its own owner.
      const publish = () => withExecutionTiming({ executionTier: 'process', ...input, userMessageID: record.info.parentID }, async () => {
        const publication = await timedExecutionStep('mutation_finish', () => runtime.finish({ directory: input.directory, token: lease.token }));
        published = true;
        try { nativeOptions.onOutcome?.({ ...job.lease.scope, token: lease.token, state: 'published' }); } catch { /* Observer only. */ }
        const receipt = await timedExecutionStep('execution_receipt', () => runtime.executionReceipt({ directory: input.directory, token: lease.token }));
        await timedExecutionStep('change_receipt', () => options.recordReceipt?.({ ...receipt, tool: toV1ToolName(input.tool) }));
        return publication;
      }, { phase: 'finish', onDiagnostic: options.onDiagnostic, minMs: options.admissionSummaryMinMs ?? 250 });
      try {
        job.controller.signal.throwIfAborted();
        jobs.start(lease, input);
        let prepared;
        do { prepared = await jobs.poll(lease); job.controller.signal.throwIfAborted(); }
        while (prepared.state === 'preparing');
        if (prepared.state !== 'ready') throw failure(prepared.error?.code ?? 'execution_not_ready');
        job.lease = prepared.lease;
        // A lease without a view copy may only run under the read-only profile.
        if ((job.lease.preparation === 'read-only') !== liveReadOnly) throw failure('capture_identity_mismatch');
        await nativeRecheck(input); owner.assert();
        await jobs.claim(job.lease, () => runtime.claimLease({ directory: input.directory, token: lease.token, kind: 'process' }));
        const scratch = path.join(path.dirname(job.lease.viewDirectory), 'scratch');
        const env = { ...nativeOptions.workerEnvironment, ...(input.kind === 'shell' ? input.env : {}), HOME: scratch,
          XDG_CONFIG_HOME: path.join(scratch, 'config'), XDG_DATA_HOME: path.join(scratch, 'data'),
          XDG_STATE_HOME: path.join(scratch, 'state'), XDG_CACHE_HOME: path.join(scratch, 'cache') };
        for (const key of Object.keys(env)) if (/^(?:DEVRYAN_.*(?:TOKEN|URL)|OPENCODE_SERVER_(?:PASSWORD|USERNAME)|OPENCODE_AUTH_CONTENT)$|(?:TOKEN|SECRET|PASSWORD|API_KEY|CREDENTIAL|AUTHORIZATION)/i.test(key)) delete env[key];
        const workerInput = input.kind === 'writer' ? JSON.stringify({ protocol: 1, tool: input.tool, input: input.input,
          ...(ast ? { reviewedAst: nativeOptions.reviewedAst } : {}),...(browser?{reviewedBrowser,browserSocketDirectory:path.join(scratch,'s')}:{}),
          directory: job.lease.workingDirectory, projectDirectory: job.lease.viewDirectory,
          logicalDirectory: input.directory, logicalProjectDirectory: job.lease.projectDirectory, scratchDirectory: scratch,
          // The worker needs formatter behavior, never controller providers,
          // credentials, hooks, agents or plugin configuration.
          config: { formatter: (nativeOptions.getWriterConfig?.(input.directory) ?? nativeOptions.writerConfig)?.formatter ?? false }, context: { sessionID: input.sessionID, agent: input.agent,
            messageID: input.messageID, id: input.callID,...(browser?{userMessageID:record.info.parentID}:{}) } }) + '\n' : undefined;
        let pending = ''; const decoder = new StringDecoder('utf8');
        const onOutput = ({ stream, data }) => {
          if (shellLike && requiredCheckOutput) {
            const remaining = requiredCheckOutput.buffer.length - requiredCheckOutput.bytes;
            data.copy(requiredCheckOutput.buffer, requiredCheckOutput.bytes, 0, remaining);
            requiredCheckOutput.bytes += Math.min(data.length, remaining);
            if (data.length > remaining) requiredCheckOutput.complete = false;
          }
          if (shellLike || stream === 'stderr') { nativeEvent(job, { type: 'output', stream, data: data.toString('base64') }); return; }
          pending += decoder.write(data);
          if (Buffer.byteLength(pending) > 1024 * 1024) { job.failure ??= failure('native_worker_protocol_overflow'); job.controller.abort(job.failure); return; }
          let newline;
          while ((newline = pending.indexOf('\n')) !== -1) {
            const line = pending.slice(0, newline); pending = pending.slice(newline + 1);
            try {
              const event = JSON.parse(line);
              if(event.type==='image-generation'){
                if(!imagegen||job.result||job.imageRequested||!identity(event.id)||Object.keys(event).some(key=>!['type','id'].includes(key)))throw failure('native_imagegen_protocol_invalid',403);
                job.imageRequested=true;
                const operation=(async()=>{
                  let reply;
                  try{
                    await nativeRecheck(input);job.controller.signal.throwIfAborted();
                    const requestPath=path.join(scratch,'image-request.json'),resultPath=path.join(scratch,'image-result.json'),limit=32*1024*1024;
                    if(await fs.realpath(requestPath)!==requestPath)throw failure('native_imagegen_protocol_invalid',403);
                    const file=await fs.open(requestPath,fsConstants.O_RDONLY|fsConstants.O_NOFOLLOW);let payload;
                    try{
                      const before=await file.stat();if(!before.isFile()||before.size>limit||(before.mode&0o077)!==0)throw failure('native_imagegen_protocol_invalid',403);
                      const bytes=await file.readFile(),after=await file.stat();
                      if(bytes.length!==before.size||before.ino!==after.ino||before.size!==after.size||before.mtimeMs!==after.mtimeMs)throw failure('native_imagegen_protocol_invalid',403);
                      payload=JSON.parse(bytes.toString('utf8'));
                    }finally{await file.close();}
                    const stable=value=>Array.isArray(value)?value.map(stable):value&&typeof value==='object'?Object.fromEntries(Object.keys(value).sort().map(key=>[key,stable(value[key])])):value;
                    if(!payload||typeof payload!=='object'||Array.isArray(payload)||Object.keys(payload).some(key=>!['input','referenceImages'].includes(key))
                      ||JSON.stringify(stable(payload.input))!==JSON.stringify(stable(input.input))||!Array.isArray(payload.referenceImages)
                      ||payload.referenceImages.length!==(input.input?.images?.length??0)
                      ||payload.referenceImages.some(value=>typeof value!=='string'||value.length>limit||!/^data:image\/[A-Za-z0-9.+-]+;base64,[A-Za-z0-9+/]+={0,2}$/.test(value)))throw failure('native_imagegen_protocol_invalid',403);
                    const args=input.input;
                    if(!args||typeof args!=='object'||typeof args.prompt!=='string'||!['low','medium','high','auto'].includes(args.quality)
                      ||(args.size!==undefined&&typeof args.size!=='string'))throw failure('native_imagegen_protocol_invalid',403);
                    await nativeRecheck(input);job.controller.signal.throwIfAborted();
                    const result=await nativeOptions.imageGeneration({...input,userMessageID:record.info.parentID,token:job.lease.token},
                      {prompt:args.prompt,quality:args.quality,...(args.size===undefined?{}:{size:args.size}),referenceImages:payload.referenceImages},{signal:job.controller.signal});
                    await nativeRecheck(input);job.controller.signal.throwIfAborted();
                    if(!result||typeof result!=='object'||Array.isArray(result)||Object.keys(result).some(key=>!['base64','billing'].includes(key))
                      ||result.billing!==undefined&&result.billing!=='api-key'||typeof result.base64!=='string'||!result.base64||result.base64.length>limit
                      ||result.base64.length%4!==0||!/^[A-Za-z0-9+/]+={0,2}$/.test(result.base64)||Buffer.from(result.base64,'base64').toString('base64')!==result.base64)throw failure('native_imagegen_result_invalid',403);
                    const bytes=JSON.stringify(result);if(Buffer.byteLength(bytes)>limit)throw failure('native_imagegen_result_invalid',403);
                    await fs.writeFile(resultPath,bytes,{flag:'wx',mode:0o600});reply={type:'image-generation',id:event.id,ok:true};
                  }catch(error){
                    const code=typeof error?.code==='string'&&/^[A-Za-z0-9_.-]{1,128}$/.test(error.code)?error.code:'native_imagegen_operation_failed';
                    reply={type:'image-generation',id:event.id,ok:false,error:code};
                  }
                  await job.childReady;if(!job.child||job.child.stdin.destroyed)throw failure('native_imagegen_worker_closed',403);
                  await new Promise((resolve,reject)=>job.child.stdin.write(JSON.stringify(reply)+'\n',error=>error?reject(error):resolve()));
                })();
                job.browserOperations.add(operation);
                void operation.then(()=>job.browserOperations.delete(operation),error=>{job.browserOperations.delete(operation);job.failure??=error;job.controller.abort(error);});
              }else if(event.type==='browser'){
                const scope=event.scope;
                if(!browser||job.result||!identity(event.id)||job.browserIDs.has(event.id)||job.browserOperations.size>=32||job.browserIDs.size>=1024
                  ||Object.keys(event).some(key=>!['type','id','operation','scope','leaseID'].includes(key))
                  ||!['assert-current','resolve','acquire','touch','release'].includes(event.operation)||!scope||typeof scope!=='object'||Array.isArray(scope)
                  ||Object.keys(scope).some(key=>!['opencodeSessionID','messageID','directory','agent'].includes(key))
                  ||scope.opencodeSessionID!==input.sessionID||scope.messageID!==record.info.parentID||scope.directory!==input.directory||scope.agent!==input.agent
                  ||(['touch','release'].includes(event.operation)?!identity(event.leaseID):event.leaseID!==undefined))throw failure('native_browser_protocol_invalid',403);
                job.browserIDs.add(event.id);
                const operation=(async()=>{
                  let reply;
                  try{
                    await nativeRecheck(input);job.controller.signal.throwIfAborted();
                    const result=await nativeOptions.browserOperation({...input,userMessageID:record.info.parentID,token:lease.token},event,{signal:job.controller.signal});
                    await nativeRecheck(input);job.controller.signal.throwIfAborted();reply={type:'browser',id:event.id,ok:true,result};
                  }catch(error){
                    const code=typeof error?.code==='string'&&/^[A-Za-z0-9_.-]{1,128}$/.test(error.code)?error.code:'native_browser_operation_failed';
                    reply={type:'browser',id:event.id,ok:false,error:code};
                  }
                  const line=JSON.stringify(reply);if(Buffer.byteLength(line)>64*1024)throw failure('native_browser_reply_too_large',413);
                  await job.childReady;if(!job.child||job.child.stdin.destroyed)throw failure('native_browser_worker_closed',403);
                  await new Promise((resolve,reject)=>job.child.stdin.write(line+'\n',error=>error?reject(error):resolve()));
                })();
                job.browserOperations.add(operation);
                void operation.then(()=>job.browserOperations.delete(operation),error=>{job.browserOperations.delete(operation);job.failure??=error;job.controller.abort(error);});
              }else if (event.type === 'result') {
                if (job.result || typeof event.ok !== 'boolean') throw failure('native_worker_protocol_invalid');
                job.result = event;
              } else if (event.type === 'permission' && identity(event.id) && event.input && typeof event.input === 'object') {
                if (job.permissions.has(event.id)) throw failure('native_worker_protocol_invalid');
                const logical = (value) => typeof value === 'string' && (value === job.lease.viewDirectory || value.startsWith(`${job.lease.viewDirectory}${path.sep}`))
                  ? path.join(job.lease.projectDirectory, path.relative(job.lease.viewDirectory, value)) : value;
                event.input.resources = event.input.resources?.map(logical);
                if (event.input.save) event.input.save = event.input.save.map(logical);
                job.permissions.add(event.id); nativeEvent(job, event);
              } else if (event.type === 'progress' && event.update && typeof event.update === 'object') nativeEvent(job, event);
              else throw failure('native_worker_protocol_invalid');
            } catch (cause) { job.failure ??= cause; job.controller.abort(cause); }
          }
        };
        let executionLease = job.lease;
        if (shellLike && input.cwd) {
          const relative = path.relative(job.lease.projectDirectory, input.cwd);
          if (relative === '..' || relative.startsWith(`..${path.sep}`) || path.isAbsolute(relative)) throw failure('invalid_execution_path');
          executionLease = { ...job.lease, workingDirectory: path.join(job.lease.viewDirectory, relative) };
        }
        if (readOnly && input.kind === 'shell') {
          executionLease = await readOnlyShellLease(executionLease);
        }
        if (registeredOperation) { await nativeRecheck(input); await registeredOperation.recheck(job.lease.viewDirectory); }
        if (shellLike) {
          requiredCheckObjective = await checkObjective();
          const observation = await nativeOptions.observeRequiredCheck?.('before', input, undefined,
            { executionDirectory: job.lease.viewDirectory, objectiveId: requiredCheckObjective?.objectiveId, servedFreshness: servedFreshness(job.served) });
          if (observation?.tracked === true) requiredCheckOutput = { buffer: Buffer.alloc(16 * 1024), bytes: 0, complete: true };
        }
        const started = await startSessionExecution({ launcher: launcher(), lease: executionLease,
          command: input.kind === 'writer' ? nativeOptions.workerCommand : input.command,
          args: input.kind === 'writer' ? nativeOptions.workerArgs : input.args,
          env, signal: AbortSignal.any([owner.signal, job.controller.signal]), onOutput,
          input: workerInput, interactive: input.kind === 'writer', socketDirectory: browser ? path.join(scratch,'s') : nativeOptions.socketDirectory,
          workerBrowsers: nativeOptions.workerBrowsers ?? false, deniedReadDirectories: nativeOptions.deniedReadDirectories,
          ...(registeredOperation?{hostOperationGrant:registeredOperation.grant}:{}) });
        launched = true; job.child = started.child; job.artifactDirectory = started.artifactDirectory ?? null; job.resolveChild();
        if (workerInput) started.child.stdin.write(workerInput);
        nativeEvent(job, { type: 'started', pid: started.pid });
        const receipt = await started.result;
        job.terminationReceipt = receipt;
        // Read at exit, before this call's own publication can move the epoch.
        if (shellLike && job.served.length) job.servedAtExit = await servedFreshnessNow(job.served);
        if(receipt.cancelled||!receipt.confined||receipt.exitCode!==0||job.failure)job.controller.abort(job.failure??failure('native_worker_terminated',403));
        await Promise.allSettled([...job.browserOperations]);
        pending += decoder.end();
        try { nativeOptions.onTermination?.({ ...job.lease.scope, token: lease.token, receipt }); } catch { /* Observer only. */ }
        if (receipt.cancelled || !receipt.confined || job.failure || (input.kind === 'writer' && (!job.result?.ok || receipt.exitCode !== 0 || pending))) {
          await runtime.cancelLease({ directory: input.directory, token: lease.token, ...stoppedBy(job) });
          await recordCancelled(job.lease, toV1ToolName(input.tool)); if (shellLike) await settleRequiredCheck(); await cleanup(job.lease);
          try { nativeOptions.onOutcome?.({ ...job.lease.scope, token: lease.token, state: 'cancelled' }); } catch { /* Observer only. */ }
          nativeEvent(job, { type: 'settled', ok: false, receipt, ...(job.requiredCheckHints ? { requiredCheckHints: job.requiredCheckHints } : {}), error: job.result?.error ?? (job.failure
            ? { message: job.failure.message, ...(job.failure.code ? { code: job.failure.code } : {}), ...(job.failure.metadata ? { metadata: job.failure.metadata } : {}) }
            : { message: receipt.cancelled ? 'execution_cancelled' : !receipt.confined ? 'mutation_termination_unconfirmed' : 'native_execution_failed' }) }, true);
          return;
        }
        await nativeRecheck({ ...input, phase: 'publication', token: lease.token }); // Exact lease authority survives a background Tool return.
        const publication = await publish();
        if (shellLike) await settleRequiredCheck();
        await cleanupAfterPublication(job.lease);
        nativeEvent(job, { type: 'settled', ok: true, receipt, publication: nativeSettledPublication(publication), ...await artifactsOf(job),
          ...(job.requiredCheckHints ? { requiredCheckHints: job.requiredCheckHints } : {}), result: nativePublicationResult(job.result?.result, publication, job.lease,input.tool,job.served) }, true);
      } catch (cause) {
        job.resolveChild();
        await Promise.allSettled([...job.browserOperations]);
        if (published) throw cause; // Publication is durable; recovery retries its receipt/cleanup.
        if (!launched) {
          await jobs.cancel(job.lease); await runtime.cancelUnstartedCall({ ...input, token: lease.token }); await cleanup(job.lease);
        } else {
          // Recheck/publication errors occur only after verified termination;
          // missing termination evidence keeps the lease for recovery.
          const receipt = await readSessionExecutionReceipt(job.lease);
          job.terminationReceipt = receipt;
          // Materialization can fail after its publication decision was committed.
          // The canonical ledger read recovers that intent before success; never
          // cancel or clean a durable publication as though it were a failure.
          const durable = await runtime.leaseForCall(input);
          if (durable?.state === 'published') {
            published = true;
            const publication = await publish();
            if (shellLike) await settleRequiredCheck();
            await cleanupAfterPublication(job.lease);
            nativeEvent(job, { type: 'settled', ok: true, receipt, publication: nativeSettledPublication(publication), ...await artifactsOf(job),
              ...(job.requiredCheckHints ? { requiredCheckHints: job.requiredCheckHints } : {}), result: nativePublicationResult(job.result?.result, publication, job.lease,input.tool,job.served) }, true);
            return;
          }
          await runtime.cancelLease({ directory: input.directory, token: lease.token, ...stoppedBy(job) });
          if (shellLike) await settleRequiredCheck();
          await cleanup(job.lease);
          nativeEvent(job, { type: 'settled', ok: false, receipt, ...(job.requiredCheckHints ? { requiredCheckHints: job.requiredCheckHints } : {}), error: { message: cause.message, code: cause.code } }, true);
          return;
        }
        if (shellLike) await settleRequiredCheck();
        nativeEvent(job, { type: 'settled', ok: false, ...(job.requiredCheckHints ? { requiredCheckHints: job.requiredCheckHints } : {}), error: { message: cause.message, code: cause.code } }, true);
      } finally {
        if (shellLike && !requiredCheckSettlement) await settleRequiredCheck();
        clearTimeout(deadline); signal?.removeEventListener('abort', abort); job.done = true; for (const wake of job.waiters) wake(); job.waiters.clear();
      }
    })();
    void job.settled.catch((cause) => { nativeEvent(job, { type: 'uncertain', error: { code: cause.code ?? 'mutation_termination_unconfirmed' } }, true); });
    return { handle: handleID };
  };
  // OpenCode reports every refused grep/glob spawn as "ripgrep execution failed";
  // journal the bounded host code so the real cause survives.
  const nativeReadFailure = (input, cause) => {
    const code = typeof cause?.code === 'string' && /^[A-Za-z0-9_]{1,64}$/.test(cause.code) ? cause.code : 'native_read_failed';
    try { options.onDiagnostic?.({ event: 'session_execution', sessionID: input.sessionID, messageID: input.messageID, callID: input.callID,
      tool: input.tool, phase: 'native_read', state: 'failed', code }); } catch { /* Observer only. */ }
  };
  const nativeExecution = async (input, { signal } = {}) => {
    const run = () => ['start', 'helper', 'direct-admit', 'control-begin'].includes(input.action)
      ? acquireController(lifetime => executeNativeExecution(input, { signal: AbortSignal.any([lifetime, ...(signal ? [signal] : [])]) }))
      : executeNativeExecution(input, { signal });
    if (input.action !== 'start' || input.kind !== 'read') return run();
    try { return await run(); }
    catch (cause) { nativeReadFailure(input, cause); throw cause; }
  };
  const nativeContextAssets = async (input, requestOptions = {}) => {
    // This runs before Step.Started. Its constructor captures canonical user
    // input and current hook authority; no assistant/tool identity is invented.
    options.assertExecutionReady?.();
    if (typeof input?.directory !== 'string' || nativeOptions?.locations && !nativeOptions.locations.some(location => location.directory === input.directory)) throw failure('native_image_scope_invalid', 403);
    contextAssetLifetime.signal.throwIfAborted();
    let slot = contextImageQueues.get(input.directory);
    if (!slot) {
      if (contextImageQueues.size >= 128) throw failure('native_context_assets_capacity_exceeded', 503);
      slot = { tail: Promise.resolve(), pending: 0 }; contextImageQueues.set(input.directory, slot);
    }
    if (slot.pending >= 8) throw failure('native_context_assets_capacity_exceeded', 503);
    const previous = slot.tail; let release;
    slot.tail = new Promise(resolve => { release = resolve; }); slot.pending++;
    const signal = AbortSignal.any([contextAssetLifetime.signal, ...(requestOptions.signal ? [requestOptions.signal] : [])]);
    const work = (async () => {
      try {
        await previous; signal.throwIfAborted(); options.assertExecutionReady?.();
        return await executeNativeContextAssets(input, { signal }, { runtime, nativeOptions, nativeHandles, preparations, launcher,
          cleanup, cleanupAfterPublication, recordReceipt: options.recordReceipt, generation });
      } finally { slot.pending--; release(); }
    })();
    contextAssetWorks.add(work);
    try { return await work; } finally { contextAssetWorks.delete(work); }
  };
  let retentionReady = false;
  const nativeInterviewDocument = async (input, authority) => {
    // Private Node service owner only. No wire action accepts this authority.
    options.assertExecutionReady?.();
    if (typeof input?.directory !== 'string' || nativeOptions?.locations && !nativeOptions.locations.some(location => location.directory === input.directory)) throw failure('native_interview_scope_invalid', 403);
    contextAssetLifetime.signal.throwIfAborted();
    const signal = AbortSignal.any([contextAssetLifetime.signal, ...(authority?.signal ? [authority.signal] : [])]);
    const work = executeNativeInterviewDocument(input, { ...authority, signal }, { runtime, nativeOptions, nativeHandles, preparations, launcher,
      cleanup, cleanupAfterPublication, recordReceipt: options.recordReceipt, generation });
    contextAssetWorks.add(work);
    try { return await work; } finally { contextAssetWorks.delete(work); }
  };
  const activity = (ids, action) => options.activityGate ? options.activityGate.run(ids, action) : action();
  const cursorOwner = () => {
    const binary = launcher();
    if (!cursorOwners.has(binary)) cursorOwners.set(binary, createSessionExecutionOwner({ runtime, launcher: binary,
      verifyLauncher: verifySessionExecutionLauncher, onDiagnostic: options.onDiagnostic, getHostOwner: async () => (await preparations()).owner, stopSessions: async ({ sessions }) => {
        for (const sessionID of sessions) await options.stopCursor?.({ sessionID });
        return { terminated: true, sessions };
      } }));
    return cursorOwners.get(binary);
  };
  const isConfined = async () => {
    generation();
    return Boolean(nativeOptions?.isReady && await nativeOptions.isReady())
      && await verifySessionExecutionLauncher({ launcher: launcher() });
  };
  const executions = {
    isConfined,
    cancelAndWait: async (input) => {
      generation();
      if (typeof nativeOptions?.stopSessions !== 'function') throw failure('native_runner_settlement_unavailable', 503);
      const stopped = await nativeOptions.stopSessions(input);
      if (stopped?.terminated !== true || input.sessions.some((id) => !stopped.sessions?.includes(id))) throw failure('mutation_cancellation_failed');
      await nativeExecution({ action: 'cancel-sessions', sessions: input.sessions });
      for (const lease of await runtime.activeLeases(input)) {
        if (lease.executionKind === 'process') await readSessionExecutionReceipt(lease);
        await runtime.cancelLease({ directory: lease.directory, token: lease.token });
        await recordCancelled(lease, lease.scope?.tool); await cleanup(lease);
      }
      return { terminated: true, sessions: input.sessions };
    },
  };
  const rawCoordinator = createScopedRevertCoordinator({ runtime, executions, devryanDataDir: options.dataDirectory,
    windowsOwner: options.windowsOwner, windowsLauncher: options.windowsLauncher,
    nativeConversation: options.nativeExecution?.conversation,
    onDiagnostic: options.onDiagnostic, legacy: options.legacyChanges,
    openCodeClient: options.openCodeClient });
  const coordinator = Object.fromEntries(Object.entries(rawCoordinator).map(([name, action]) => [name, typeof action === 'function'
    ? (input) => activity([input?.sessionID], () => action(input)) : action]));
  const persistCursorRecord = async ({ sessionID, directory, record }) => {
    generation();
    if (typeof nativeOptions?.cursor?.persist !== 'function') throw failure('native_cursor_owner_unavailable', 503);
    return withExecutionMeter(async () => {
      const result = await withExecutionObservation({ sessionID, directory, messageID: record?.info?.id },
        () => nativeOptions.cursor.persist({ sessionID, directory, record }),
        { phase: 'native_save', onDiagnostic: options.onDiagnostic, minMs: 0 });
      if (record?.info?.role === 'assistant') {
        const lease = await runtime.leaseForCall({ directory, sessionID, callID: `cursor_${record.info.id}` });
        if (lease?.state === 'published') {
          const committed = await withExecutionObservation({sessionID,directory,messageID:record.info.id}, () => cursorReceipts(lease, record),
            {phase:'cursor_receipts',onDiagnostic:options.onDiagnostic,minMs:0});
          // The trusted published batch has committed. A start/timer/diagnostic
          // never supplies progress, and failure leaves the meter untouched.
          if (committed) executionProgress();
        }
      }
      return result;
    });
  };
  const cursorReceipts = createCursorExecutionReceipts({ runtime, recordReceipt: options.recordReceipt,
    recordReceipts: options.recordReceipts, onDiagnostic: options.onDiagnostic });
  const startCursor = async (input) => {
    options.assertExecutionReady?.();
    generation();
    if (typeof nativeOptions?.cursor?.withExecution !== 'function') throw failure('native_cursor_owner_unavailable', 503);
    return nativeOptions.cursor.withExecution(input, () => startCursorOwned(input));
  };
  const startCursorOwned = async (input) => {
    const current = await session(input);
    if (!await isConfined(input)) throw failure('mutation_runtime_unsupported');
    const record = await readMessage(input.sessionID, input.assistantMessageID, input.directory);
    if (record?.info?.providerID !== CURSOR_PROVIDER_ID || record.info.parentID !== input.messageID) throw failure('capture_identity_mismatch');
    const handle = await cursorOwner().start({ directory: input.directory, sessionID: input.sessionID,
      userMessageID: input.messageID, messageID: input.assistantMessageID, callID: `cursor_${input.assistantMessageID}`,
      parentID: current.parentID, command: input.command, args: input.args, env: input.env, interactive: true,
      signal: input.signal, input: input.input, inputForLease: input.inputForLease,
      environment: async (lease) => {
        const scratch = path.join(path.dirname(lease.viewDirectory), 'scratch');
        const env = { ...input.env, HOME: scratch, XDG_CONFIG_HOME: path.join(scratch, 'config'), XDG_DATA_HOME: path.join(scratch, 'data'),
          XDG_CACHE_HOME: path.join(scratch, 'cache'), XDG_STATE_HOME: path.join(scratch, 'state'),
          DEVRYAN_LOGICAL_DIRECTORY: input.directory };
        for (const key of Object.keys(env)) if (/^(DEVRYAN_.*(?:TOKEN|URL)|OPENCODE_SERVER_(?:PASSWORD|USERNAME)|OPENCODE_AUTH_CONTENT)$/.test(key)) delete env[key];
        return env;
      },
    });
    const result = handle.result.then(async (value) => {
      const record = await readMessage(input.sessionID, input.assistantMessageID, input.directory);
      await cursorReceipts(handle.lease, record);
      return value;
    });
    void result.catch(() => {});
    return { ...handle, result };
  };
  // `admitted`: the direct admission of this exact call, whose canonical
  // session and message identities were verified moments earlier. Neither can
  // change for an existing call; revert and cancellation are fenced by the
  // ledger generation in finishDirect, not by these reads.
  const dispatch = async (input, recheckNative, admitted, effect) => {
    options.assertExecutionReady?.();
    if (input.protocol === 2 && input.action === 'prepare-poll') {
      if (!preparationHost) throw failure('execution_owner_unavailable');
      return executionPhase('preparation_poll', async () => (await preparationHost).jobs.pollAuthenticated(input));
    }
    const reuse = input.action === 'direct-finish' && admitted?.identity === directIdentity(input) && generation() === 2;
    const current = reuse ? { parentID: admitted.parentID } : await executionPhase('identity_lookup', () => session(input));
    if (!await verifySessionExecutionLauncher({ launcher: launcher() })) throw failure('mutation_runtime_unsupported');
    if (input.action === 'admit') return runtime.assertAdmission(input);
    if (input.action === 'child') {
      if (current.parentID !== input.parentID) throw failure('invalid_session_lineage');
      return runtime.registerChild(input);
    }
    if (input.action === 'prompt') {
      if (!identity(input.userMessageID)) throw failure('invalid_capture_identity', 400);
      const record = await readMessage(input.sessionID, input.userMessageID, input.directory);
      if (record?.info?.id !== input.userMessageID || record.info.role !== 'user' || record.info.sessionID !== input.sessionID) {
        throw failure('capture_identity_mismatch');
      }
      return runtime.registerPrompt({ ...input, parentID: current.parentID });
    }
    if (!identity(input.messageID) || !identity(input.callID)) throw failure('invalid_capture_identity', 400);
    const record = reuse ? { info: { parentID: admitted.userMessageID } }
      : await executionPhase('tool_identity_lookup', () => readMessage(input.sessionID, input.messageID, input.directory));
    if (!reuse) {
      const call = record?.parts?.find((part) => part.type === 'tool' && part.callID === input.callID);
      if (record?.info?.role !== 'assistant' || record.info.sessionID !== input.sessionID || !call || call.tool !== input.tool) {
        throw failure('capture_identity_mismatch');
      }
      if (record.turnOwnership?.source !== 'native-sequence'
        || record.turnOwnership.userMessageID !== record.info.parentID) throw failure('capture_identity_mismatch');
    }
    await recheckNative?.();
    const withPromptBoundary = async action => {
      try { return await action(); }
      catch (cause) {
        if (cause?.code !== 'prompt_boundary_uncommitted' || typeof nativeOptions?.recoverPromptBoundary !== 'function') throw cause;
        await recheckNative?.();
        if (!await nativeOptions.recoverPromptBoundary({ directory: input.directory, sessionID: input.sessionID, userMessageID: record.info.parentID })) throw cause;
        await recheckNative?.();
        return action();
      }
    };
    if (input.action === 'direct-admit' || input.action === 'direct-finish') {
      // Kill switch: the companion falls back to the reserved-lease protocol.
      if (process.env.DEVRYAN_DIRECT_CONTROL_RECEIPTS === '0') throw failure('direct_receipts_disabled');
      if (!DIRECT_RECEIPT_TOOLS.has(input.tool) || !/^[a-f0-9]{64}$/.test(input.argsDigest ?? '')) throw failure('invalid_capture_identity', 400);
      const identity = { ...input, userMessageID: record.info.parentID, parentID: current.parentID };
      if (input.action === 'direct-admit') {
        const admitted = await executionPhase('direct_admission', () => withPromptBoundary(() => runtime.admitDirect(identity)));
        const token = randomUUID();
        directAdmissions.set(token, { at: Date.now(), identity: directIdentity(input), parentID: current.parentID, userMessageID: record.info.parentID });
        while (directAdmissions.size > DIRECT_ADMISSIONS_MAX) directAdmissions.delete(directAdmissions.keys().next().value);
        return { ...admitted, token };
      }
      const result = await executionPhase('direct_receipt', () => withPromptBoundary(() => runtime.finishDirect({ ...identity, executionFingerprint: input.argsDigest, ...(effect ? { effect } : {}) })));
      // Session-change evidence never covers read-only tools: history import
      // and observation skip them (session-changes-tools.js). Their empty
      // attestation only cost a second ledger transaction plus a serialized
      // session-changes commit per call, queued behind every session of the
      // project. finishDirect above remains the revert/cancellation fence.
      // Kill switch: DEVRYAN_DIRECT_LEDGER_ONLY=0 records the attestation again.
      if (process.env.DEVRYAN_DIRECT_LEDGER_ONLY !== '0' && classifySessionChangeTool(input.tool) === 'read-only') return result;
      const receipt = await executionPhase('execution_receipt', () => runtime.executionReceipt({ directory: input.directory, token: input.token }));
      await executionPhase('change_receipt', () => options.recordReceipt?.({ ...receipt, tool: input.tool }));
      return result;
    }
    if (input.action === 'begin') {
      if (!/^[a-f0-9]{64}$/.test(input.argsDigest ?? '')) throw failure('invalid_capture_identity', 400);
      const executionFingerprint = input.argsDigest;
      if (input.protocol === 2) {
        if (!['control', 'process'].includes(input.kind)) throw failure('invalid_capture_identity', 400);
        const { owner, jobs } = await preparations(); owner.assert();
        const attempt = await attemptStamp(input);
        const lease = await withPromptBoundary(() => runtime.reserve({ ...input, userMessageID: record.info.parentID, parentID: current.parentID,
          executionFingerprint, ownerID: owner.id, attempt }));
        if (lease.ownerID !== owner.id) {
          if (await executionHostOwnerLost({ directory: ownerDirectory, launcher: launcher(), id: lease.ownerID }) && !lease.executionKind) {
            await runtime.cancelLease({ directory: lease.directory, token: lease.token });
          }
          throw failure('execution_owner_lost');
        }
        if (lease.executionKind || lease.state === 'published') throw failure('execution_already_started');
        rememberServedView(lease, input);
        jobs.start(lease, input);
        return jobs.poll(lease, false);
      }
      // The owner lets startup recovery settle this lease if the host dies before finish.
      const { owner } = await preparations(); owner.assert();
      const lease = await executionPhase('lease_preparation', () => withPromptBoundary(() => runtime.begin({ ...input, userMessageID: record.info.parentID, parentID: current.parentID,
        executionFingerprint, ownerID: owner.id })));
      const reattached = input.protocol === 3 && recheckNative && input.reattach === true && lease.state === 'published';
      if (reattached && lease.executionFingerprint !== executionFingerprint) throw failure('capture_identity_mismatch');
      try { checkExecutionAdmission(); await recheckNative?.(); }
      catch (cause) {
        if (recheckNative && lease.state !== 'published') {
          await runtime.cancelUnstartedCall({ ...input, token: lease.token });
          await cleanup(lease);
        }
        throw cause;
      }
      await runtime.claimLease({ directory: input.directory, token: lease.token, kind: input.kind, ...(reattached ? { reattach: true } : {}) });
      if (reattached) return { lease, reattached: true };
      claimed(lease);
      if (input.kind === 'control') return { lease };
      try { return { lease, launch: await launchWatched(lease, input) }; }
      catch (cause) {
        await runtime.cancelUnstartedCall({ ...input, token: lease.token });
        await cleanup({ directory: input.directory, token: lease.token });
        throw cause;
      }
    }
    if (input.action === 'cancel-before-start') {
      // Only the trusted companion can attest that it never spawned a process.
      const lease = await executionPhase('lease_lookup', () => runtime.leaseForCall(input));
      if (lease) idleWatchdog.unwatch(lease.token);
      if (lease && preparationHost) await (await preparationHost).jobs.cancel(lease);
      await runtime.cancelUnstartedCall(input);
      if (lease) await recordCancelled(lease, input.tool);
      if (lease) await cleanup(lease);
      return { cancelled: true };
    }
    const lease = await executionPhase('lease_lookup', () => runtime.leaseForCall(input));
    if (!lease || lease.token !== input.token || lease.scope.messageID !== input.messageID) throw failure('capture_identity_mismatch');
    await recheckNative?.();
    if (input.protocol === 2 && input.action === 'claim') {
      if (lease.executionFingerprint !== input.argsDigest || (lease.preparation === 'none') !== (input.kind === 'control')) {
        throw failure('capture_identity_mismatch');
      }
      const { owner, jobs } = await preparations(); owner.assert();
      if (lease.ownerID !== owner.id) throw failure('execution_owner_lost');
      await executionPhase('execution_claim', () => jobs.claim(lease, () => runtime.claimLease({ directory: input.directory, token: lease.token, kind: input.kind })));
      owner.assert();
      claimed(lease);
      if (input.kind === 'control') return { lease };
      try { return { lease, launch: await launchWatched(lease, input) }; }
      catch (cause) {
        await runtime.cancelUnstartedCall({ ...input, token: lease.token });
        await cleanup({ directory: input.directory, token: lease.token });
        throw cause;
      }
    }
    if (input.action !== 'finish') throw failure('invalid_capture_identity', 400);
    idleWatchdog.unwatch(lease.token);
    // Timing only (see `finish` below): these steps keep their own
    // cancellation and failure behaviour.
    const claimedAt = claims.get(lease.token);
    if (claimedAt !== undefined) { claims.delete(lease.token); executionStep('tool_execution', Date.now() - claimedAt); }
    if (lease.executionKind !== 'control') {
      const receipt = await timedExecutionStep('termination_receipt', () => readSessionExecutionReceipt(lease));
      if (receipt.cancelled || !receipt.confined) {
        await runtime.cancelLease({ directory: input.directory, token: lease.token });
        if (receipt.cancelled) await recordCancelled(lease, input.tool);
        throw failure(receipt.cancelled ? 'execution_cancelled' : 'mutation_runtime_unsupported');
      }
    }
    const result = await timedExecutionStep('publication', () => runtime.finish({ directory: input.directory, token: lease.token, ...(effect ? { effect } : {}) }));
    // A control tool that is read-only for session changes (todowrite,
    // question, webfetch, devryan_task) has nothing to attest, as in a direct
    // finish: its empty attestation cost a serialized session-changes commit
    // per call. Kill switch: DEVRYAN_CONTROL_LEDGER_ONLY=0.
    if (process.env.DEVRYAN_CONTROL_LEDGER_ONLY === '0' || lease.executionKind !== 'control'
      || classifySessionChangeTool(input.tool) !== 'read-only') {
      const receipt = await timedExecutionStep('execution_receipt', () => runtime.executionReceipt({ directory: input.directory, token: lease.token }));
      await timedExecutionStep('change_receipt', async () => options.recordReceipt?.({ ...receipt, tool: input.tool }));
    }
    await cleanupAfterPublication({ directory: input.directory, token: lease.token }, lease);
    return result;
  };
  // A finish withholds the tool result until the change is published, its
  // receipt recorded and its view removed. It is journaled like a direct
  // finish (one record with per-step time, only when slow or failed) and gains
  // no deadline. `tool_execution` is the run time between claim and finish; it
  // is not part of `elapsedMs`.
  const finish = (input, recheckNative, effect) => withExecutionSummary(input, () => dispatch(input, recheckNative, undefined, effect),
    { phase: 'finish', onDiagnostic: options.onDiagnostic, minMs: options.admissionSummaryMinMs ?? 250 });
  // A direct finish withholds a tool result, so its bookkeeping is journaled
  // like an admission (only when slow or failed) but gains no deadline: the
  // receipt commit must settle. `tool_execution` is the companion's run time
  // between admission and this finish; it is not part of `elapsedMs`.
  const directFinish = (input, recheckNative, summarize = withExecutionSummary, effect) => {
    const admitted = typeof input.token === 'string' ? directAdmissions.get(input.token) : undefined;
    if (admitted !== undefined) directAdmissions.delete(input.token);
    return summarize(input, () => {
      if (admitted !== undefined) executionStep('tool_execution', Date.now() - admitted.at);
      return dispatch(input, recheckNative, admitted, effect);
    }, { phase: 'direct_finish', onDiagnostic: options.onDiagnostic, minMs: options.admissionSummaryMinMs ?? 250 });
  };
  const dispatchPlugin = (input, recheckNative, effect) => input.action === 'direct-finish' ? directFinish(input)
    : input.action === 'finish' ? finish(input, recheckNative, effect)
    : ['admit', 'prompt', 'begin', 'child', 'cancel-before-start', 'prepare-poll', 'claim', 'direct-admit'].includes(input.action)
    // Fail after 25 s without progress (this request's own work or the lock
    // holder it queues behind), never later than 50 s: the companion's RPC
    // limit is 60 s, and deadline-free commits may run past the abort.
    ? withExecutionAdmission(input, () => executionPhase(input.action === 'cancel-before-start' ? 'cleanup' : 'host_request', () => dispatch(input, recheckNative)), {
      timeoutMs: options.admissionTimeoutMs ?? 50_000, idleMs: options.admissionIdleMs ?? 25_000, onDiagnostic: options.onDiagnostic,
      // Healthy host requests are frequent and fast; they are journaled only when slow or failed.
      // Baseline QA lowers the threshold to journal every request's phase summary.
      summary: { minMs: options.admissionSummaryMinMs ?? 250 },
    }) : dispatch(input, recheckNative);
  const plugin = () => {
    generation();
    return Promise.reject(createCapabilityAbsentError('execution_bridge'));
  };
  const assertNativeManagedAvailable = async () => {
    if (generation() !== 2) throw failure('native_execution_generation_mismatch');
    if (!nativeOptions || typeof nativeOptions.isReady !== 'function' || typeof nativeOptions.recheckPermit !== 'function'
      || !await nativeOptions.isReady()) throw createCapabilityAbsentError('native_managed_execution');
  };
  // Constructor-owned native task calls share the canonical control ledger;
  // they never open the legacy companion/plugin RPC for generation 2.
  const nativeControl = async ({ action, invocation, token }, signal) => {
    if (!['begin', 'finish'].includes(action)
      || !invocation.input || typeof invocation.input !== 'object' || Array.isArray(invocation.input)
      || (action === 'finish' && !identity(token))) throw failure('invalid_capture_identity', 400);
    const lifetime = contextAssetLifetime.signal;
    await assertNativeManagedAvailable();
    await nativeRecheck(invocation); signal?.throwIfAborted();
    const capture = { directory: invocation.directory, sessionID: invocation.sessionID,
      messageID: invocation.messageID, callID: invocation.callID, tool: invocation.tool, kind: 'control', protocol: 3,
      argsDigest: createHash('sha256').update(JSON.stringify(invocation.input)).digest('hex'), action,
      ...(action === 'begin' && invocation.tool === 'devryan_task' && ['wait', 'wait_any', 'status'].includes(invocation.input.action) ? { reattach: true } : {}),
      ...(action === 'finish' ? { token } : {}) };
    const run = () => activity([capture.sessionID], () => dispatchPlugin(capture, async () => {
      await assertNativeManagedAvailable();
      await nativeRecheck(invocation); signal?.throwIfAborted();
    }, action === 'finish' ? trustedEffect(invocation) : undefined));
    if (action === 'begin') {
      const result = await run();
      if (result?.reattached !== true && identity(result?.lease?.token)) {
        openControls.set(result.lease.token, { invocation, token: result.lease.token, lifetime, work: new Set() });
      }
      return result;
    }
    const result = await controlWork(token, run);
    openControls.delete(token);
    return result;
  };
  // Work on an open control lease (its finish, or its failed-finish
  // settlement), so controller settlement can join it.
  const controlWork = (token, action) => {
    const entry = openControls.get(token), work = Promise.resolve().then(action);
    if (entry) { entry.work.add(work); void work.finally(() => entry.work.delete(work)).catch(() => {}); }
    return work;
  };
  const nativeManagedControl = async input => {
    const { invocation } = input, origin = invocation?.authorization?.input?.provenance;
    if (origin?.kind !== 'plugin' || !(['devryan_task', 'devryan_plan_read'].includes(invocation?.tool) && origin.id === 'devryan.managed-task'
      || invocation?.tool === 'council_session' && origin.id === 'devryan.council'
      || ['todoread', 'todowrite'].includes(invocation?.tool) && origin.id === 'devryan.harness-context')) throw failure('invalid_capture_identity', 400);
    if (input.action === 'begin') return acquireController(signal => nativeControl(input, signal));
    try { return await nativeControl(input); }
    catch (cause) { await settleFailedNativeControl(input).catch(() => {}); throw cause; }
  };
  // Finish needs the tool's live permit; a timeout or Stop retires it first.
  // A ready control lease left behind blocks every later startup of the bundle.
  // Cancelling only narrows authority, so it needs no permit.
  const settleFailedNativeControl = async input => {
    await controlWork(input.token, () => cancelReadyControl(input));
    openControls.delete(input.token);
  };
  // Controller settlement joins a finish or failed-finish already running, then
  // cancels and cleans the lease if it is still ready. A finish that starts
  // later finds it cancelled and changes nothing; a publication that won the
  // ledger lock first queued its own cleanup, which settlement also joins.
  // A failure is journaled and the entry kept: the startup gate still refuses
  // the unsettled lease, and the next settlement retries it.
  const settleOpenControl = async entry => {
    try {
      await Promise.allSettled([...entry.work]);
      try { await cancelReadyControl(entry); }
      catch (cause) { if (cause?.code !== 'execution_already_published') throw cause; }
      await Promise.allSettled([...entry.work]);
      openControls.delete(entry.token);
    } catch (cause) {
      try { options.onDiagnostic?.({ event: 'session_execution', ...leaseIdentity({ executionKind: 'control', scope: entry.invocation }),
        phase: 'controller_settlement', state: 'failed', code: cause?.code || 'execution_cleanup_pending' }); } catch { /* Observer only. */ }
    }
  };
  const cancelReadyControl = async ({ invocation, token }) => {
    if (!identity(token)) return;
    const lease = await runtime.leaseForCall({ directory: invocation.directory, sessionID: invocation.sessionID, callID: invocation.callID });
    if (lease?.token !== token || lease.state !== 'ready' || lease.executionKind !== 'control' || lease.preparation !== 'none'
      || lease.scope?.sessionID !== invocation.sessionID || lease.scope.messageID !== invocation.messageID
      || lease.scope.callID !== invocation.callID) return;
    await runtime.cancelLease({ directory: lease.directory, token: lease.token });
    await recordCancelled(lease, invocation.tool);
    await cleanup(lease);
  };
  // Scheduler child registration may run after the tool permit is released.
  // Its durable authority is the exact real parent control call, not inherited
  // request metadata or the child's projected parentID alone.
  const nativeManagedChild = async input => acquireController(async signal => {
    await assertNativeManagedAvailable();
    if (!identity(input.parentID) || !identity(input.parentCallID)) throw failure('invalid_capture_identity', 400);
    return activity([input.sessionID, input.parentID], async () => {
      const child = await session(input);
      if (child.parentID !== input.parentID) throw failure('invalid_session_lineage');
      if (!await verifySessionExecutionLauncher({ launcher: launcher() })) throw failure('mutation_runtime_unsupported');
      const lease = await runtime.leaseForCall({ directory: input.directory, sessionID: input.parentID, callID: input.parentCallID });
      if (!lease || lease.executionKind !== 'control' || lease.preparation !== 'none'
        || !['ready', 'published'].includes(lease.state) || lease.scope?.sessionID !== input.parentID
        || lease.scope.callID !== input.parentCallID || !identity(lease.scope.messageID)) throw failure('invalid_session_lineage');
      const record = await readMessage(input.parentID, lease.scope.messageID, input.directory);
      const call = record?.parts?.find(part => part.type === 'tool' && part.callID === input.parentCallID);
      if (record?.info?.role !== 'assistant' || record.info.id !== lease.scope.messageID || record.info.sessionID !== input.parentID
        || record.turnOwnership?.source !== 'native-sequence' || record.turnOwnership.userMessageID !== record.info.parentID
        || record.info.parentID !== lease.scope.userMessageID || !['devryan_task', 'council_session'].includes(call?.tool)) throw failure('invalid_session_lineage');
      await runtime.assertAdmission({ directory: input.directory, sessionID: input.sessionID });
      signal.throwIfAborted();
      const { prewarmView, ...registration } = input;
      const registered = await runtime.registerChild(registration);
      // A child that may write gets its private view prepared in the
      // background; its first confined call adopts it (best effort).
      if (prewarmView === true) void runtime.prewarmView({ directory: input.directory, sessionID: input.sessionID }).catch(() => {});
      return registered;
    });
  });
  // Background first build of a project's ledger, so its first confined call
  // does not stall. One build at a time per host: opening another project
  // cancels the current one (committed batches are kept and resumed by the
  // next observation), and host drain cancels it. Foreground observations
  // supersede advisory work and retain their own proof. Kill switch: DEVRYAN_LEDGER_PREWARM=0.
  let ledgerWarm = null;
  const warmLedger = ({ directory } = {}) => {
    contextAssetLifetime.signal.throwIfAborted();
    if (process.env.DEVRYAN_LEDGER_PREWARM === '0' || typeof directory !== 'string' || !path.isAbsolute(directory)) {
      return Promise.resolve({ skipped: 'disabled' });
    }
    if (ledgerWarm?.directory === directory) return ledgerWarm.work;
    ledgerWarm?.controller.abort(Object.assign(new Error('ledger_warm_superseded'), { code: 'ledger_warm_superseded' }));
    const previous = ledgerWarm?.work ?? Promise.resolve();
    const entry = { directory, controller: new AbortController() };
    const signal = AbortSignal.any([contextAssetLifetime.signal, entry.controller.signal]);
    entry.work = previous.then(async () => {
      signal.throwIfAborted();
      if (!await isConfined({ directory })) return { skipped: 'not-confined' };
      const result = await withExecutionPreparation({}, () => runtime.warm({ directory, refresh: true }),
        { signal, onDiagnostic: options.onDiagnostic });
      try { options.onDiagnostic?.({ event: 'session_execution', phase: 'ledger_warm', state: 'completed', ...result }); } catch { /* Observer only. */ }
      return result;
    }).catch((cause) => ({ failed: cause?.code ?? 'ledger_warm_failed' }))
      .finally(() => { if (ledgerWarm === entry) ledgerWarm = null; });
    ledgerWarm = entry;
    return entry.work;
  };
  // Without the companion, a legacy (OpenCode snapshot) revert would bypass the
  // ownership ledger. Refuse it for any conversation the ledger owns, and while
  // any ledger transaction in the project still awaits recovery.
  const assertLegacyRevertAllowed = async ({ directory, sessionID }) => {
    if (!identity(sessionID) || !path.isAbsolute(directory ?? '')) throw failure('invalid_capture_identity', 400);
    const state = await runtime.capturedSessionState({ directory, sessionID });
    if (state.captured) throw Object.assign(new Error('This conversation\'s changes are owned by the DevRyan companion, which is unavailable. Revert and Redo stay disabled until it is restored.'),
      { code: 'mutation_history_captured', status: 409 });
    if (state.pending) throw Object.assign(new Error('An interrupted Revert in this project is waiting for the DevRyan companion to finish recovery. Restore the companion before reverting.'),
      { code: 'mutation_recovery_pending', status: 409 });
  };
  const nativeShellJobReceipt = async (input) => {
    const lease = await runtime.nativeShellJob(input);
    if (!['published', 'cancelled'].includes(lease.state)) throw failure('native_shell_job_unsettled', 409);
    const receipt = await readSessionExecutionReceipt(lease);
    if (!receipt.terminated || !receipt.confined) throw failure('mutation_termination_unconfirmed', 503);
    return { lease, receipt };
  };
  // Constructor-owned watchdog only; never exposed through the tool RPC.
  // The command-deadline watchdog's cancellation (command-deadline.js). An
  // exited command that is still publishing is never aborted: the watchdog
  // re-checks it (`'publishing'`). Only a live, not yet aborted job takes the
  // deadline label; an operator stop or removal already under way keeps its own.
  const deadlineMetadata = (timing) => Object.fromEntries(['source', 'startedAt', 'deadlineAt', 'watchdogAt', 'effectiveTimeoutMs',
    'requestedTimeoutMs', 'graceMs', 'elapsedMs'].flatMap((name) => {
    const value = timing?.[name];
    if (name === 'source') return ['registered', 'observed', 'legacy'].includes(value) ? [[name, value]] : [];
    return Number.isSafeInteger(value) && value >= 0 ? [[name, value]] : [];
  }));
  const cancelOwnedCommand = async ({ directory, fingerprint, reason, timing }, { signal } = {}) => {
    signal?.throwIfAborted();
    if (typeof directory !== 'string' || !path.isAbsolute(directory) || !fingerprint
      || !['bash', 'shell'].includes(fingerprint.tool)
      || ['sessionID', 'messageID', 'callID'].some(key => !identity(fingerprint[key]))
      || typeof fingerprint.partID !== 'string' || !fingerprint.partID || fingerprint.partID.length > 2048 || /[\u0000-\u001f]/.test(fingerprint.partID)) return false;
    const matches = [...nativeHandles.values()].filter(job => !job.done && job.input.kind === 'shell'
      && job.input.directory === directory
      && job.partID === fingerprint.partID && job.tool === fingerprint.tool
      && ['sessionID', 'messageID', 'callID'].every(key => job.input[key] === fingerprint[key]));
    if (matches.length !== 1) return false;
    const job = matches[0];
    if (job.terminationReceipt) return 'publishing';
    if (!job.controller.signal.aborted) {
      job.failure ??= Object.assign(failure('command_deadline_exceeded'),
        { metadata: reason === 'command_deadline_exceeded' ? deadlineMetadata(timing) : {} });
      job.controller.abort(job.failure);
    }
    await new Promise((resolve, reject) => {
      const aborted = () => reject(signal.reason);
      signal?.addEventListener('abort', aborted, { once: true });
      if (signal?.aborted) aborted();
      void job.settled.then(resolve, reject).finally(() => signal?.removeEventListener('abort', aborted));
    });
    return job.terminationReceipt?.terminated === true && job.terminationReceipt.confined === true;
  };
  // A Stop interrupts the native turn, but OpenCode keeps a background shell
  // job (a dev server, a watcher) running, so its call never finishes and
  // never records its change receipt. After an accepted user Stop, end the
  // supervised shell runs of the stopped sessions and their descendants. Each
  // settles through its own path: the lease is cancelled with
  // `stoppedBy: 'operator'` (its completion notice then does not restart the
  // conversation, native-admission-owner.js), the cancelled call is recorded,
  // and its view is removed. No admission hold is taken, unlike
  // `executions.cancelAndWait`, so the next prompt is not blocked.
  // Kill switch: DEVRYAN_STOP_ENDS_BACKGROUND_RUNS=0.
  // The managed task attempt a child's run belongs to, stamped on its lease;
  // absent for roots and unmanaged sessions.
  const attemptStamp = async (input) => (typeof options.attemptFor === 'function'
    ? await options.attemptFor({ sessionID: input.sessionID, directory: input.directory }) ?? undefined : undefined);
  const stoppedBy = (job) => (job.operatorStop ? { stoppedBy: 'operator' } : job.taskSettled ? { stoppedBy: 'task_settled' } : {});
  const stopSessionRuns = async ({ sessions } = {}) => {
    if (!Array.isArray(sessions) || !sessions.length || sessions.some(id => !identity(id))) throw failure('invalid_capture_identity', 400);
    if (process.env.DEVRYAN_STOP_ENDS_BACKGROUND_RUNS === '0') return { stopped: 0 };
    const stopped = new Set(sessions), parents = new Map();
    const owned = async (job) => {
      for (let id = job.input.sessionID, depth = 0; identity(id) && depth < 64; depth++) {
        if (stopped.has(id)) return true;
        if (!parents.has(id)) parents.set(id, readSession(id, job.input.directory).then(info => info?.parentID, () => undefined));
        id = await parents.get(id);
      }
      return false;
    };
    const running = [...nativeHandles.values()].filter(job => !job.done && job.input.kind === 'shell' && job.lease);
    const selected = (await Promise.all(running.map(async job => await owned(job) ? job : null))).filter(Boolean);
    for (const job of selected) { job.operatorStop = true; job.controller.abort(failure('execution_cancelled')); }
    await Promise.allSettled(selected.map(job => job.settled));
    return { stopped: selected.length };
  };
  // Ends the runs of a settled managed task attempt (the scheduler's run
  // cleanup): the child's shell jobs stamped with that attempt, and unstamped
  // ones (`none`, `unknown`) reserved before it settled. Each is re-checked
  // right before its abort, so a run of the child's current attempt (a resume)
  // is never stopped. Cancelled with `stoppedBy: 'task_settled'`, a run's
  // completion does not restart the conversation (native-admission-owner.js).
  const stopAttemptRuns = async ({ childSessionId, directory, taskId, leaseToken, settledAt, reason } = {}) => {
    if (![childSessionId, taskId, leaseToken].every(identity) || reason !== 'task_settled' || !path.isAbsolute(directory ?? '')
      || !Number.isFinite(settledAt)) throw failure('invalid_capture_identity', 400);
    const ofAttempt = (job) => {
      const stamp = job.lease.attempt;
      if (stamp?.taskId) return stamp.taskId === taskId && stamp.leaseToken === leaseToken;
      return ['none', 'unknown'].includes(stamp?.state) && job.lease.reservedAt <= settledAt;
    };
    const selected = [...nativeHandles.values()].filter(job => !job.done && job.input.kind === 'shell' && job.lease
      && job.input.sessionID === childSessionId && ofAttempt(job));
    for (const job of selected) {
      const current = await attemptStamp(job.input), stamp = job.lease.attempt;
      if (job.done || current?.taskId && stamp?.taskId === current.taskId && stamp.leaseToken === current.leaseToken) continue;
      job.taskSettled = true; job.controller.abort(failure('execution_cancelled'));
    }
    const stopped = selected.filter(job => job.taskSettled);
    await Promise.allSettled(stopped.map(job => job.settled));
    return { stopped: stopped.length };
  };
  // Calls of a session whose supervised command is still running: the change
  // card reports them as running, not as a missing change record.
  // Session IDs are global; the request directory spelling need not match.
  const activeExecutionCalls = ({ sessionID } = {}) => [...nativeHandles.values()]
    .filter(job => !job.done && job.terminationReceipt?.terminated !== true && job.lease && job.input.sessionID === sessionID)
    .map(job => job.input.callID);
  return { get retentionReady() { return retentionReady; }, runtime, executions, coordinator, plugin, nativeManagedControl, nativeManagedChild, nativeExecution, nativeContextAssets, nativeInterviewDocument, nativeShellJobReceipt, cancelOwnedCommand, stopSessionRuns, stopAttemptRuns, activeExecutionCalls, isConfined, persistCursorRecord, startCursor, assertLegacyRevertAllowed, warmLedger,
    recover: async () => {
      retentionReady = false; let failed = false;
      const report = (cause) => {
        failed = true;
        try { options.onDiagnostic?.({ event: 'session_revert', phase: 'recovery_failed', code: cause.code || 'mutation_recovery_required' }); } catch { /* Observer only. */ }
      };
      // Orphaned socket directories are disposable; never a recovery failure.
      if (nativeOptions?.socketDirectory !== null) void sweepExecutionSocketDirectories().catch(() => {});
      for (const directory of await runtime.projectDirectories()) {
        try {
          if (!await isConfined({ directory })) { failed = true; continue; }
          try { await coordinator.recover({ directory }); } catch (cause) { report(cause); }
          await recoverExecutionLeases({ runtime, directory, onFailure: report,
            ownerLost: (lease) => executionHostOwnerLost({ directory: ownerDirectory, launcher: launcher(), id: lease.ownerID }) });
        } catch (cause) { report(cause); }
      }
      retentionReady = !failed;
    },
    startReadOnly: (input) => { options.assertExecutionReady?.(); return startReadOnlySessionExecution({ ...input, launcher: launcher(), windowsOwner: options.windowsOwner,
      storage: path.join(options.dataDirectory, 'harness', 'provider-executions'), interactive: true }); },
    beforeCursorPrompt: async (input) => { options.assertExecutionReady?.(); await runtime.assertAdmission(input); return (await session(input)).revert ?? null; },
    settleController,
    drain };

}
