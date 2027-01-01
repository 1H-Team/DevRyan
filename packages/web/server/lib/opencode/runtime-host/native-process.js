import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { randomUUID } from 'node:crypto';
import { StringDecoder } from 'node:string_decoder';
import { sessionExecutionProfile, verifySessionExecutionLauncher } from '@devryan/harness-runtime/lib/session-execution.js';
import { startParentDeathWatchdog } from '../parent-death-watchdog.js';
import { registerManagedOpenCodeProcess, unregisterManagedOpenCodeProcess, reapOrphanedManagedOpenCodeProcesses } from '../managed-process-registry.js';
import { recordControllerBoot } from './native-controller-record.js';
import { NATIVE_PROCESS_LIMITS, parseNativeBoot, parseNativeCommand, parseNativeReply, encodeNativeProcessMessage } from './native-process-protocol.js';
import { NativeCommandRefusal } from './native-command-refusal.js';
import { createDiagnosticSanitizer, sanitizeNativeSchemaPath } from '@devryan/harness-runtime/lib/sanitizer.js';

const stderrDiagnostics = tail => {
  const sanitizer = createDiagnosticSanitizer();
  const rows = [];
  for (const line of sanitizer.sanitizeText(tail).split('\n').slice(-16)) {
    const row = {};
    for (const match of line.matchAll(/(?:^|\s)(level|msg|name|_tag|schemaPath)=("[^"\n]*"|[^\s]+)/g)) {
      const value = match[2].replace(/^"|"$/g, '');
      if (match[1] === 'level' && /^(?:error|warn|ERROR|WARN)$/.test(value)
        || match[1] === 'msg' && ['response_schema_invalid', 'schema_invalid', 'model_response_schema_invalid'].includes(value)
        || ['name', '_tag'].includes(match[1]) && ['HttpApiSchemaError', 'SchemaError', 'TypeError', 'Error'].includes(value)
        || match[1] === 'schemaPath' && sanitizeNativeSchemaPath(value)) row[match[1]] = value;
    }
    if (row.name || row._tag || row.msg) rows.push(row);
  }
  return rows;
};

const failure = code => Object.assign(new Error(code), { code, status: 503 });
const deadline = async (work, timeoutMs, code) => {
  let timer;
  try { return await Promise.race([work, new Promise((_, reject) => { timer = setTimeout(() => reject(failure(code)), timeoutMs); })]); }
  finally { clearTimeout(timer); }
};

// Controller state is a selected bundle, never an agent mutation view. Its
// supervisor receipt lives outside every directory the child may write.
export const prepareSupervisedController = async (boot, supervisor) => {
  if (process.platform !== 'darwin' || !await verifySessionExecutionLauncher({ launcher: supervisor.launcher })) throw failure('native_controller_supervisor_unavailable');
  const databaseDirectory = path.dirname(boot.databasePath), auxiliaryDirectory = path.dirname(boot.globals.home);
  const bundleRoot = path.dirname(databaseDirectory);
  if (databaseDirectory !== path.join(bundleRoot, 'opencode') || auxiliaryDirectory !== path.join(bundleRoot, 'global')) throw failure('native_controller_roots_invalid');
  for (const directory of [databaseDirectory, auxiliaryDirectory, ...Object.values(boot.globals)]) {
    if (await fs.promises.realpath(directory) !== directory || !(await fs.promises.stat(directory)).isDirectory()) throw failure('native_controller_roots_invalid');
  }
  if (Object.entries(boot.globals).some(([key, directory]) => key !== 'config' && !directory.startsWith(auxiliaryDirectory + path.sep))) throw failure('native_controller_roots_invalid');
  const deniedReadDirectories = supervisor.deniedReadDirectories ?? [];
  // The controller consumes (unlinks) the one-time setup credential seed that
  // provisioning writes beside the read-only config (native-setup-seed.js,
  // controller-startup.ts). Only that file is writable; config/ stays read-only.
  const writableDirectories = [path.join(boot.globals.config, 'native-setup-credentials.json')];
  sessionExecutionProfile({ viewDirectory: databaseDirectory, scratchDirectory: boot.globals.tmp, auxiliaryDirectory, writableDirectories, deniedReadDirectories });
  for (const directory of deniedReadDirectories) if (await fs.promises.realpath(directory) !== directory || !(await fs.promises.stat(directory)).isDirectory()) throw failure('native_controller_roots_invalid');
  const controlBase = path.join(bundleRoot, '.native-controller');
  try { await fs.promises.mkdir(controlBase, { mode: 0o700 }); }
  catch (cause) { if (cause.code !== 'EEXIST') throw cause; }
  if (await fs.promises.realpath(controlBase) !== controlBase || !(await fs.promises.lstat(controlBase)).isDirectory()) throw failure('native_controller_roots_invalid');
  const controlDirectory = path.join(controlBase, boot.instanceID);
  await fs.promises.mkdir(controlDirectory, { mode: 0o700 });
  await recordControllerBoot(controlDirectory);
  const profile = path.join(controlDirectory, 'controller.sb'), receiptPath = path.join(controlDirectory, 'termination.json');
  await fs.promises.writeFile(profile, sessionExecutionProfile({ viewDirectory: databaseDirectory, scratchDirectory: boot.globals.tmp,
    auxiliaryDirectory, socketDirectory: null, writableDirectories, deniedReadDirectories }), { flag: 'wx', mode: 0o600 });
  return { profile, receiptPath, arguments: [databaseDirectory, boot.globals.tmp, profile, receiptPath, '--'] };
};

/** One owned child and its bounded private protocol. A bound socket remains admission-closed until OPEN. */
export async function createNativeControllerProcess(options) {
  const boot = parseNativeBoot(options.boot), { binary, environment, cwd, timeoutMs = 30_000 } = options;
  if (!path.isAbsolute(binary ?? '') || !path.isAbsolute(cwd ?? '') || !/^[a-f0-9-]{32,64}$/.test(boot.instanceID)
    || !Number.isSafeInteger(timeoutMs) || timeoutMs < 1 || timeoutMs > 300_000) throw failure('native_process_launch_invalid');
  if (!(await fs.promises.stat(binary)).isFile()) throw failure('native_process_launch_invalid');
  const registryOptions = { registryPath: path.join(boot.globals.state, 'managed-opencode-processes.json') };
  const settleBy = Date.now() + Math.min(timeoutMs, 2000);
  for (;;) {
    const previous = await reapOrphanedManagedOpenCodeProcesses(registryOptions);
    if (!previous.kept.length && !previous.reaped.some(record => !record.terminated)) break;
    if (Date.now() >= settleBy) throw failure('native_process_owner_unsettled');
    await new Promise(resolve => setTimeout(resolve, Math.min(100, Math.max(1, settleBy - Date.now()))));
  }
  await options.beforeSpawn?.();
  const supervised = options.supervisor ? await prepareSupervisedController(boot, options.supervisor) : undefined;
  const command = supervised ? options.supervisor.launcher : binary;
  const args = [...(supervised ? [...supervised.arguments, binary] : []), 'serve', '--native-instance', boot.instanceID];
  const child = spawn(command, args, {
    cwd, env: { ...environment, ...(supervised ? { DEVRYAN_EXECUTION_WORKER: '1', DEVRYAN_EXECUTION_CWD: cwd,
      DYLD_INSERT_LIBRARIES: `${command}-spawn.dylib` } : {}) },
    stdio: ['pipe', 'pipe', 'pipe'], detached: process.platform !== 'win32', windowsHide: true,
  });
  // Reply frames carry fork maps above the command bound; claude-agent-protocol bounds them itself.
  options.claudeAgent?.attach(value => { if (child.stdin.writable) child.stdin.write(`${JSON.stringify(value)}\n`, cause => { if (cause) fail(cause); }); });
  const startedAt = Date.now(), pending = new Map(), decoder = new StringDecoder('utf8');
  // Claude Code frames by process, in order. A start that OpenCode gave up on meanwhile keeps only its `kill`,
  // which ends it at the host: it would take the place of one still wanted.
  let beforeBound = [], beforeBoundBytes = 0;
  const keepUntilBound = (frame, bytes) => {
    if (frame.action === 'kill') {
      beforeBound = beforeBound.filter(kept => kept.frame.id !== frame.id);
      beforeBoundBytes = beforeBound.reduce((total, kept) => total + kept.bytes, 0);
    }
    beforeBound.push({ frame, bytes }); beforeBoundBytes += bytes;
    if (beforeBoundBytes > NATIVE_PROCESS_LIMITS.recordBytes) throw failure('native_process_protocol_overflow');
  };
  let buffer = '', bound, fatal, closing = false, closeWork, exitResult;
  let resolveBound, rejectBound, resolveExit, rejectExit;
  const binding = new Promise((resolve, reject) => { resolveBound = resolve; rejectBound = reject; });
  void binding.catch(() => {});
  const exited = new Promise((resolve, reject) => { resolveExit = resolve; rejectExit = reject; });
  let resolveTermination, rejectTermination;
  const terminated = new Promise((resolve, reject) => { resolveTermination = resolve; rejectTermination = reject; });
  void terminated.catch(() => {});
  // Exit cleanup may reject while the owner is still serving another request.
  void exited.catch(() => {});
  const rejectPending = cause => {
    rejectBound(cause);
    for (const request of pending.values()) { clearTimeout(request.timer); request.reject(cause); }
    pending.clear();
  };
  const signal = name => { if (child.exitCode === null && child.signalCode === null) child.kill(name); };
  const fail = cause => { fatal ??= cause; rejectPending(fatal); signal('SIGTERM'); };
  child.on('error', fail); child.stdin.on('error', fail);
  const watchdog = startParentDeathWatchdog({ childPid: child.pid, nativeInstanceID: boot.instanceID });
  child.once('exit', () => {
    // Native plugin children belong to this child's process group.
    if (!supervised && process.platform !== 'win32' && child.pid) { try { process.kill(-child.pid, 'SIGKILL'); } catch { /* Already drained. */ } }
    watchdog.dispose();
  });
  let stderrBytes = 0, stderrTail = Buffer.alloc(0), observationUnavailable = false;
  const observationMarker = 'native_observation_unavailable';
  child.once('close', (code, signalName) => {
    exitResult = { pid: child.pid ?? null, code, signal: signalName, expected: closing, instanceID: boot.instanceID, startedAt,
      ...(observationUnavailable ? { observationUnavailable: true } : {}) };
    watchdog.dispose();
    rejectPending(fatal ?? failure('native_process_exited'));
    void (async () => {
      if (supervised) {
        const stat = await fs.promises.lstat(supervised.receiptPath);
        if (!stat.isFile() || stat.size > 1024) throw failure('native_controller_termination_unconfirmed');
        const receipt = JSON.parse(await fs.promises.readFile(supervised.receiptPath, 'utf8'));
        if (receipt.terminated !== true || receipt.confined !== true || receipt.exitCode !== code || typeof receipt.cancelled !== 'boolean'
          || signalName !== null) throw failure('native_controller_termination_unconfirmed');
        exitResult.receipt = { path: supervised.receiptPath, ...receipt };
        await fs.promises.rm(supervised.profile);
      }
      if (child.pid) unregisterManagedOpenCodeProcess(child.pid, registryOptions);
      // The original child and its confined descendants have settled. Owner
      // cleanup can itself wait on the credential queue, so it has a separate ACK.
      resolveTermination(exitResult);
      await options.afterExit?.(exitResult);
      if (options.logFile) await fs.promises.appendFile(options.logFile, JSON.stringify({ event: 'native-process-exit', ...exitResult, stderrBytes }) + '\n', { mode: 0o600 });
      try { options.onExit?.(exitResult); } catch { /* Observer cannot own cleanup. */ }
      resolveExit(exitResult);
    })().catch(error => { rejectTermination(error); rejectExit(error); });
  });
  // Raw provider/plugin output can contain credentials. The bounded memory tail
  // escapes only as sanitized, recognized diagnostic fields on startup failure.
  child.stderr.on('data', chunk => {
    stderrBytes += chunk.byteLength;
    const text = observationUnavailable ? '' : stderrTail.toString('utf8') + chunk.toString('utf8');
    stderrTail = Buffer.from(Buffer.concat([stderrTail, chunk.subarray(-4096)]).subarray(-4096));
    if (observationUnavailable) return;
    if (text.includes(observationMarker)) {
      observationUnavailable = true;
      try { options.onObservationUnavailable?.(boot.instanceID); } catch { /* Evidence failure cannot alter execution. */ }
    }
  });
  child.stdout.on('data', chunk => {
    if (fatal) return;
    try {
      buffer += decoder.write(chunk);
      let end;
      while ((end = buffer.indexOf('\n')) !== -1) {
        const line = buffer.slice(0, end); buffer = buffer.slice(end + 1);
        if (Buffer.byteLength(line) > NATIVE_PROCESS_LIMITS.messageBytes) throw failure('native_process_protocol_overflow');
        let value;
        // The parser's own message quotes the line, and callers log the error.
        try { value = JSON.parse(line); } catch { throw failure('native_process_protocol_invalid'); }
        // Claude Code process frames go to the host that launches the user's own `claude`.
        // With many projects the first of them can ask for one before the last is loaded; the controller reads
        // no answer until it is bound, so the frame waits until then.
        if (value?.type === 'claude-agent' && options.claudeAgent) {
          if (bound) options.claudeAgent.accept(value);
          else keepUntilBound(value, Buffer.byteLength(line));
          continue;
        }
        const reply = parseNativeReply(value);
        if (reply.type === 'bound') {
          if (bound || reply.bundleID !== boot.bundleID || reply.instanceID !== boot.instanceID || reply.buildId !== boot.buildId) throw failure('native_process_identity_mismatch');
          bound = reply; resolveBound(reply); for (const early of beforeBound.splice(0)) options.claudeAgent.accept(early.frame); continue;
        }
        if (!bound && reply.id === 'boot' && !reply.ok) {
          const code = /^(?:native|opencode)_[a-z0-9_]{1,80}$/.test(reply.error.code) ? reply.error.code : 'native_process_failed';
          throw failure(code);
        }
        const request = pending.get(reply.id);
        if (!bound || !request) throw failure('native_process_response_uncorrelated');
        pending.delete(reply.id); clearTimeout(request.timer);
        if (reply.ok) request.resolve(reply.result);
        else request.reject(new NativeCommandRefusal(reply.error.code, reply.error.status, 'reply'));
      }
      if (Buffer.byteLength(buffer) > NATIVE_PROCESS_LIMITS.messageBytes) throw failure('native_process_protocol_overflow');
    } catch (cause) { fail(cause); }
  });
  const call = (input, { timeoutMs: requestTimeout = timeoutMs } = {}) => {
    if (fatal || exitResult) return Promise.reject(fatal ?? failure('native_process_exited'));
    if (!bound || pending.size >= NATIVE_PROCESS_LIMITS.inFlight) return Promise.reject(new NativeCommandRefusal('native_process_busy', 503, 'not-dispatched'));
    if (!Number.isSafeInteger(requestTimeout) || requestTimeout < 1 || requestTimeout > 300_000) return Promise.reject(new NativeCommandRefusal('native_process_timeout_invalid', 503, 'not-dispatched'));
    const command = parseNativeCommand({ ...input, protocol: 1, id: randomUUID() });
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        // A timed-out command may already have changed native state. Refuse
        // every later request until the owner has completed exit recovery.
        fail(failure('native_process_command_timeout'));
      }, requestTimeout);
      pending.set(command.id, { resolve, reject, timer });
      child.stdin.write(encodeNativeProcessMessage(command), cause => { if (cause) fail(cause); });
    });
  };
  const killAndWaitForExit = () => {
    closing = true;
    // The supervisor terminates the confined controller group and persists
    // its receipt; killing the supervisor itself would lose that authority.
    signal(supervised ? 'SIGTERM' : 'SIGKILL');
    return exited;
  };
  const killAndWaitForTermination = () => {
    closing = true;
    signal(supervised ? 'SIGTERM' : 'SIGKILL');
    return terminated;
  };
  const killForRecovery = () => deadline(killAndWaitForExit(), timeoutMs, 'native_process_exit_unconfirmed');
  try {
    if (watchdog.error) throw failure(watchdog.error.code);
    if (child.pid) registerManagedOpenCodeProcess({ childPid: child.pid, binary, nativeInstanceID: boot.instanceID,
      ownerPid: process.pid, hostRuntime: 'web', hostname: '127.0.0.1', startedAt, workingDirectory: cwd }, registryOptions);
    // As given: the parsed boot has its shared configuration restored.
    child.stdin.write(encodeNativeProcessMessage(options.boot), cause => { if (cause) fail(cause); });
    // The controller loads every project before it answers.
    await deadline(binding, Math.min(300_000, timeoutMs + 500 * (boot.locations.length - 1)), 'native_process_boot_timeout');
  } catch (cause) {
    try { await killForRecovery(); }
    catch (cleanup) { throw Object.assign(cleanup, { nativeProcessUnsettled: true }); }
    const diagnostics = stderrDiagnostics(stderrTail.toString('utf8'));
    if (diagnostics.length && cause instanceof Error) Object.assign(cause, { startupDiagnostics: diagnostics });
    stderrTail = Buffer.alloc(0);
    throw cause;
  }
  return {
    url: bound.url, port: bound.port, instanceID: boot.instanceID, pid: child.pid, startedAt, bound,
    startupDiagnostics: stderrDiagnostics(stderrTail.toString('utf8')),
    hasExited: () => exitResult !== undefined, call, killForRecovery, killAndWaitForExit, killAndWaitForTermination,
    close() {
      if (closeWork) return closeWork;
      closing = true;
      closeWork = (async () => {
        if (exitResult) { await exited; throw failure('native_process_close_unconfirmed'); }
        try {
          await call({ action: 'close' });
          child.stdin.end();
          const result = await deadline(exited, timeoutMs, 'native_process_exit_unconfirmed');
          if (result.code !== 0 || result.signal) throw failure('native_process_close_unconfirmed');
          return result;
        } catch (cause) { await killForRecovery(); throw cause; }
      })();
      return closeWork;
    },
  };
}
