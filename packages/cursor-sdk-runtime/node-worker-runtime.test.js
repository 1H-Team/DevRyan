import { EventEmitter } from 'node:events';
import { execFileSync } from 'node:child_process';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { Readable, Writable } from 'node:stream';
import { afterAll, afterEach, describe, expect, test } from 'bun:test';
import {
  createCursorSdkRuntime as createUntrackedCursorSdkRuntime,
  resolveCursorSdkWorkerRuntimeConfig,
  readCursorAbortOutcome,
} from './index.js';
import { normalizeInteractionUpdateToSdkMessage } from './interaction-update-normalize.js';

// Deterministic suites must not depend on an installed DevRyan.app: the
// ripgrep path is validated on disk, so stage an executable in a temp tree
// shaped like the packaged app's unpacked resources.
const PACKAGED_RIPGREP_ROOT = mkdtempSync(join(tmpdir(), 'devryan-packaged-rg-'));
const PACKAGED_RIPGREP_PATH = join(PACKAGED_RIPGREP_ROOT,
  'Contents/Resources/app.asar.unpacked/node_modules/@cursor/sdk-darwin-arm64/bin/rg');
mkdirSync(join(PACKAGED_RIPGREP_PATH, '..'), { recursive: true });
writeFileSync(PACKAGED_RIPGREP_PATH, '#!/bin/sh\nexit 0\n');
chmodSync(PACKAGED_RIPGREP_PATH, 0o755);
// Bun's test runner does not reliably emit process 'exit' handlers, so remove
// the staged tree with the suite lifecycle instead.
afterAll(() => rmSync(PACKAGED_RIPGREP_ROOT, { recursive: true, force: true }));

// Some tests create more than one scratch directory, so track every one and
// remove them all after each test rather than only the last assignment.
let tempDir = null;
const tempDirs = [];
const makeTempDir = (prefix) => {
  const directory = mkdtempSync(join(tmpdir(), prefix));
  tempDirs.push(directory);
  return directory;
};

// Runs a test leaves in flight keep persisting session state into its storage
// directory, which would recreate the scratch after removal. Settle every
// runtime a test created before removing its directories.
const runtimes = [];
const createCursorSdkRuntime = (options) => {
  const runtime = createUntrackedCursorSdkRuntime(options);
  runtimes.push(runtime);
  return runtime;
};
const settleWithin = (promise, timeoutMs = 2000) => {
  let timer;
  return Promise.race([
    Promise.resolve(promise).catch(() => {}),
    new Promise((resolve) => { timer = setTimeout(resolve, timeoutMs); }),
  ]).finally(() => clearTimeout(timer));
};

afterEach(async () => {
  for (const runtime of runtimes.splice(0)) {
    const sessions = Object.keys(runtime.getSessionStatus?.() ?? {});
    await Promise.all(sessions.map((sessionID) => settleWithin(runtime.abortAndWait(sessionID))));
    await settleWithin(runtime.dispose());
  }
  for (const directory of tempDirs.splice(0)) rmSync(directory, { recursive: true, force: true });
  tempDir = null;
});

const createFakeWorkerSpawn = (capture) => (command, args, options) => {
  const child = new EventEmitter();
  let rawInput = '';

  capture.calls.push({ command, args, options });
  child.exitCode = null;
  child.killed = false;
  child.stdout = new Readable({ read() {} });
  child.stderr = new Readable({ read() {} });
  child.stdin = new Writable({
    write(chunk, _encoding, callback) {
      rawInput += chunk.toString();
      callback();
    },
    final(callback) {
      capture.input = JSON.parse(rawInput);
      queueMicrotask(() => {
        const messages = capture.messages ?? [{
            type: 'assistant',
            message: { content: [{ type: 'text', text: 'worker ok' }] },
        }];
        for (const timing of capture.timings ?? []) child.stdout.push(`${JSON.stringify({ type: 'timing', ...timing })}\n`);
        for (const message of messages) child.stdout.push(`${JSON.stringify({ type: 'message', message })}\n`);
        child.stdout.push(`${JSON.stringify({ type: 'done', status: 'finished' })}\n`);
        child.stdout.push(null);
        child.exitCode = 0;
        child.emit('close', 0, null);
      });
      callback();
    },
  });
  child.kill = (signal) => {
    child.killed = true;
    child.exitCode = signal === 'SIGKILL' ? 137 : 130;
    queueMicrotask(() => child.emit('close', child.exitCode, signal));
    return true;
  };

  return child;
};

const createFinalResultBeforeStreamWorkerSpawn = (capture) => (command, args, options) => {
  const child = new EventEmitter();
  let rawInput = '';

  capture.calls.push({ command, args, options });
  child.exitCode = null;
  child.killed = false;
  child.stdout = new Readable({ read() {} });
  child.stderr = new Readable({ read() {} });
  child.stdin = new Writable({
    write(chunk, _encoding, callback) {
      rawInput += chunk.toString();
      callback();
    },
    final(callback) {
      capture.input = JSON.parse(rawInput);
      queueMicrotask(() => {
        child.stdout.push(`${JSON.stringify({
          type: 'final-result',
          result: {
            ok: true,
            finalStatus: 'success',
            finalText: 'worker final text before stream completion',
            finalTextWitness: {assistantOrdinal: 1, priorNonempty: 0},
          },
        })}\n`);
      });
      callback();
    },
  });
  child.kill = (signal) => {
    child.killed = true;
    child.stdout.push(null);
    child.exitCode = signal === 'SIGKILL' ? 137 : 130;
    queueMicrotask(() => child.emit('close', child.exitCode, signal));
    return true;
  };

  return child;
};

const createFakeTitleWorkerSpawn = (capture) => (command, args, options) => {
  const child = new EventEmitter();
  let rawInput = '';

  capture.calls.push({ command, args, options });
  child.exitCode = null;
  child.killed = false;
  child.stdout = new Readable({ read() {} });
  child.stderr = new Readable({ read() {} });
  child.stdin = new Writable({
    write(chunk, _encoding, callback) {
      rawInput += chunk.toString();
      callback();
    },
    final(callback) {
      capture.input = JSON.parse(rawInput);
      queueMicrotask(() => {
        if(capture.hold)return;
        child.stdout.push(`${JSON.stringify(capture.input.type==='text'?{type:'text-result',text:'# Raw multiline\n\nBody preserved.'}:{ type: 'title-result', title: '# Worker Generated Title.' })}\n`);
        child.stdout.push(null);
        child.exitCode = 0;
        child.emit('close', 0, null);
      });
      callback();
    },
  });
  child.kill = (signal) => {
    child.killed = true;child.stdout.push(null);
    child.exitCode = signal === 'SIGKILL' ? 137 : 130;
    queueMicrotask(() => child.emit('close', child.exitCode, signal));
    return true;
  };

  return child;
};

const createFakePersistentWorkerSpawn = (capture, options = {}) => (command, args, spawnOptions) => {
  const child = new EventEmitter();
  let pendingInput = '';

  capture.calls.push({ command, args, options: spawnOptions });
  capture.children.push(child);
  child.exitCode = null;
  child.killed = false;
  child.stdout = new Readable({ read() {} });
  child.stderr = new Readable({ read() {} });
  child.stdin = new Writable({
    write(chunk, _encoding, callback) {
      pendingInput += chunk.toString();
      const lines = pendingInput.split('\n');
      pendingInput = lines.pop() || '';
      for (const line of lines) {
        if (!line.trim()) continue;
        const commandPayload = JSON.parse(line);
        capture.commands.push(commandPayload);
        if (commandPayload.type === 'prepare' && options.autoRespond !== false) {
          queueMicrotask(() => {
            child.stdout.push(`${JSON.stringify({
              requestID: commandPayload.requestID,
              type: 'prepared',
              agentID: 'agent-prepared',
              cacheHit: false,
            })}\n`);
          });
        }
        if (commandPayload.type === 'prompt' && options.autoRespond !== false) {
          queueMicrotask(() => {
            child.stdout.push(`${JSON.stringify({
              requestID: commandPayload.requestID,
              type: 'message',
              message: {
                type: 'assistant',
                message: { content: [{ type: 'text', text: `persistent ${capture.commands.filter((entry) => entry.type === 'prompt').length}` }] },
              },
            })}\n`);
            child.stdout.push(`${JSON.stringify({
              requestID: commandPayload.requestID,
              type: 'final-result',
              result: { ok: true, finalStatus: 'success' },
            })}\n`);
            child.stdout.push(`${JSON.stringify({
              requestID: commandPayload.requestID,
              type: 'done',
              status: 'finished',
            })}\n`);
          });
        }
        if (commandPayload.type === 'title' && options.autoRespond !== false) {
          queueMicrotask(() => {
            child.stdout.push(`${JSON.stringify({
              requestID: commandPayload.requestID,
              type: 'title-result',
              title: 'Persistent Worker Title.',
            })}\n`);
          });
        }
      }
      callback();
    },
  });
  child.kill = (signal) => {
    child.killed = true;
    child.exitCode = signal === 'SIGKILL' ? 137 : 130;
    queueMicrotask(() => {
      child.stdout.push(null);
      child.emit('close', child.exitCode, signal);
    });
    return true;
  };
  child.emitWorkerEvent = (payload) => {
    child.stdout.push(`${JSON.stringify(payload)}\n`);
  };

  if (options.autoReady !== false) {
    queueMicrotask(() => {
      child.stdout.push(`${JSON.stringify({ type: 'ready' })}\n`);
    });
  }

  return child;
};

const waitFor = async (predicate, timeoutMs = 500) => {
  const started = Date.now();
  for (;;) {
    const value = await predicate();
    if (value) return value;
    if (Date.now() - started > timeoutMs) {
      throw new Error('Timed out waiting for condition');
    }
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
};

describe('Cursor SDK worker runtime config', () => {
  test('runs desktop Electron prompt work in an Electron-as-Node worker', () => {
    const config = resolveCursorSdkWorkerRuntimeConfig({
      env: { DEVRYAN_RUNTIME: 'desktop' },
      hasInjectedLoadSdk: false,
      isBunRuntime: false,
      isElectronRuntime: true,
      execPath: '/Applications/DevRyan.app/Contents/MacOS/DevRyan',
      resourcesPath: '/Applications/DevRyan.app/Contents/Resources',
      nodeBinaryEnv: '',
      requestedNodeBinary: '',
      requestedUseNodeWorkerForPrompts: undefined,
      requestedWorkerCwd: '',
      requestedWorkerEnv: {},
      workerPath: '/Applications/DevRyan.app/Contents/Resources/app.asar/node_modules/@devryan/cursor-sdk-runtime/node-worker.mjs',
      ripgrepPath: PACKAGED_RIPGREP_PATH,
    });

    expect(config.useNodeWorkerForPrompts).toBe(true);
    expect(config.nodeBinary).toBe('/Applications/DevRyan.app/Contents/MacOS/DevRyan');
    expect(config.workerCwd).toBe('/Applications/DevRyan.app/Contents/Resources');
    expect(config.workerEnv).toEqual({
      ELECTRON_RUN_AS_NODE: '1',
      CURSOR_SDK_RIPGREP_PATH: PACKAGED_RIPGREP_PATH,
    });
  });

  test('passes configured worker process settings to spawned prompt workers', async () => {
    tempDir = makeTempDir('cursor-sdk-worker-');
    const capture = { calls: [], input: null };
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: { DEVRYAN_RUNTIME: 'desktop' },
      useNodeWorkerForPrompts: true,
      usePersistentWorkerForPrompts: false,
      nodeBinary: '/Applications/DevRyan.app/Contents/MacOS/DevRyan',
      workerPath: '/Applications/DevRyan.app/Contents/Resources/app.asar/node_modules/@devryan/cursor-sdk-runtime/node-worker.mjs',
      workerCwd: '/Applications/DevRyan.app/Contents/Resources',
      workerEnv: { ELECTRON_RUN_AS_NODE: '1' },
      ripgrepPath: PACKAGED_RIPGREP_PATH,
      spawnImpl: createFakeWorkerSpawn(capture),
    });

    await runtime.handlePromptAsync({
      sessionID: 'ses_worker',
      directory: '/tmp/project',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        messageID: 'msg_worker_user',
        parts: [{ type: 'text', text: 'hello' }],
      },
    });

    expect(capture.calls).toHaveLength(1);
    expect(capture.calls[0].command).toBe('/Applications/DevRyan.app/Contents/MacOS/DevRyan');
    expect(capture.calls[0].args).toEqual([
      '/Applications/DevRyan.app/Contents/Resources/app.asar/node_modules/@devryan/cursor-sdk-runtime/node-worker.mjs',
    ]);
    expect(capture.calls[0].options.cwd).toBe('/tmp/project');
    expect(capture.calls[0].options.env.ELECTRON_RUN_AS_NODE).toBe('1');
    expect(capture.calls[0].options.env.CURSOR_SDK_RIPGREP_PATH).toBe(PACKAGED_RIPGREP_PATH);
    expect(capture.input.modelSelection).toEqual({
      id: 'composer-2.5',
      params: [{ id: 'fast', value: 'false' }],
    });
  });

  test.each([false, true])('uses only host policy in one-shot and persistent workers (persistent=%s)', async persistent => {
    tempDir = makeTempDir('cursor-policy-wire-');
    const capture = { calls: [], children: [], commands: [], input: null };
    let readOnly = true;
    const runtime = createCursorSdkRuntime({ storageDir: tempDir, env: { CURSOR_API_KEY: 'synthetic' },
      ownedPrompt: async () => ({ readOnly, run: action => action(), close: async () => {} }),
      useNodeWorkerForPrompts: true, usePersistentWorkerForPrompts: persistent,
      spawnImpl: persistent ? createFakePersistentWorkerSpawn(capture) : createFakeWorkerSpawn(capture),
    });
    try {
      expect((await runtime.prewarmSession({ sessionID: 'ses_policy', modelID: 'composer-2.5' })).disabled).toBe(true);
      expect(capture.calls).toHaveLength(0);
      for (const policy of [true, false]) {
        readOnly = policy;
        await runtime.handlePromptAsync({ sessionID: 'ses_policy', directory: tempDir, body: {
          readOnly: !policy, messageID: `msg_policy_${policy}`, model: { providerID: 'cursor-acp', modelID: 'composer-2.5' }, parts: [{ type: 'text', text: 'Inspect' }],
        } });
        await waitFor(() => runtime.getSessionStatus().ses_policy?.type === 'idle');
        const payload = persistent ? capture.commands.filter(command => command.type === 'prompt').at(-1) : capture.input;
        expect(payload.readOnly).toBe(policy);
      }
    } finally { await runtime.dispose(); }
  });

  test.each([
    ['one-shot', { usePersistentWorkerForPrompts: false }],
    ['persistent', { usePersistentWorkerForPrompts: true }],
    ['confined', { confined: true }],
  ])('starts a %s worker, and a title worker, from the environment the host gives', async (_, { confined, ...workers }) => {
    tempDir = makeTempDir('cursor-worker-environment-');
    process.env.ACME_INTERNAL_SETTING = 'made-up';
    const environments = [];
    const capture = { calls: [], children: [], commands: [], input: null };
    const fake = workers.usePersistentWorkerForPrompts ? createFakePersistentWorkerSpawn(capture) : createFakeWorkerSpawn(capture);
    const start = async ({ command, args, env, inputForLease }) => {
      environments.push(env);
      return { child: createFakeWorkerSpawn(capture)(command, args, { cwd: tempDir }), workerInput: inputForLease({ workingDirectory: tempDir }),
        lease: { workingDirectory: tempDir }, result: Promise.resolve({ state: 'published' }), cancel() {} };
    };
    const runtime = createCursorSdkRuntime({ storageDir: tempDir, env: { CURSOR_API_KEY: 'synthetic' }, logger: { error() {} },
      useNodeWorkerForPrompts: true, workerEnv: { ACME_WORKER_OPTION: 'kept' }, ...workers,
      getWorkerEnvironment: () => ({ PATH: process.env.PATH }), getWorkspaceDiff: async () => '',
      spawnImpl: (command, args, options) => { environments.push(options.env); return fake(command, args, options); },
      ...(confined ? { executionAdapter: { beforePrompt: async () => null, start, startReadOnly: start } } : {}),
    });
    try {
      await runtime.generateTitle({ text: 'Summarize', directory: tempDir });
      const titles = environments.length;
      await runtime.handlePromptAsync({ sessionID: 'ses_environment', directory: tempDir, body: {
        messageID: 'msg_environment', model: { providerID: 'cursor-acp', modelID: 'composer-2.5' }, parts: [{ type: 'text', text: 'Inspect' }] } });
      await waitFor(() => environments.length > (workers.usePersistentWorkerForPrompts ? 0 : titles));
      expect(titles).toBeGreaterThan(0);
      for (const env of environments) {
        expect(env.ACME_INTERNAL_SETTING).toBeUndefined();
        expect(env.ACME_WORKER_OPTION).toBe('kept');
      }
    } finally { delete process.env.ACME_INTERNAL_SETTING; await runtime.dispose(); }
  });

  test.each([['what the host gives', true], ["the host's own without it", false]])('the Git that compares the workspace around a prompt sees %s', async (_, given) => {
    tempDir = makeTempDir('cursor-diff-environment-');
    const repository = join(tempDir, 'repository'), log = join(tempDir, 'programs.log'), program = join(tempDir, 'program');
    mkdirSync(repository);
    const git = (...args) => execFileSync('git', args, { cwd: repository });
    git('init', '-q'); git('config', 'user.name', 'Test'); git('config', 'user.email', 'test@example.invalid');
    writeFileSync(join(repository, '.gitattributes'), '*.txt diff=recorded\n');
    writeFileSync(join(repository, 'a.txt'), 'base\n');
    git('add', '.'); git('commit', '-qm', 'base');
    writeFileSync(join(repository, 'a.txt'), 'changed\n');
    writeFileSync(program, `#!/bin/sh\necho "text conversion \${ACME_INTERNAL_SETTING+visible}" >> '${log}'\ncat "$1"\n`, { mode: 0o755 });
    git('config', 'diff.recorded.textconv', program);
    process.env.ACME_INTERNAL_SETTING = 'made-up';
    const runtime = createCursorSdkRuntime({ storageDir: tempDir, env: { CURSOR_API_KEY: 'synthetic' }, logger: { error() {} },
      useNodeWorkerForPrompts: true, usePersistentWorkerForPrompts: false, ...(given ? { getWorkerEnvironment: () => ({ PATH: process.env.PATH }) } : {}),
      spawnImpl: createFakeWorkerSpawn({ calls: [], children: [], commands: [], input: null }) });
    try {
      await runtime.handlePromptAsync({ sessionID: 'ses_diff', directory: repository, body: {
        messageID: 'msg_diff', model: { providerID: 'cursor-acp', modelID: 'composer-2.5' }, parts: [{ type: 'text', text: 'Inspect' }] } });
      // Git starts the program itself, which a busy machine delays; the line is complete once it ends.
      await waitFor(() => existsSync(log) && readFileSync(log, 'utf8').endsWith('\n'), 4_000);
      expect([...new Set(readFileSync(log, 'utf8').trim().split('\n').map((line) => line.trim()))]).toEqual([given ? 'text conversion' : 'text conversion visible']);
    } finally { delete process.env.ACME_INTERNAL_SETTING; await runtime.dispose(); }
  });

  test('owned prompt retains original scope through physical settlement and final persistence', async () => {
    tempDir = makeTempDir('cursor-owned-lifetime-');
    const capture = { calls: [], input: null }, phases = [];
    let publish, persisted, releasePersist;
    const publication = new Promise(resolve => { publish = resolve; });
    const finalPersistence = new Promise(resolve => { releasePersist = resolve; });
    let current = false, catalog = false, closed = 0;
    const runtime = createCursorSdkRuntime({ storageDir: tempDir, env: { CURSOR_API_KEY: 'forbidden-environment-fallback' },
      readAuth: () => { throw new Error('Owned native prompt must not read compatibility auth'); },
      ownedReadOnly: async (scope, action) => {
        expect(scope).toEqual({ kind: 'catalog', directory: tempDir, signal: expect.any(AbortSignal) });catalog = true;
        try { return await action(); } finally { catalog = false; }
      },
      loadSdk: async () => ({ Cursor: { models: { list: async input => {
        expect(catalog).toBe(true);expect(input.apiKey).toBe('native-selected-fixture-key');return [{ id: 'composer-2.5' }];
      } } } }),
      resolveApiKey: async input => {
        if (input.kind === 'catalog') {
          expect(catalog).toBe(true);expect(current).toBe(false);expect(input.directory).toBe(tempDir);
          phases.push('catalog-key');return 'native-selected-fixture-key';
        }
        if (input.kind !== 'prompt') throw new Error('No read-only grant in this prompt fixture');
        expect(current).toBe(true);expect(input.userMessageID).toBe('msg_owned_lifetime');
        phases.push('key');return 'native-selected-fixture-key';
      },
      useNodeWorkerForPrompts: true, getWorkspaceDiff: async () => '',
      ownedPrompt: async input => {
        expect(input.userMessageID).toBe('msg_owned_lifetime');
        expect(input.modelID).toBe('composer-2.5');
        phases.push('captured');
        return { readOnly: true, run: async action => { current = true; return action(); }, close: async () => { current = false; closed++; phases.push('closed'); } };
      },
      onPersistRecord: async ({ record }) => {
        expect(current).toBe(true);
        phases.push(record.info.role);
        if (record.info.role === 'assistant' && record.info.time.completed) {
          persisted = record; await finalPersistence;
        }
      },
      executionAdapter: { beforePrompt: async () => null,
        start: async ({ command, args, inputForLease }) => {
          expect(current).toBe(true);
          expect(JSON.parse(inputForLease({ workingDirectory: tempDir })).apiKey).toBe('native-selected-fixture-key');
          return { workerInput: inputForLease({ workingDirectory: tempDir }),
            child: createFakeWorkerSpawn(capture)(command, args, { cwd: tempDir }),
            lease: { workingDirectory: tempDir }, result: publication, cancel: () => {} };
        } },
    });
    try {
      const response = await runtime.handlePromptAsync({ sessionID: 'ses_owned_lifetime', directory: tempDir,
        body: { messageID: 'msg_owned_lifetime', model: { providerID: 'cursor-acp', modelID: 'composer-2.5' }, parts: [{ type: 'text', text: 'owned' }] } });
      expect(response.status).toBe(204);
      await waitFor(() => capture.input);
      expect(capture.input.readOnly).toBe(true);
      expect(closed).toBe(0); expect(phases.slice(0, 5)).toEqual(['catalog-key', 'captured', 'key', 'user', 'assistant']);
      publish({});
      await waitFor(() => persisted);
      expect(closed).toBe(0);
      releasePersist();
      await waitFor(() => closed === 1);
      expect(current).toBe(false); expect(phases.at(-1)).toBe('closed');
    } finally { publish({}); releasePersist(); await runtime.dispose(); }
  });

  test('owned cancellation waits for final persistence and owned cleanup, preserving cleanup failure', async () => {
    tempDir = makeTempDir('cursor-owned-cancel-');
    for (const cleanupFails of [false, true]) {
      const capture = { calls: [], input: null };
      const publication = Promise.withResolvers(), cleanup = Promise.withResolvers();
      let finalPersisted = false, closing = false;
      const runtime = createCursorSdkRuntime({ storageDir: tempDir, env: {},
        readAuth: () => ({ 'cursor-acp': { key: 'fixture-key' } }), getWorkspaceDiff: async () => '',
        useNodeWorkerForPrompts: true,
        ownedPrompt: async () => ({ run: action => action(), close: async () => {
          expect(finalPersisted).toBe(true); closing = true; await cleanup.promise;
        } }),
        onPersistRecord: async ({ record }) => { if (record.info.role === 'assistant' && record.info.time.completed) finalPersisted = true; },
        executionAdapter: { beforePrompt: async () => null, start: async ({ command, args, inputForLease }) => ({
          child: createFakeWorkerSpawn(capture)(command, args, { cwd: tempDir }),
          workerInput: inputForLease({ workingDirectory: tempDir }), lease: { workingDirectory: tempDir },
          result: publication.promise, cancel: () => {},
        }) },
      });
      const sessionID = `ses_owned_cancel_${cleanupFails}`;
      try {
        expect((await runtime.handlePromptAsync({ sessionID, directory: tempDir,
          body: { model: { providerID: 'cursor-acp', modelID: 'composer-2.5' }, parts: [{ type: 'text', text: 'owned cancellation' }] } })).status).toBe(204);
        await waitFor(() => capture.input);
        publication.reject(Object.assign(new Error('execution_cancelled'), { code: 'execution_cancelled' }));
        await waitFor(() => closing);
        let completed = false;
        const stopped = runtime.abortSession(sessionID).finally(() => { completed = true; });
        void stopped.catch(() => {});
        await new Promise(resolve => setTimeout(resolve, 10));
        expect(completed).toBe(false);
        if (cleanupFails) {
          const uncertain = Object.assign(new Error('actual cleanup uncertainty'), { nativeProcessUnsettled: true });
          cleanup.reject(uncertain); await expect(stopped).rejects.toBe(uncertain);
          expect(readCursorAbortOutcome(uncertain)).toEqual({ sessionID, terminated: false, transcriptPersisted: true });
        } else {
          cleanup.resolve(); await expect(stopped).resolves.toBe(true);
        }
      } finally { cleanup.resolve(); await runtime.dispose(); }
    }
  });

  test.each(['cancelled', 'unconfirmed', 'cancelled-unsettled'])('owned abort reports %s separately from final transcript persistence', async (receiptKind) => {
    const terminationProven = receiptKind === 'cancelled';
    tempDir = makeTempDir('cursor-owned-cancel-persist-');
    const capture = { calls: [], input: null };
    const publication = Promise.withResolvers(), close = Promise.withResolvers();
    const persistenceFailure = Object.assign(new Error('private transcript write failed'), { code: 'native_control_failed' });
    let closing = false;
    const runtime = createCursorSdkRuntime({ storageDir: tempDir, env: {},
      readAuth: () => ({ 'cursor-acp': { key: 'fixture-key' } }), getWorkspaceDiff: async () => '',
      logger: { error() {} }, ownedPrompt: async () => ({ run: action => action(), close: async () => { closing = true; await close.promise; } }),
      onPersistRecord: async ({ record }) => { if (record.info.role === 'assistant' && record.info.time.completed) throw persistenceFailure; },
      executionAdapter: { beforePrompt: async () => null, start: async ({ command, args, inputForLease }) => ({
        child: createFakeWorkerSpawn(capture)(command, args, { cwd: tempDir }),
        workerInput: inputForLease({ workingDirectory: tempDir }), lease: { workingDirectory: tempDir },
        result: publication.promise, cancel() {},
      }) },
    });
    try {
      await runtime.handlePromptAsync({ sessionID: 'ses_cancel_persistence', directory: tempDir,
        body: { model: { providerID: 'cursor-acp', modelID: 'composer-2.5' }, parts: [{ type: 'text', text: 'cancel' }] } });
      await waitFor(() => capture.input);
      const code = receiptKind === 'unconfirmed' ? 'native_process_settlement_unconfirmed' : 'execution_cancelled';
      publication.reject(Object.assign(new Error(code), { code, ...(receiptKind === 'cancelled-unsettled' ? { nativeProcessUnsettled: true } : {}) }));
      await waitFor(() => closing);
      const stopped = runtime.abortSession('ses_cancel_persistence');
      void stopped.catch(() => {}); close.resolve();
      let failure;
      try { await stopped; } catch (error) { failure = error; }
      expect(failure).toBeInstanceOf(AggregateError);
      expect(failure.errors).toContain(persistenceFailure);
      expect(readCursorAbortOutcome(failure)).toEqual({ sessionID: 'ses_cancel_persistence', terminated: terminationProven, transcriptPersisted: false });
      expect(readCursorAbortOutcome(Object.assign(new Error('forged'), { cursorAbortOutcome: { terminated: true } }))).toBeNull();
    } finally { close.resolve(); await runtime.dispose(); }
  });

  test('native stop cancels prompt-time catalog discovery before creating a worker', async () => {
    tempDir = makeTempDir('cursor-startup-stop-');
    const started = Promise.withResolvers();
    let catalogSignal, workers = 0;
    const runtime = createCursorSdkRuntime({ storageDir: tempDir, env: {}, nativeWarming: false,
      resolveApiKey: async () => 'synthetic-fixture',
      ownedReadOnly: async (scope, action) => { catalogSignal = scope.signal; return action(); },
      loadSdk: async () => ({ Cursor: { models: { list: async () => {
        started.resolve();
        await new Promise(resolve => catalogSignal.addEventListener('abort', resolve, { once: true }));
        return [{ id: 'fixture' }];
      } } } }),
      executionAdapter: { beforePrompt: async () => null, start: async () => { workers++; throw Error('Stopped prompt must not start'); } },
    });
    try {
      const prompt = runtime.handlePromptAsync({ sessionID: 'ses_starting', directory: tempDir,
        body: { messageID: 'msg_starting', model: { providerID: 'cursor-acp', modelID: 'fixture' }, parts: [{ type: 'text', text: 'Inspect' }] } });
      void prompt.catch(() => {});
      await started.promise;
      expect(await runtime.abortSession('ses_starting')).toBe(true);
      await expect(prompt).rejects.toMatchObject({ code: 'execution_cancelled' });
      expect(workers).toBe(0);
      expect(await runtime.abortSession('ses_starting')).toBe(false);
      expect(runtime.getCachedVirtualProvider().models.fixture).toBeUndefined();
    } finally { await runtime.dispose(); }
  });

  test('native stop retains busy until the owned worker and transcript have settled', async () => {
    tempDir = makeTempDir('cursor-owned-worker-stop-');
    const capture = { calls: [], input: null, hold: true }, receipt = Promise.withResolvers();
    const events = [];
    let cancelCalled = 0, closed = false, completed = false;
    const runtime = createCursorSdkRuntime({ storageDir: tempDir, env: { CURSOR_API_KEY: 'synthetic-fixture' },
      useNodeWorkerForPrompts: true, getWorkspaceDiff: async () => '', emitEvent: event => events.push(event),
      ownedPrompt: async () => ({ run: action => action(), close: async () => { closed = true; } }),
      executionAdapter: { beforePrompt: async () => null, start: async ({ command, args, inputForLease }) => {
        const child = createFakeTitleWorkerSpawn(capture)(command, args, {}), terminate = child.kill;
        return { child, lease: { workingDirectory: tempDir }, workerInput: inputForLease({ workingDirectory: tempDir }),
          result: receipt.promise, cancel: () => { cancelCalled++; terminate('SIGTERM'); } };
      } },
    });
    try {
      await runtime.handlePromptAsync({ sessionID: 'ses_worker_stop', directory: tempDir,
        body: { messageID: 'msg_worker_stop', model: { providerID: 'cursor-acp', modelID: 'composer-2.5' }, parts: [{ type: 'text', text: 'Inspect' }] } });
      const stopped = runtime.abortSession('ses_worker_stop').finally(() => { completed = true; });
      await waitFor(() => cancelCalled);
      expect(completed).toBe(false);
      expect(closed).toBe(false);
      expect(runtime.getSessionStatus().ses_worker_stop.type).toBe('busy');
      expect(events.some(event => event.type === 'session.status' && event.properties.status.type === 'idle')).toBe(false);
      receipt.reject(Object.assign(Error('execution_cancelled'), { code: 'execution_cancelled' }));
      expect(await stopped).toBe(true);
      expect(cancelCalled).toBe(1);
      expect(closed).toBe(true);
      expect(runtime.getSessionStatus().ses_worker_stop.type).toBe('idle');
      const assistant = (await runtime.getSessionMessages('ses_worker_stop')).find(record => record.info.role === 'assistant');
      expect(assistant.info.finish).toBe('cancelled');
    } finally { receipt.resolve({}); await runtime.dispose(); }
  });

  test('one-shot worker forwards create and provider-send timing under the owned session without payload content', async () => {
    tempDir = makeTempDir('cursor-worker-timing-');
    const marks = [], timings = ['cursor_run_created', 'cursor_provider_send_started', 'cursor_provider_send_accepted']
      .map(mark => ({ mark, metadata: { cacheHit: false, text: 'private fixture content' } }));
    const runtime = createCursorSdkRuntime({ storageDir: tempDir, env: { CURSOR_API_KEY: 'synthetic-fixture' },
      useNodeWorkerForPrompts: true, usePersistentWorkerForPrompts: false, getWorkspaceDiff: async () => '',
      spawnImpl: createFakeWorkerSpawn({ calls: [], timings }), recordTimingMark: entry => marks.push(entry) });
    try {
      await runtime.handlePromptAsync({ sessionID: 'ses_worker_timing', directory: tempDir,
        body: { messageID: 'msg_worker_timing', model: { providerID: 'cursor-acp', modelID: 'composer-2.5' }, parts: [{ type: 'text', text: 'fixture prompt' }] } });
      await waitFor(() => runtime.getSessionStatus().ses_worker_timing?.type === 'idle');
      expect(marks.filter(entry => timings.some(timing => timing.mark === entry.mark)).map(entry => entry.mark)).toEqual(timings.map(timing => timing.mark));
      for (const mark of marks.filter(entry => timings.some(timing => timing.mark === entry.mark))) {
        expect(mark).toMatchObject({ sessionId: 'ses_worker_timing', messageId: 'msg_worker_timing',
          metadata: { providerID: 'cursor-acp', modelID: 'composer-2.5', cacheHit: false } });
        expect(mark.metadata).not.toHaveProperty('text');
      }
    } finally { await runtime.dispose(); }
  });

  test.each(['empty', 'reasoning', 'assistant'])('first emitted text measures assistant answer only (%s)', async mode => {
    tempDir = makeTempDir('cursor-first-answer-');
    const marks = [];
    const capture = { calls: [], input: null, messages: mode === 'assistant'
      ? [{ type: 'assistant', message: { content: [{ type: 'text', text: 'Answer' }] } }]
      : mode === 'reasoning' ? [{ type: 'thinking', text: 'Reasoning' }] : [] };
    const runtime = createCursorSdkRuntime({ storageDir: tempDir, env: { CURSOR_API_KEY: 'synthetic-fixture' },
      useNodeWorkerForPrompts: true, usePersistentWorkerForPrompts: false,
      getWorkspaceDiff: async () => '', spawnImpl: createFakeWorkerSpawn(capture),
      recordTimingMark: entry => marks.push(entry),
    });
    try {
      await runtime.handlePromptAsync({ sessionID: 'ses_timing', directory: tempDir,
        body: { messageID: 'msg_timing', model: { providerID: 'cursor-acp', modelID: 'composer-2.5' }, parts: [{ type: 'text', text: 'Replay this user prompt' }] } });
      await waitFor(() => runtime.getSessionStatus().ses_timing?.type === 'idle');
      expect(marks.filter(entry => entry.mark === 'cursor_first_emitted_text_delta')).toHaveLength(mode === 'assistant' ? 1 : 0);
    } finally { await runtime.dispose(); }
  });

  test('owned prompt closes after initial persistence failure without creating a worker', async () => {
    tempDir = makeTempDir('cursor-owned-persist-failure-');
    let closed = 0, runs = 0;
    const runtime = createCursorSdkRuntime({ storageDir: tempDir, env: {},
      readAuth: () => ({ 'cursor-acp': { key: 'fixture-key' } }), getWorkspaceDiff: async () => '',
      ownedPrompt: async () => ({ run: async action => action(), close: async () => { closed++; } }),
      onPersistRecord: async () => { throw Error('actual fixture persistence failure'); },
      executionAdapter: { beforePrompt: async () => null, start: async () => { runs++; throw Error('must not start'); } },
    });
    try {
      expect((await runtime.handlePromptAsync({ sessionID: 'ses_owned_fail', directory: tempDir,
        body: { messageID: 'msg_owned_fail', model: { providerID: 'cursor-acp', modelID: 'composer-2.5' }, parts: [{ type: 'text', text: 'owned' }] } })).status).toBe(204);
      expect(closed).toBe(1); expect(runs).toBe(0);
    } finally { await runtime.dispose(); }
  });

  test('native abort reports terminal persistence failure after the owned receipt and cleanup settle', async () => {
    tempDir = makeTempDir('cursor-final-persist-failure-');
    const capture = { calls: [], input: null, hold: true }, receipt = Promise.withResolvers(), diagnostics = [];
    const failure = Object.assign(Error('private fixture detail'), { code: 'native_managed_task_lease_invalid' });
    let cancelled = false, closed = false;
    const runtime = createCursorSdkRuntime({ storageDir: tempDir, env: { CURSOR_API_KEY: 'synthetic-fixture' },
      useNodeWorkerForPrompts: true, getWorkspaceDiff: async () => '', logger: { error: () => {} }, finalResultWaitTimeoutMs: 20,
      recordDiagnostic: entry => diagnostics.push(entry),
      ownedPrompt: async () => ({ run: action => action(), close: async () => { closed = true; } }),
      onPersistRecord: async ({ record }) => { if (record.info.time.completed) throw failure; },
      executionAdapter: { beforePrompt: async () => null, start: async ({ command, args, inputForLease }) => {
        const child = createFakeTitleWorkerSpawn(capture)(command, args, {});
        return { child, lease: { workingDirectory: tempDir }, workerInput: inputForLease({ workingDirectory: tempDir }),
          result: receipt.promise, cancel: () => { cancelled = true; child.kill('SIGTERM'); } };
      } },
    });
    try {
      await runtime.handlePromptAsync({ sessionID: 'ses_persist_stop', directory: tempDir,
        body: { messageID: 'msg_persist_stop', model: { providerID: 'cursor-acp', modelID: 'composer-2.5' }, parts: [{ type: 'text', text: 'Inspect' }] } });
      const stopped = runtime.abortSession('ses_persist_stop'); void stopped.catch(() => {});
      await waitFor(() => cancelled); expect(closed).toBe(false);
      receipt.reject(Object.assign(Error('execution_cancelled'), { code: 'execution_cancelled' }));
      await expect(stopped).rejects.toMatchObject({ errors: expect.arrayContaining([failure]) });
      expect(closed).toBe(true);
      expect(diagnostics.filter(entry => entry.payload.phase === 'failed')).toEqual([expect.objectContaining({ type: 'lifecycle', event: 'cursor_persistence', payload: expect.objectContaining({ phase: 'failed', reason: 'native_managed_task_lease_invalid' }) })]);
      expect(diagnostics.some(entry => entry.payload.phase === 'sdk_failed' && entry.payload.reason === 'native_managed_task_lease_invalid')).toBe(true);
      expect(JSON.stringify(diagnostics)).not.toContain('private fixture detail');
    } finally { receipt.resolve({}); await runtime.dispose(); }
  });

  test('persists one conflict notice after native publication before reporting a successful Cursor run idle', async () => {
    tempDir = makeTempDir('cursor-sdk-publication-conflict-');
    const capture = { calls: [], input: null };
    const events = [];
    let publish;
    const publication = new Promise((resolve) => { publish = resolve; });
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      env: {},
      readAuth: () => ({ 'cursor-acp': { key: 'fixture-key' } }),
      useNodeWorkerForPrompts: true,
      getWorkspaceDiff: async () => '',
      emitEvent: (event) => { events.push(event); },
      executionAdapter: {
        beforePrompt: async () => null,
        start: async ({ command, args, inputForLease }) => ({
          workerInput: inputForLease({ workingDirectory: tempDir }),
          child: createFakeWorkerSpawn(capture)(command, args, { cwd: tempDir }),
          lease: { workingDirectory: tempDir },
          result: publication,
          cancel: () => {},
        }),
      },
    });
    try {
      await runtime.handlePromptAsync({ sessionID: 'ses_conflict', directory: tempDir, body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        messageID: 'msg_conflict', parts: [{ type: 'text', text: 'Edit the binary fixture.' }],
      } });
      await waitFor(() => capture.input);
      expect(runtime.getSessionStatus().ses_conflict.type).toBe('busy');
      publish({ outcome: 'partial', conflicts: [{ path: 'binary.dat' }, { path: 'binary.dat' }] });
      await waitFor(() => runtime.getSessionStatus().ses_conflict?.type === 'idle', 5000);
      const records = await runtime.getSessionMessages('ses_conflict');
      const assistant = records.find((record) => record.info.role === 'assistant');
      expect(assistant.parts.filter((part) => part.type === 'text').map((part) => part.text)).toEqual([
        'worker ok',
        'Some file changes could not be published: binary.dat. Existing contents were preserved and the conflicting proposed changes were retained for recovery.',
      ]);
      const noticeIndex = events.findIndex((event) => event.type === 'message.part.updated'
        && event.properties.part.text?.startsWith('Some file changes could not be published'));
      const idleIndex = events.findIndex((event) => event.type === 'session.status' && event.properties.status.type === 'idle');
      expect(noticeIndex).toBeGreaterThan(-1);
      expect(idleIndex).toBeGreaterThan(noticeIndex);
    } finally {
      publish({});
      await runtime.dispose();
    }
    const restored = createCursorSdkRuntime({ storageDir: tempDir, env: {}, getWorkspaceDiff: async () => '' });
    try {
      const records = await restored.getSessionMessages('ses_conflict');
      expect(records.flatMap((record) => record.parts).filter((part) => part.text?.startsWith('Some file changes could not be published'))).toHaveLength(1);
    } finally { await restored.dispose(); }
  });

  test('generates OpenCode-compatible message identities when the caller omits one', async () => {
    tempDir = makeTempDir('cursor-sdk-worker-generated-id-');
    const capture = { calls: [], input: null };
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: {},
      useNodeWorkerForPrompts: true,
      usePersistentWorkerForPrompts: false,
      nodeBinary: '/custom/node',
      workerPath: '/custom/node-worker.mjs',
      workerCwd: '/custom/cwd',
      spawnImpl: createFakeWorkerSpawn(capture),
    });

    await runtime.handlePromptAsync({
      sessionID: 'ses_generated_id',
      directory: '/tmp/project',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        parts: [{ type: 'text', text: 'hello' }],
      },
    });

    await waitFor(() => (
      runtime.getSessionStatus().ses_generated_id?.type === 'idle' ? true : null
    ));
    const records = await runtime.getSessionMessages('ses_generated_id');
    const user = records.find((record) => record.info.role === 'user');
    const assistant = records.find((record) => record.info.role === 'assistant');
    expect(user?.info.id).toMatch(/^msg_[0-9a-f]{12}[0-9A-Za-z]{14}$/);
    expect(assistant?.info.parentID).toBe(user?.info.id);
    await runtime.dispose();
  });

  test('raw helper worker preserves selected model and settles owned cancellation before release', async () => {
    tempDir = makeTempDir('cursor-helper-worker-');
    const capture = { calls: [], input: null, hold: true }; let finish, closed = false, scope;
    const receipt = new Promise(resolve => { finish = resolve; });
    const runtime = createCursorSdkRuntime({ storageDir: tempDir, env: {}, readAuth: () => ({'cursor-acp':{key:'fixture'}}),
      loadSdk: async () => ({Cursor:{models:{list:async()=>[{id:'chosen',displayName:'Chosen'}]}}}),
      ownedReadOnly: async (value, action) => { if(value.kind==='catalog')return action();scope=value;try{return await action();}finally{closed=true;} },
      executionAdapter: { startReadOnly: async ({command,args,inputForLease}) => {
        const child=createFakeTitleWorkerSpawn(capture)(command,args,{});
        return {child,workerInput:inputForLease({workingDirectory:tempDir}),result:receipt,cancel:()=>{child.kill('SIGTERM');}};
      } },
    });
    try {
      const controller=new AbortController();let completed=false;
      const work=runtime.generateText({text:'  exact raw prompt  ',directory:tempDir,modelID:'chosen',signal:controller.signal}).catch(error=>{completed=true;return error;});
      await waitFor(()=>capture.input);expect(capture.input).toMatchObject({type:'text',modelID:'chosen',modelSelection:{id:'chosen'},text:'  exact raw prompt  '});
      expect(scope.kind).toBe('text');controller.abort(Error('caller stop'));await new Promise(resolve=>setTimeout(resolve,10));expect(completed).toBe(false);expect(closed).toBe(false);
      finish({terminated:true,confined:true,cancelled:true});expect((await work).code).toBe('execution_cancelled');expect(closed).toBe(true);
    } finally { finish({terminated:true,confined:true,cancelled:true});await runtime.dispose(); }
  });
  test('raw Cursor title helper uses title owner without detached catalog refresh or title normalization', async () => {
    tempDir = makeTempDir('cursor-helper-title-');const capture={calls:[],input:null};const scopes=[];
    const runtime=createCursorSdkRuntime({storageDir:tempDir,env:{},readAuth:()=>({'cursor-acp':{key:'fixture'}}),
      ownedReadOnly:async(scope,action)=>{scopes.push(scope);return action();},loadSdk:async()=>{throw Error('Detached title must not refresh catalog');},spawnImpl:createFakeTitleWorkerSpawn(capture)});
    try{expect(await runtime.generateText({text:'Exact title prompt',directory:tempDir,sessionID:'ses_title',modelID:'auto',titleHelper:true})).toBe('# Raw multiline\n\nBody preserved.');
      expect(scopes).toEqual([{kind:'title',directory:tempDir,sessionID:'ses_title',modelID:'auto'}]);expect(capture.input.type).toBe('text');
    }finally{await runtime.dispose();}
  });

  test('generates titles through an ephemeral one-shot Cursor Auto worker request', async () => {
    tempDir = makeTempDir('cursor-sdk-title-worker-');
    const capture = { calls: [], input: null };
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: {},
      useNodeWorkerForPrompts: true,
      usePersistentWorkerForPrompts: false,
      nodeBinary: '/custom/node',
      workerPath: '/custom/title-worker.mjs',
      workerCwd: '/custom/cwd',
      spawnImpl: createFakeTitleWorkerSpawn(capture),
    });

    const title = await runtime.generateTitle({ text: 'Summarize this Cursor prompt', directory: '/repo' });

    expect(title).toBe('Worker Generated Title');
    expect(capture.input).toMatchObject({
      type: 'title',
      apiKey: 'cursor-sdk-key',
      text: 'Summarize this Cursor prompt',
      directory: '/repo',
      modelID: 'auto',
      modelSelection: { id: 'auto' },
    });
    expect(capture.input.sessionID).toBeUndefined();
    expect(capture.input.agentID).toBeUndefined();
  });

  test('generates titles through the persistent worker without a prompt session request', async () => {
    tempDir = makeTempDir('cursor-sdk-persistent-title-');
    const capture = { calls: [], commands: [], children: [] };
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: {},
      useNodeWorkerForPrompts: true,
      usePersistentWorkerForPrompts: true,
      spawnImpl: createFakePersistentWorkerSpawn(capture),
    });

    const title = await runtime.generateTitle({ text: 'Summarize persistent title', directory: '/repo' });

    expect(title).toBe('Persistent Worker Title');
    expect(capture.commands.filter((entry) => entry.type === 'title')).toHaveLength(1);
    expect(capture.commands.filter((entry) => entry.type === 'prompt')).toHaveLength(0);
    expect(capture.commands.find((entry) => entry.type === 'title')).toMatchObject({
      apiKey: 'cursor-sdk-key',
      text: 'Summarize persistent title',
      directory: '/repo',
      modelID: 'auto',
      modelSelection: { id: 'auto' },
    });

    await runtime.dispose();
  });

  test('passes inherited Cursor SDK subagent definitions to one-shot prompt workers', async () => {
    tempDir = makeTempDir('cursor-sdk-worker-');
    const capture = { calls: [], input: null };
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: { DEVRYAN_RUNTIME: 'desktop' },
      useNodeWorkerForPrompts: true,
      usePersistentWorkerForPrompts: false,
      spawnImpl: createFakeWorkerSpawn(capture),
      resolveAgentDefinitions: async () => ({
        explorer: {
          description: 'Read-only code explorer',
          prompt: 'Inspect the repository and report findings.',
          model: 'inherit',
        },
      }),
    });

    await runtime.handlePromptAsync({
      sessionID: 'ses_worker_agents',
      directory: '/tmp/project',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        messageID: 'msg_worker_agents_user',
        parts: [{ type: 'text', text: 'hello' }],
      },
    });

    expect(capture.input.agents).toEqual({
      explorer: {
        description: 'Read-only code explorer',
        prompt: 'Inspect the repository and report findings.',
        model: 'inherit',
      },
    });
  });

  test('passes explicit Cursor SDK subagent models to one-shot prompt workers', async () => {
    tempDir = makeTempDir('cursor-sdk-worker-');
    const capture = { calls: [], input: null };
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: { DEVRYAN_RUNTIME: 'desktop' },
      useNodeWorkerForPrompts: true,
      usePersistentWorkerForPrompts: false,
      spawnImpl: createFakeWorkerSpawn(capture),
      resolveAgentDefinitions: async () => ({
        fixer: {
          description: 'Fast implementation specialist',
          prompt: 'Apply the requested fix.',
          model: { id: 'composer-2.5', params: [{ id: 'fast', value: 'false' }] },
        },
      }),
    });

    await runtime.handlePromptAsync({
      sessionID: 'ses_worker_explicit_agent_model',
      directory: '/tmp/project',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'gpt-5.5' },
        messageID: 'msg_worker_explicit_agent_model_user',
        parts: [{ type: 'text', text: 'hello' }],
      },
    });

    expect(capture.input.agents).toEqual({
      fixer: {
        description: 'Fast implementation specialist',
        prompt: 'Apply the requested fix.',
        model: { id: 'composer-2.5', params: [{ id: 'fast', value: 'false' }] },
      },
    });
  });

  test('marks an open worker stdout partial instead of applying an early final result', async () => {
    tempDir = makeTempDir('cursor-sdk-worker-');
    const capture = { calls: [], input: null };
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      streamIdleTimeoutMs: 20,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: { DEVRYAN_RUNTIME: 'desktop' },
      useNodeWorkerForPrompts: true,
      usePersistentWorkerForPrompts: false,
      nodeBinary: '/Applications/DevRyan.app/Contents/MacOS/DevRyan',
      workerPath: '/Applications/DevRyan.app/Contents/Resources/app.asar/node_modules/@devryan/cursor-sdk-runtime/node-worker.mjs',
      workerCwd: '/Applications/DevRyan.app/Contents/Resources',
      workerEnv: { ELECTRON_RUN_AS_NODE: '1' },
      spawnImpl: createFinalResultBeforeStreamWorkerSpawn(capture),
    });

    await runtime.handlePromptAsync({
      sessionID: 'ses_worker_final',
      directory: '/tmp/project',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        messageID: 'msg_worker_final_user',
        parts: [{ type: 'text', text: 'hello' }],
      },
    });

    let records = [];
    for (let index = 0; index < 25; index += 1) {
      records = await runtime.getSessionMessages('ses_worker_final');
      if (records.some((record) => record.info?.role === 'assistant' && record.info?.finish)) {
        break;
      }
      await new Promise((resolve) => setTimeout(resolve, 10));
    }

    expect(records?.[1]?.info.finish).toBe('error');
    expect(records?.[1]?.info.error).toEqual({ name: 'CursorStreamPartialError', message: 'Cursor stream incomplete (CURSOR_STREAM_DRAIN_TIMEOUT).' });
    expect(runtime.getRuntimeStatus().activeRuns).toBe(0);
  });

  test('passes data URL image attachments to prompt workers as Cursor data images', async () => {
    tempDir = makeTempDir('cursor-sdk-worker-');
    const capture = { calls: [], input: null };
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: { DEVRYAN_RUNTIME: 'desktop' },
      useNodeWorkerForPrompts: true,
      usePersistentWorkerForPrompts: false,
      nodeBinary: '/Applications/DevRyan.app/Contents/MacOS/DevRyan',
      workerPath: '/Applications/DevRyan.app/Contents/Resources/app.asar/node_modules/@devryan/cursor-sdk-runtime/node-worker.mjs',
      workerCwd: '/Applications/DevRyan.app/Contents/Resources',
      workerEnv: { ELECTRON_RUN_AS_NODE: '1' },
      spawnImpl: createFakeWorkerSpawn(capture),
    });

    await runtime.handlePromptAsync({
      sessionID: 'ses_worker_image',
      directory: '/tmp/project',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        messageID: 'msg_worker_image_user',
        parts: [
          { type: 'text', text: 'describe this' },
          {
            type: 'file',
            mime: 'image/png',
            filename: 'sample.png',
            url: 'data:image/png;base64,aGVsbG8=',
          },
        ],
      },
    });

    expect(capture.input.images).toEqual([
      { data: 'aGVsbG8=', mimeType: 'image/png' },
    ]);
  });

  test('encodes non-base64 data URL image attachments for prompt workers', async () => {
    tempDir = makeTempDir('cursor-sdk-worker-');
    const capture = { calls: [], input: null };
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: { DEVRYAN_RUNTIME: 'desktop' },
      useNodeWorkerForPrompts: true,
      usePersistentWorkerForPrompts: false,
      nodeBinary: '/Applications/DevRyan.app/Contents/MacOS/DevRyan',
      workerPath: '/Applications/DevRyan.app/Contents/Resources/app.asar/node_modules/@devryan/cursor-sdk-runtime/node-worker.mjs',
      workerCwd: '/Applications/DevRyan.app/Contents/Resources',
      workerEnv: { ELECTRON_RUN_AS_NODE: '1' },
      spawnImpl: createFakeWorkerSpawn(capture),
    });

    await runtime.handlePromptAsync({
      sessionID: 'ses_worker_plain_image',
      directory: '/tmp/project',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        messageID: 'msg_worker_plain_image_user',
        parts: [
          { type: 'text', text: 'describe this' },
          {
            type: 'file',
            mime: 'image/svg+xml',
            filename: 'sample.svg',
            url: 'data:image/svg+xml,%3Csvg%3E%3C%2Fsvg%3E',
          },
        ],
      },
    });

    expect(capture.input.images).toEqual([
      { data: 'PHN2Zz48L3N2Zz4=', mimeType: 'image/svg+xml' },
    ]);
  });

  test('direct Cursor SDK runs send data URL image attachments as Cursor data images', async () => {
    tempDir = makeTempDir('cursor-sdk-direct-');
    let sentMessage = null;
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: {},
      useNodeWorkerForPrompts: false,
      loadSdk: async () => ({
        Agent: {
          create: async () => ({
            agentId: 'agent_direct_image',
            send: async (message) => {
              sentMessage = message;
              return {
                status: 'finished',
                stream: async function* stream() {},
                wait: async () => ({ status: 'finished', result: 'ok' }),
              };
            },
          }),
        },
      }),
    });

    await runtime.handlePromptAsync({
      sessionID: 'ses_direct_image',
      directory: '/tmp/project',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        messageID: 'msg_direct_image_user',
        parts: [
          { type: 'text', text: 'describe this' },
          {
            type: 'file',
            mime: 'image/png',
            filename: 'sample.png',
            url: 'data:image/png;base64,aGVsbG8=',
          },
        ],
      },
    });

    expect(sentMessage.images).toEqual([{ data: 'aGVsbG8=', mimeType: 'image/png' }]);
    expect(sentMessage.text).toContain('describe this');
  });

  test('preserves provider-native task output and its failure reason when a run fails', async () => {
    tempDir = makeTempDir('cursor-sdk-partial-tool-failure-');
    const events = [];
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: {},
      emitEvent: (payload) => { events.push(payload); },
      logger: { error() {} },
      createPromptRun: async () => ({
        async *stream() {
          yield {
            type: 'tool_call',
            call_id: 'call_partial_task',
            name: 'task',
            status: 'running',
            args: { subagent_type: 'explorer', description: 'Inspect provider activity' },
            result: { partialSummary: 'Inspected 12 files before disconnecting' },
          };
          yield {
            type: 'tool_call',
            call_id: 'call_partial_task',
            name: 'task',
            status: 'error',
            result: {
              status: 'error',
              error: { message: 'subagent failed after partial output' },
            },
          };
          yield {
            type: 'tool_call',
            call_id: 'call_string_failure_task',
            name: 'task',
            status: 'running',
            args: { subagent_type: 'reviewer', description: 'Review provider activity' },
            result: { partialSummary: 'Reviewed the retained partial result' },
          };
          yield {
            type: 'tool_call',
            call_id: 'call_string_failure_task',
            name: 'task',
            status: 'error',
            result: 'reviewer stopped unexpectedly',
          };
          throw new Error('provider disconnected after partial output');
        },
      }),
    });

    await runtime.handlePromptAsync({
      sessionID: 'ses_partial_tool_failure',
      directory: '/tmp/project',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        messageID: 'msg_partial_tool_failure_user',
        parts: [{ type: 'text', text: 'write the file' }],
      },
    });

    const records = await waitFor(async () => {
      const next = await runtime.getSessionMessages('ses_partial_tool_failure');
      return next.some((record) => record.info?.role === 'assistant' && record.info?.finish) ? next : null;
    });
    const assistant = records.find((record) => record.info?.role === 'assistant');
    const nestedFailureTool = assistant?.parts?.find((part) => part.id?.endsWith('call_partial_task'));
    const stringFailureTool = assistant?.parts?.find((part) => part.id?.endsWith('call_string_failure_task'));

    expect(assistant?.info.finish).toBe('error');
    expect(nestedFailureTool?.state?.status).toBe('error');
    expect(nestedFailureTool?.state?.output).toContain('"partialSummary": "Inspected 12 files before disconnecting"');
    expect(nestedFailureTool?.state?.error).toBe('subagent failed after partial output');
    expect(stringFailureTool?.state?.status).toBe('error');
    expect(stringFailureTool?.state?.output).toContain('"partialSummary": "Reviewed the retained partial result"');
    expect(stringFailureTool?.state?.error).toBe('reviewer stopped unexpectedly');
    await waitFor(() => events.some((event) => event?.type === 'session.error'));
    const errorEventIndex = events.findIndex((event) => event?.type === 'session.error');
    const idleEventIndex = events.findIndex((event) => (
      event?.type === 'session.status' && event?.properties?.status?.type === 'idle'
    ));
    expect(errorEventIndex).toBeGreaterThan(-1);
    expect(idleEventIndex).toBeGreaterThan(errorEventIndex);

    await runtime.dispose();
  });

  test('emits busy before output and publishes durable final parts before terminal metadata and idle', async () => {
    tempDir = makeTempDir('cursor-sdk-lifecycle-order-');
    const events = [];
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: {},
      emitEvent: (payload) => { events.push(payload); },
      createPromptRun: async () => ({
        async *stream() {
          yield { type: 'thinking', text: 'Inspecting the project.' };
          yield {
            type: 'tool_call',
            call_id: 'call_lifecycle',
            name: 'read',
            status: 'running',
            args: { path: 'README.md' },
          };
          yield {
            type: 'tool_call',
            call_id: 'call_lifecycle',
            name: 'read',
            status: 'completed',
            result: { text: 'project read' },
          };
          yield {
            type: 'assistant',
            message: { content: [{ type: 'text', text: 'Implementation complete.' }] },
          };
        },
        waitFinalResult: async () => ({
          ok: true,
          finalStatus: 'success',
          finalText: 'Implementation complete.',
            finalTextWitness: {assistantOrdinal: 1, priorNonempty: 0},
        }),
      }),
    });

    await runtime.handlePromptAsync({
      sessionID: 'ses_lifecycle_order',
      directory: '/tmp/project',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        messageID: 'msg_lifecycle_order_user',
        parts: [{ type: 'text', text: 'inspect and finish' }],
      },
    });

    await waitFor(() => events.some((event) => (
      event?.type === 'session.status' && event?.properties?.status?.type === 'idle'
    )));

    const busyIndex = events.findIndex((event) => (
      event?.type === 'session.status' && event?.properties?.status?.type === 'busy'
    ));
    const firstAssistantOutputIndex = events.findIndex((event) => (
      event?.type === 'message.updated' && event?.properties?.info?.role === 'assistant'
    ));
    const terminalInfoIndex = events.findIndex((event) => (
      event?.type === 'message.updated'
        && event?.properties?.info?.role === 'assistant'
        && event?.properties?.info?.finish === 'stop'
    ));
    const finalPartIndex = events.findLastIndex((event) => (
      event?.type === 'message.part.updated'
        && event?.properties?.part?.messageID === 'msg_lifecycle_order_user_assistant'
    ));
    const idleIndex = events.findIndex((event) => (
      event?.type === 'session.status' && event?.properties?.status?.type === 'idle'
    ));

    expect(busyIndex).toBeGreaterThan(-1);
    expect(firstAssistantOutputIndex).toBeGreaterThan(busyIndex);
    expect(finalPartIndex).toBeGreaterThan(firstAssistantOutputIndex);
    expect(terminalInfoIndex).toBeGreaterThan(finalPartIndex);
    expect(idleIndex).toBeGreaterThan(terminalInfoIndex);

    await runtime.dispose();
  });

  test('clears busy with an error and never emits success metadata when final persistence fails', async () => {
    tempDir = makeTempDir('cursor-sdk-final-persist-failure-');
    const events = [];
    let releaseFinalization;
    const finalizationGate = new Promise((resolve) => { releaseFinalization = resolve; });
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: {},
      emitEvent: (payload) => { events.push(payload); },
      logger: { error() {} },
      createPromptRun: async () => ({
        async *stream() {
          yield { type: 'thinking', text: 'Preparing a durable result.' };
          await finalizationGate;
          yield {
            type: 'assistant',
            message: { content: [{ type: 'text', text: 'This must not look successful.' }] },
          };
        },
        waitFinalResult: async () => ({
          ok: true,
          finalStatus: 'success',
          finalText: 'This must not look successful.',
            finalTextWitness: {assistantOrdinal: 1, priorNonempty: 0},
        }),
      }),
    });

    await runtime.handlePromptAsync({
      sessionID: 'ses_final_persist_failure',
      directory: '/tmp/project',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        messageID: 'msg_final_persist_failure_user',
        parts: [{ type: 'text', text: 'finish after the gate' }],
      },
    });

    await waitFor(async () => {
      const records = await runtime.getSessionMessages('ses_final_persist_failure');
      return records.some((record) => record.parts?.some((part) => part.type === 'reasoning'));
    });
    rmSync(tempDir, { recursive: true, force: true });
    writeFileSync(tempDir, 'not-a-directory');
    releaseFinalization();

    await waitFor(() => events.some((event) => (
      event?.type === 'session.error'
        && event?.properties?.error?.name === 'CursorPersistenceError'
    )));
    const successMetadata = events.find((event) => (
      event?.type === 'message.updated' && event?.properties?.info?.finish === 'stop'
    ));
    const idleEvent = events.find((event) => (
      event?.type === 'session.status' && event?.properties?.status?.type === 'idle'
    ));

    expect(successMetadata).toBeUndefined();
    expect(idleEvent).toBeTruthy();
    expect(runtime.getSessionStatus()).toEqual({ ses_final_persist_failure: { type: 'idle' } });

    await runtime.dispose();
  });

  test('non-data image URLs are rejected before calling the Cursor SDK', async () => {
    tempDir = makeTempDir('cursor-sdk-url-image-');
    let promptRunCalled = false;
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: {},
      createPromptRun: async () => {
        promptRunCalled = true;
        throw new Error('should not call Cursor SDK');
      },
    });

    const result = await runtime.handlePromptAsync({
      sessionID: 'ses_url_image',
      directory: '/tmp/project',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        messageID: 'msg_url_image_user',
        parts: [
          { type: 'text', text: 'describe this' },
          {
            type: 'file',
            mime: 'image/png',
            filename: 'remote.png',
            url: 'https://example.com/remote.png',
          },
        ],
      },
    });

    const records = await runtime.getSessionMessages('ses_url_image');
    const assistantText = records
      .find((record) => record.info.role === 'assistant')
      ?.parts
      ?.filter((part) => part.type === 'text')
      .map((part) => part.text)
      .join('\n') || '';

    expect(promptRunCalled).toBe(false);
    expect(result).toEqual({ handled: true, status: 204, body: null });
    expect(assistantText).toContain('Cursor SDK provider sessions support data-backed image attachments only.');
    expect(assistantText).not.toContain('Cursor SDK error: URL images');
  });

  test('non-image attachments still produce the unsupported Cursor attachment message', async () => {
    tempDir = makeTempDir('cursor-sdk-pdf-');
    let promptRunCalled = false;
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: {},
      createPromptRun: async () => {
        promptRunCalled = true;
        throw new Error('should not call Cursor SDK');
      },
    });

    await runtime.handlePromptAsync({
      sessionID: 'ses_pdf_attachment',
      directory: '/tmp/project',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        messageID: 'msg_pdf_attachment_user',
        parts: [
          { type: 'text', text: 'read this' },
          {
            type: 'file',
            mime: 'application/pdf',
            filename: 'document.pdf',
            url: 'data:application/pdf;base64,JVBERi0xLjQ=',
          },
        ],
      },
    });

    const records = await runtime.getSessionMessages('ses_pdf_attachment');
    const assistantText = records
      .find((record) => record.info.role === 'assistant')
      ?.parts
      ?.filter((part) => part.type === 'text')
      .map((part) => part.text)
      .join('\n') || '';

    expect(promptRunCalled).toBe(false);
    expect(assistantText).toContain('Cursor SDK provider sessions support image attachments only.');
    expect(assistantText).toContain('document.pdf (application/pdf)');
  });

  test('reuses one persistent worker across sequential Composer 2.5 prompts', async () => {
    tempDir = makeTempDir('cursor-sdk-persistent-worker-');
    const capture = { calls: [], children: [], commands: [] };
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: { DEVRYAN_RUNTIME: 'desktop' },
      useNodeWorkerForPrompts: true,
      nodeBinary: '/Applications/DevRyan.app/Contents/MacOS/DevRyan',
      workerPath: '/Applications/DevRyan.app/Contents/Resources/app.asar/node_modules/@devryan/cursor-sdk-runtime/node-worker.mjs',
      workerCwd: '/Applications/DevRyan.app/Contents/Resources',
      workerEnv: { ELECTRON_RUN_AS_NODE: '1' },
      ripgrepPath: PACKAGED_RIPGREP_PATH,
      spawnImpl: createFakePersistentWorkerSpawn(capture),
    });

    await runtime.handlePromptAsync({
      sessionID: 'ses_persistent',
      directory: '/tmp/project',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        messageID: 'msg_persistent_1_user',
        parts: [{ type: 'text', text: 'hello one' }],
      },
    });
    await waitFor(async () => {
      const records = await runtime.getSessionMessages('ses_persistent');
      return records.some((record) => record.info?.id === 'msg_persistent_1_user_assistant' && record.info?.finish);
    });

    await runtime.handlePromptAsync({
      sessionID: 'ses_persistent',
      directory: '/tmp/project',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        messageID: 'msg_persistent_2_user',
        parts: [{ type: 'text', text: 'hello two' }],
      },
    });
    await waitFor(async () => {
      const records = await runtime.getSessionMessages('ses_persistent');
      return records.some((record) => record.info?.id === 'msg_persistent_2_user_assistant' && record.info?.finish);
    });

    const promptCommands = capture.commands.filter((entry) => entry.type === 'prompt');
    expect(capture.calls).toHaveLength(1);
    expect(capture.calls[0].args).toEqual([
      '/Applications/DevRyan.app/Contents/Resources/app.asar/node_modules/@devryan/cursor-sdk-runtime/persistent-worker.mjs',
    ]);
    expect(capture.calls[0].options.cwd).toBe('/tmp/project');
    expect(capture.calls[0].options.env.CURSOR_SDK_RIPGREP_PATH).toBe(PACKAGED_RIPGREP_PATH);
    expect(promptCommands).toHaveLength(2);
    expect(promptCommands[0].modelSelection).toEqual({
      id: 'composer-2.5',
      params: [{ id: 'fast', value: 'false' }],
    });
    expect(runtime.getRuntimeStatus()).toMatchObject({
      workerMode: 'persistent-node-worker',
      workerReady: true,
      workerRestarts: 0,
      ripgrepConfigured: true,
      ripgrepSource: 'explicit',
    });

    await runtime.dispose();
    expect(capture.children[0].killed).toBe(true);
  });

  test('isolates persistent Node workers by project directory', async () => {
    tempDir = makeTempDir('cursor-sdk-persistent-directories-');
    const capture = { calls: [], children: [], commands: [] };
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: { DEVRYAN_RUNTIME: 'desktop' },
      useNodeWorkerForPrompts: true,
      spawnImpl: createFakePersistentWorkerSpawn(capture),
    });

    for (const [sessionID, directory] of [
      ['ses_project_a', '/tmp/project-a'],
      ['ses_project_b', '/tmp/project-b'],
    ]) {
      await runtime.handlePromptAsync({
        sessionID,
        directory,
        body: {
          model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
          messageID: `${sessionID}_user`,
          parts: [{ type: 'text', text: 'hello' }],
        },
      });
      await waitFor(async () => {
        const records = await runtime.getSessionMessages(sessionID);
        return records.some((record) => record.info?.id === `${sessionID}_user_assistant` && record.info?.finish);
      });
    }

    expect(capture.calls.map((call) => call.options.cwd)).toEqual([
      '/tmp/project-a',
      '/tmp/project-b',
    ]);

    await runtime.dispose();
    expect(capture.children.every((child) => child.killed)).toBe(true);
  });

  test('caps simultaneous cold persistent workers and falls back to one-shot for the fourth directory', async () => {
    tempDir = makeTempDir('cursor-sdk-persistent-cold-cap-');
    const capture = { calls: [], children: [], commands: [], input: null };
    const persistentSpawn = createFakePersistentWorkerSpawn(capture, { autoReady: false });
    const oneShotSpawn = createFakeWorkerSpawn(capture);
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: { DEVRYAN_RUNTIME: 'desktop' },
      useNodeWorkerForPrompts: true,
      spawnImpl: (command, args, options) => (
        args[0]?.endsWith('persistent-worker.mjs')
          ? persistentSpawn(command, args, options)
          : oneShotSpawn(command, args, options)
      ),
      logger: { warn: () => {}, error: () => {} },
    });

    const starts = Array.from({ length: 4 }, (_, index) => runtime.handlePromptAsync({
      sessionID: `ses_cold_cap_${index}`,
      directory: `/tmp/cold-cap-${index}`,
      body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        messageID: `msg_cold_cap_${index}_user`,
        parts: [{ type: 'text', text: `hello ${index}` }],
      },
    }));

    await waitFor(() => (capture.calls.length === 4 ? true : null));
    expect(capture.calls.filter((call) => call.args[0]?.endsWith('persistent-worker.mjs'))).toHaveLength(3);
    expect(capture.calls.filter((call) => call.args[0]?.endsWith('node-worker.mjs'))).toHaveLength(1);

    for (const child of capture.children) {
      child.emitWorkerEvent({ type: 'ready' });
    }
    await Promise.all(starts);
    await runtime.dispose();
  });

  test('falls back to one-shot when three directory workers all have active prompts', async () => {
    tempDir = makeTempDir('cursor-sdk-persistent-busy-cap-');
    const capture = { calls: [], children: [], commands: [], input: null };
    const persistentSpawn = createFakePersistentWorkerSpawn(capture, { autoRespond: false });
    const oneShotSpawn = createFakeWorkerSpawn(capture);
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: { DEVRYAN_RUNTIME: 'desktop' },
      useNodeWorkerForPrompts: true,
      spawnImpl: (command, args, options) => (
        args[0]?.endsWith('persistent-worker.mjs')
          ? persistentSpawn(command, args, options)
          : oneShotSpawn(command, args, options)
      ),
      logger: { warn: () => {}, error: () => {} },
    });

    for (let index = 0; index < 3; index += 1) {
      await runtime.handlePromptAsync({
        sessionID: `ses_busy_cap_${index}`,
        directory: `/tmp/busy-cap-${index}`,
        body: {
          model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
          messageID: `msg_busy_cap_${index}_user`,
          parts: [{ type: 'text', text: `hello ${index}` }],
        },
      });
    }
    await waitFor(() => (
      capture.commands.filter((command) => command.type === 'prompt').length === 3 ? true : null
    ));

    await runtime.handlePromptAsync({
      sessionID: 'ses_busy_cap_fourth',
      directory: '/tmp/busy-cap-fourth',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        messageID: 'msg_busy_cap_fourth_user',
        parts: [{ type: 'text', text: 'hello fourth' }],
      },
    });

    expect(capture.calls.filter((call) => call.args[0]?.endsWith('persistent-worker.mjs'))).toHaveLength(3);
    expect(capture.calls.filter((call) => call.args[0]?.endsWith('node-worker.mjs'))).toHaveLength(1);
    await runtime.dispose();
  });

  test('does not evict reused workers while prompt admission is still registering requests', async () => {
    tempDir = makeTempDir('cursor-sdk-persistent-admission-cap-');
    const capture = { calls: [], children: [], commands: [] };
    const admissionReleases = new Map();
    let pauseAdmissions = false;
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: { DEVRYAN_RUNTIME: 'desktop' },
      useNodeWorkerForPrompts: true,
      spawnImpl: createFakePersistentWorkerSpawn(capture),
      resolveAgentDefinitions: async ({ directory }) => {
        if (!pauseAdmissions) return null;
        await new Promise((resolve) => {
          admissionReleases.set(directory, resolve);
        });
        return null;
      },
    });
    const directories = ['/tmp/admission-a', '/tmp/admission-b', '/tmp/admission-c'];

    for (const [index, directory] of directories.entries()) {
      await runtime.prewarmSession({
        sessionID: `ses_admission_seed_${index}`,
        directory,
        modelID: 'composer-2.5',
      });
    }
    expect(capture.calls).toHaveLength(3);

    pauseAdmissions = true;
    const admissions = [...directories, '/tmp/admission-fourth'].map((directory, index) => runtime.prewarmSession({
      sessionID: `ses_admission_live_${index}`,
      directory,
      modelID: 'composer-2.5',
    }));
    await waitFor(() => (admissionReleases.size === 4 ? true : null));

    for (const directory of directories) {
      admissionReleases.get(directory)?.();
    }
    for (let index = 0; index < 8; index += 1) {
      await Promise.resolve();
    }
    admissionReleases.get('/tmp/admission-fourth')?.();

    const results = await Promise.all(admissions);
    expect(capture.calls).toHaveLength(3);
    expect(results.slice(0, 3).every((result) => result.ok)).toBe(true);
    expect(results[3]).toMatchObject({
      ok: false,
      error: 'Cursor SDK persistent worker capacity (3) is full.',
    });
    await runtime.dispose();
    expect(capture.children.every((child) => child.killed)).toBe(true);
  });

  test('prewarms a session through the persistent worker prepare command', async () => {
    tempDir = makeTempDir('cursor-sdk-persistent-worker-');
    const capture = { calls: [], children: [], commands: [] };
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: { DEVRYAN_RUNTIME: 'desktop' },
      useNodeWorkerForPrompts: true,
      spawnImpl: createFakePersistentWorkerSpawn(capture),
    });

    const result = await runtime.prewarmSession({
      sessionID: 'ses_prepare',
      directory: '/tmp/project',
      modelID: 'composer-2.5',
      agent: 'builder',
    });

    const prepareCommand = await waitFor(() => capture.commands.find((entry) => entry.type === 'prepare'));
    expect(result).toEqual({
      ok: true,
      agentID: 'agent-prepared',
      cacheHit: false,
    });
    expect(prepareCommand).toMatchObject({
      apiKey: 'cursor-sdk-key',
      sessionID: 'ses_prepare',
      directory: '/tmp/project',
      modelID: 'composer-2.5',
      modelSelection: {
        id: 'composer-2.5',
        params: [{ id: 'fast', value: 'false' }],
      },
    });
    expect(capture.calls).toHaveLength(1);

    await runtime.dispose();
  });

  test('releases persistent worker Agent entries when session state is deleted', async () => {
    tempDir = makeTempDir('cursor-sdk-persistent-release-');
    const capture = { calls: [], children: [], commands: [] };
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: { DEVRYAN_RUNTIME: 'desktop' },
      useNodeWorkerForPrompts: true,
      spawnImpl: createFakePersistentWorkerSpawn(capture),
    });

    await runtime.prewarmSession({
      sessionID: 'ses_release',
      directory: '/tmp/project',
      modelID: 'composer-2.5',
    });
    expect(await runtime.deleteSessionState('ses_release')).toBe(true);

    const releaseCommand = await waitFor(() => (
      capture.commands.find((entry) => entry.type === 'release-session')
    ));
    expect(releaseCommand).toEqual({
      type: 'release-session',
      sessionID: 'ses_release',
    });

    await runtime.dispose();
  });

  test('passes inherited Cursor SDK subagent definitions to persistent prompt workers', async () => {
    tempDir = makeTempDir('cursor-sdk-persistent-worker-');
    const capture = { calls: [], children: [], commands: [] };
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: { DEVRYAN_RUNTIME: 'desktop' },
      useNodeWorkerForPrompts: true,
      spawnImpl: createFakePersistentWorkerSpawn(capture),
      resolveAgentDefinitions: async () => ({
        explorer: {
          description: 'Read-only code explorer',
          prompt: 'Inspect the repository and report findings.',
          model: 'inherit',
        },
      }),
    });

    await runtime.handlePromptAsync({
      sessionID: 'ses_persistent_agents',
      directory: '/tmp/project',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        messageID: 'msg_persistent_agents_user',
        parts: [{ type: 'text', text: 'hello' }],
      },
    });

    const promptCommand = await waitFor(() => capture.commands.find((entry) => entry.type === 'prompt'));

    expect(promptCommand.agents).toEqual({
      explorer: {
        description: 'Read-only code explorer',
        prompt: 'Inspect the repository and report findings.',
        model: 'inherit',
      },
    });

    await runtime.dispose();
  });

  test('passes explicit Cursor SDK subagent models to persistent prompt workers', async () => {
    tempDir = makeTempDir('cursor-sdk-persistent-worker-');
    const capture = { calls: [], children: [], commands: [] };
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: { DEVRYAN_RUNTIME: 'desktop' },
      useNodeWorkerForPrompts: true,
      spawnImpl: createFakePersistentWorkerSpawn(capture),
      resolveAgentDefinitions: async () => ({
        fixer: {
          description: 'Fast implementation specialist',
          prompt: 'Apply the requested fix.',
          model: { id: 'composer-2.5', params: [{ id: 'fast', value: 'false' }] },
        },
      }),
    });

    await runtime.handlePromptAsync({
      sessionID: 'ses_persistent_explicit_agent_model',
      directory: '/tmp/project',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'gpt-5.5' },
        messageID: 'msg_persistent_explicit_agent_model_user',
        parts: [{ type: 'text', text: 'hello' }],
      },
    });

    const promptCommand = await waitFor(() => capture.commands.find((entry) => entry.type === 'prompt'));

    expect(promptCommand.agents).toEqual({
      fixer: {
        description: 'Fast implementation specialist',
        prompt: 'Apply the requested fix.',
        model: { id: 'composer-2.5', params: [{ id: 'fast', value: 'false' }] },
      },
    });

    await runtime.dispose();
  });

  test('routes interleaved persistent worker events by request id', async () => {
    tempDir = makeTempDir('cursor-sdk-persistent-routing-');
    const capture = { calls: [], children: [], commands: [] };
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: { DEVRYAN_RUNTIME: 'desktop' },
      useNodeWorkerForPrompts: true,
      spawnImpl: createFakePersistentWorkerSpawn(capture, { autoRespond: false }),
    });

    await runtime.handlePromptAsync({
      sessionID: 'ses_route_one',
      directory: '/tmp/project',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        messageID: 'msg_route_one_user',
        parts: [{ type: 'text', text: 'one' }],
      },
    });
    await runtime.handlePromptAsync({
      sessionID: 'ses_route_two',
      directory: '/tmp/project',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        messageID: 'msg_route_two_user',
        parts: [{ type: 'text', text: 'two' }],
      },
    });

    const promptCommands = await waitFor(() => (
      capture.commands.filter((entry) => entry.type === 'prompt').length === 2
        ? capture.commands.filter((entry) => entry.type === 'prompt')
        : null
    ));
    const child = capture.children[0];
    child.emitWorkerEvent({
      requestID: promptCommands[1].requestID,
      type: 'message',
      message: {
        type: 'assistant',
        message: { content: [{ type: 'text', text: 'second response' }] },
      },
    });
    child.emitWorkerEvent({ requestID: promptCommands[1].requestID, type: 'done', status: 'finished' });
    child.emitWorkerEvent({
      requestID: promptCommands[0].requestID,
      type: 'message',
      message: {
        type: 'assistant',
        message: { content: [{ type: 'text', text: 'first response' }] },
      },
    });
    child.emitWorkerEvent({ requestID: promptCommands[0].requestID, type: 'done', status: 'finished' });

    const firstRecords = await waitFor(async () => {
      const records = await runtime.getSessionMessages('ses_route_one');
      return records.some((record) => record.info?.role === 'assistant' && record.info?.finish) ? records : null;
    });
    const secondRecords = await waitFor(async () => {
      const records = await runtime.getSessionMessages('ses_route_two');
      return records.some((record) => record.info?.role === 'assistant' && record.info?.finish) ? records : null;
    });

    expect(firstRecords[1].parts.find((part) => part.type === 'text')?.text).toBe('first response');
    expect(secondRecords[1].parts.find((part) => part.type === 'text')?.text).toBe('second response');
    await runtime.dispose();
  });

  test.each(['finished', 'error', 'cancelled'])('settles unreported parent and nested tool results honestly after %s', async (finish) => {
    tempDir = makeTempDir('cursor-sdk-unreported-tools-');
    const capture = { calls: [], children: [], commands: [] };
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir, readAuth: () => ({ 'cursor-acp': { key: 'fixture-key' } }),
      env: { DEVRYAN_RUNTIME: 'desktop' }, useNodeWorkerForPrompts: true,
      spawnImpl: createFakePersistentWorkerSpawn(capture, { autoRespond: false }),
    });
    try {
      await runtime.handlePromptAsync({ sessionID: 'ses_missing_results', directory: '/tmp/project', body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        messageID: 'msg_missing_results', parts: [{ type: 'text', text: 'Inspect and edit the fixture.' }],
      } });
      const prompt = await waitFor(() => capture.commands.find(entry => entry.type === 'prompt'));
      const child = capture.children[0];
      const emitMessage = message => child.emitWorkerEvent({ requestID: prompt.requestID, type: 'message', message });
      emitMessage({ type: 'tool_call', call_id: 'parent_edit', name: 'edit', status: 'running', args: { path: 'fixture.ts' } });
      emitMessage({ type: 'tool_call', call_id: 'parent_task', name: 'task', status: 'running' });
      for (const [call_id, status] of [['known_read', 'completed'], ['missing_shell', 'running']]) {
        emitMessage({ type: 'task_activity', call_id: 'parent_task', update: {
          type: 'tool-call', call_id, name: call_id === 'known_read' ? 'read' : 'shell', status,
          result: 'Retained partial output',
        } });
      }
      const taskStatus = finish === 'finished' ? 'completed' : finish;
      emitMessage({ type: 'tool_call', call_id: 'parent_task', name: 'task', status: taskStatus, result: 'Task ended.' });
      const settledTask = await waitFor(async () => {
        const rows = await runtime.getSessionMessages('ses_missing_results');
        return rows.flatMap(row => row.parts).find(part => part.callID === 'parent_task' && part.state?.status === taskStatus);
      });
      // A delayed start must not reopen the preview of an already settled task.
      emitMessage({ type: 'task_activity', call_id: 'parent_task', update: {
        type: 'tool-call', call_id: 'late_read', name: 'read', status: 'running',
      } });
      emitMessage({ type: 'assistant', message: { content: [{ type: 'text', text: 'Task ended.' }] } });
      child.emitWorkerEvent({ requestID: prompt.requestID, type: 'done', status: finish });
      const records = await waitFor(async () => {
        const rows = await runtime.getSessionMessages('ses_missing_results');
        return rows.some(row => row.info?.role === 'assistant' && row.info?.finish) ? rows : null;
      });
      const expectedStatus = finish === 'cancelled' ? 'cancelled' : 'error';
      const parentEdit = records[1].parts.find(part => part.callID === 'parent_edit');
      expect(parentEdit.state.status).toBe(expectedStatus);
      if (expectedStatus === 'error') expect(parentEdit.state.error).toContain('without reporting a result');
      const initialEntries = settledTask.state.metadata.cursorNativeTask.entries;
      expect(initialEntries[0].state).toMatchObject({ status: 'completed', output: 'Retained partial output' });
      expect(initialEntries[1].state).toMatchObject({ status: expectedStatus, output: 'Retained partial output' });
      const task = records[1].parts.find(part => part.callID === 'parent_task');
      expect(task.state.metadata.cursorNativeTask.entries.at(-1).state.status).toBe(expectedStatus);
      expect(capture.commands.filter(entry => entry.type === 'prompt')).toHaveLength(1);
    } finally {
      await runtime.dispose();
    }
  });

  test('routes persistent-worker Cursor subagent activity into the parent task metadata', async () => {
    tempDir = makeTempDir('cursor-sdk-persistent-task-activity-');
    const capture = { calls: [], children: [], commands: [] };
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: { DEVRYAN_RUNTIME: 'desktop' },
      useNodeWorkerForPrompts: true,
      spawnImpl: createFakePersistentWorkerSpawn(capture, { autoRespond: false }),
    });

    await runtime.handlePromptAsync({
      sessionID: 'ses_persistent_task_activity',
      directory: '/tmp/project',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        messageID: 'msg_persistent_task_activity_user',
        parts: [{ type: 'text', text: 'inspect compatibility' }],
      },
    });

    const promptCommand = await waitFor(() => capture.commands.find((entry) => entry.type === 'prompt'));
    const child = capture.children[0];
    const emitMessage = (message) => child.emitWorkerEvent({
      requestID: promptCommand.requestID,
      type: 'message',
      message,
    });
    emitMessage({
      type: 'tool_call',
      call_id: 'cursor_task_1',
      name: 'task',
      status: 'running',
      args: { description: 'Inspect compatibility', subagentType: { kind: 'explore' } },
    });
    emitMessage({
      type: 'task_activity',
      call_id: 'cursor_task_1',
      model_call_id: 'model_call_1',
      update: { type: 'text-delta', text: 'Inspecting files.' },
    });
    emitMessage({
      type: 'task_activity',
      call_id: 'cursor_task_1',
      model_call_id: 'model_call_1',
      update: {
        type: 'tool-call',
        call_id: 'nested_read_1',
        name: 'read',
        status: 'completed',
        args: { path: 'package.json' },
      },
    });
    emitMessage({
      type: 'tool_call',
      call_id: 'cursor_task_1',
      name: 'task',
      status: 'completed',
      result: 'Done',
    });
    child.emitWorkerEvent({ requestID: promptCommand.requestID, type: 'done', status: 'finished' });

    const records = await waitFor(async () => {
      const next = await runtime.getSessionMessages('ses_persistent_task_activity');
      return next.some((record) => record.info?.role === 'assistant' && record.info?.finish) ? next : null;
    });
    const taskPart = records[1].parts.find((part) => part.type === 'tool' && part.tool === 'task');
    expect(taskPart?.state?.metadata?.cursorNativeTask).toMatchObject({
      schemaVersion: 1,
      source: 'cursor-native',
      parentCallId: 'cursor_task_1',
      modelCallId: 'model_call_1',
      text: 'Inspecting files.',
      entries: [{
        id: 'nested_read_1',
        tool: 'read',
        state: { status: 'completed', input: { path: 'package.json' } },
      }],
    });
    await runtime.dispose();
  });

  for (const persistent of [false, true]) test(`preserves private native edit receipts through the ${persistent ? 'persistent' : 'one-shot'} worker transport`, async () => {
    tempDir = makeTempDir('cursor-sdk-worker-receipts-');
    const diff = '--- a/file.txt\n+++ b/file.txt\n@@ -1 +1 @@\n-old\n+' + 'x'.repeat(5000) + '\n';
    const messages = [
      { type: 'tool_call', name: 'task', call_id: 'task_1', status: 'running' },
      ...Array.from({ length: 28 }, (_, i) => normalizeInteractionUpdateToSdkMessage({ type: 'tool-call-delta', callId: 'task_1',
        taskUpdate: { type: 'tool-call-completed', callId: `nested_${i}`, toolCall: { type: 'edit', args: { path: 'file.txt' },
          result: { status: 'success', value: { diffString: diff } } } } })),
      { type: 'tool_call', name: 'task', call_id: 'task_1', status: 'completed' },
      { type: 'assistant', message: { content: [{ type: 'text', text: 'Finished.' }] } },
    ];
    const capture = { calls: [], children: [], commands: [], messages };
    const receipts = [];
    const runtime = createCursorSdkRuntime({ storageDir: tempDir, env: {}, getWorkspaceDiff: async () => '',
      readAuth: () => ({ 'cursor-acp': { key: 'fixture-key' } }), useNodeWorkerForPrompts: true,
      usePersistentWorkerForPrompts: persistent,
      spawnImpl: persistent ? createFakePersistentWorkerSpawn(capture, { autoRespond: false }) : createFakeWorkerSpawn(capture),
      onSessionChangeExecution: async (input) => { receipts.push(input); return { acknowledged: true }; },
    });
    try {
      await runtime.handlePromptAsync({ sessionID: 'ses_worker', directory: tempDir, body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' }, messageID: 'msg_worker_user', parts: [{ type: 'text', text: 'Edit files.' }],
      } });
      if (persistent) {
        const command = await waitFor(() => capture.commands.find((entry) => entry.type === 'prompt'), 5000);
        for (const message of messages) capture.children[0].emitWorkerEvent({ requestID: command.requestID, type: 'message', message });
        capture.children[0].emitWorkerEvent({ requestID: command.requestID, type: 'done', status: 'finished' });
      }
      await waitFor(() => runtime.getSessionStatus().ses_worker?.type === 'idle', 5000);
      expect(await runtime.reconcileSessionChanges({ sessionID: 'ses_worker', directory: tempDir })).toEqual({ pending: false, reasons: [] });
      const edits = receipts.filter((value) => value.parentCallID);
      expect(edits).toHaveLength(28);
      expect(edits.every((value) => value.metadata.diff === diff && value.parentCallID === 'task_1')).toBe(true);
      const records = await runtime.getSessionMessages('ses_worker');
      expect(records.find((record) => record.info.role === 'assistant').parts.find((part) => part.tool === 'task').state.metadata.cursorNativeTask.entries).toHaveLength(24);
      expect(JSON.stringify(records)).not.toContain(diff);
    } finally { await runtime.dispose(); }
  }, 15_000);

  test('sends persistent worker cancel commands for active prompts', async () => {
    tempDir = makeTempDir('cursor-sdk-persistent-cancel-');
    const capture = { calls: [], children: [], commands: [] };
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: { DEVRYAN_RUNTIME: 'desktop' },
      useNodeWorkerForPrompts: true,
      spawnImpl: createFakePersistentWorkerSpawn(capture, { autoRespond: false }),
    });

    await runtime.handlePromptAsync({
      sessionID: 'ses_cancel',
      directory: '/tmp/project',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        messageID: 'msg_cancel_user',
        parts: [{ type: 'text', text: 'cancel me' }],
      },
    });

    const promptCommand = await waitFor(() => capture.commands.find((entry) => entry.type === 'prompt'));
    await runtime.abortSession('ses_cancel');

    const cancelCommand = capture.commands.find((entry) => entry.type === 'cancel');
    expect(cancelCommand).toEqual({
      type: 'cancel',
      requestID: promptCommand.requestID,
    });
    await runtime.dispose();
  });

  describe('overlapping persistent workers', () => {
    // Every worker event below is emitted by the test, so the order is fixed.
    const setupOverlap = ({ createOneShotSpawn = createFakeWorkerSpawn, ...options } = {}) => {
      tempDir = makeTempDir('cursor-sdk-persistent-overlap-');
      const capture = { calls: [], children: [], commands: [] };
      const persistentSpawn = createFakePersistentWorkerSpawn(capture, { autoReady: false, autoRespond: false });
      const oneShot = { calls: [] };
      const runtime = createCursorSdkRuntime({
        storageDir: tempDir,
        readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
        env: { DEVRYAN_RUNTIME: 'desktop' },
        useNodeWorkerForPrompts: true,
        spawnImpl: (command, args, spawnOptions) => (args[0]?.endsWith('persistent-worker.mjs')
          ? persistentSpawn(command, args, spawnOptions)
          : createOneShotSpawn(oneShot)(command, args, spawnOptions)),
        logger: { warn: () => {}, error: () => {} },
        ...options,
      });
      const sends = new Map();
      // A send settles only once its worker is ready, so tests do not await it here.
      const send = (name) => sends.set(name, runtime.handlePromptAsync({
        sessionID: `ses_${name}`,
        directory: '/tmp/project',
        body: {
          model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
          messageID: `msg_${name}`,
          parts: [{ type: 'text', text: name }],
        },
      }));
      const promptFor = (name) => waitFor(() => capture.commands
        .find((entry) => entry.type === 'prompt' && entry.sessionID === `ses_${name}`));
      const finished = async (name) => {
        await sends.get(name);
        return waitFor(async () => (await runtime.getSessionMessages(`ses_${name}`))
          .find((record) => record.info?.role === 'assistant' && record.info?.finish));
      };
      const child = (index) => waitFor(() => capture.children[index]);
      const ready = (worker) => worker.emitWorkerEvent({ type: 'ready' });
      const complete = (worker, requestID, text) => {
        worker.emitWorkerEvent({ requestID, type: 'message', message: { type: 'assistant', message: { content: [{ type: 'text', text }] } } });
        worker.emitWorkerEvent({ requestID, type: 'final-result', result: { ok: true, finalStatus: 'success' } });
        worker.emitWorkerEvent({ requestID, type: 'done', status: 'finished' });
      };
      const close = (worker, code = 1) => {
        worker.stdout.push(null);
        worker.emit('close', code, null);
      };
      return { capture, oneShot, runtime, send, promptFor, finished, child, ready, complete, close };
    };

    for (const stage of ['starting', 'serving']) test(`the old worker's late close leaves the ${stage} new worker and its request alone`, async () => {
      const { capture, oneShot, runtime, send, promptFor, finished, child, ready, complete, close } = setupOverlap();
      send('old');
      const oldWorker = await child(0);
      ready(oldWorker);
      await promptFor('old');
      const oldStderr = new Promise((resolve) => oldWorker.stderr.once('data', resolve));
      oldWorker.stderr.push('old worker detail');
      await oldStderr;

      oldWorker.exitCode = 1;
      send('new');
      const newWorker = await child(1);
      if (stage === 'serving') {
        ready(newWorker);
        await promptFor('new');
      }
      close(oldWorker);
      const oldAssistant = await finished('old');
      expect(oldAssistant.info.finish).toBe('error');
      expect(runtime.getRuntimeStatus()).toMatchObject({
        workerReady: stage === 'serving',
        workerRestarts: 1,
        lastWorkerTiming: { exitAt: null, exitCode: null },
        lastError: 'Cursor SDK persistent worker exited with code 1: old worker detail',
      });

      if (stage === 'starting') ready(newWorker);
      complete(newWorker, (await promptFor('new')).requestID, 'from the new worker');
      const newAssistant = await finished('new');
      expect(newAssistant.info.finish).toBe('stop');
      expect(newAssistant.parts.find((part) => part.type === 'text')?.text).toBe('from the new worker');
      expect(capture.children).toHaveLength(2);
      expect(oneShot.calls).toHaveLength(0);
    });

    test('a request that fails while its worker exits starts no worker to receive its cancel', async () => {
      const { capture, runtime, send, promptFor, finished, child, ready, close } = setupOverlap();
      send('old');
      const worker = await child(0);
      ready(worker);
      const { requestID } = await promptFor('old');
      worker.emitWorkerEvent({ requestID, type: 'error', error: 'output overflow', code: 'CURSOR_STREAM_QUEUE_OVERFLOW' });
      worker.exitCode = 1;
      expect((await finished('old')).info.finish).toBe('error');
      expect(capture.children).toHaveLength(1);
      close(worker);
      expect(runtime.getRuntimeStatus().workerRestarts).toBe(1);
      expect(capture.commands.filter((entry) => entry.type === 'cancel')).toHaveLength(0);
    });

    test('aborting a request whose worker exited does not cancel through the next worker', async () => {
      const { capture, runtime, send, promptFor, finished, child, ready, complete, close } = setupOverlap();
      send('old');
      const oldWorker = await child(0);
      ready(oldWorker);
      await promptFor('old');
      oldWorker.exitCode = 1;
      send('new');
      const newWorker = await child(1);
      ready(newWorker);
      const { requestID } = await promptFor('new');
      await runtime.abortSession('ses_old');
      close(oldWorker);
      expect(capture.commands.filter((entry) => entry.type === 'cancel')).toHaveLength(0);
      complete(newWorker, requestID, 'unaffected');
      expect((await finished('new')).info.finish).toBe('stop');
    });

    test('a worker nobody waits for fails only the request sent to it', async () => {
      const context = setupOverlap({
        // The mark falls between the ready check and the prompt command.
        recordTimingMark: ({ mark }) => { if (mark === 'cursor_worker_ready') context.capture.children[0].exitCode = 1; },
      });
      const { capture, send, promptFor, finished, child, ready, close } = context;
      send('old');
      ready(await child(0));
      await promptFor('old');
      expect(capture.children).toHaveLength(2);
      capture.children[1].exitCode = 1;
      close(capture.children[1]);
      expect((await finished('old')).info.finish).toBe('error');
      close(capture.children[0]);
    });

    test('a worker whose output ends before it is ready still releases its waiting prompt', async () => {
      const { oneShot, send, finished, child } = setupOverlap();
      send('old');
      const worker = await child(0);
      const outputClosed = new Promise((resolve) => worker.stdout.once('close', resolve));
      worker.exitCode = 1;
      worker.stdout.push(null);
      await outputClosed;
      // The reader has observed the end of output before the process closes.
      await new Promise((resolve) => setImmediate(resolve));
      worker.emit('close', 1, null);
      expect((await finished('old')).info.finish).toBe('stop');
      expect(oneShot.calls).toHaveLength(1);
    });

    test('a broken command pipe is settled by the worker exit', async () => {
      const { send, promptFor, finished, child, ready, close } = setupOverlap();
      send('old');
      const worker = await child(0);
      ready(worker);
      await promptFor('old');
      const pipeClosed = new Promise((resolve) => worker.stdin.once('close', resolve));
      worker.stdin.destroy(Object.assign(new Error('write EPIPE'), { code: 'EPIPE' }));
      await pipeClosed;
      worker.exitCode = 1;
      close(worker);
      expect((await finished('old')).info.finish).toBe('error');
    });

    test('a closing worker gets no new prompt, keeps its active run and is ended by dispose', async () => {
      const { capture, oneShot, runtime, send, promptFor, finished, child, ready, complete } = setupOverlap();
      send('failed');
      const closing = await child(0);
      ready(closing);
      const { requestID } = await promptFor('failed');
      send('sibling');
      const sibling = await promptFor('sibling');
      send('held');
      await promptFor('held');
      closing.emitWorkerEvent({ type: 'closing' });
      closing.emitWorkerEvent({ requestID, type: 'error', error: 'output overflow', code: 'CURSOR_STREAM_QUEUE_OVERFLOW' });
      expect((await finished('failed')).info.finish).toBe('error');

      send('new');
      const replacement = await child(1);
      ready(replacement);
      complete(replacement, (await promptFor('new')).requestID, 'from the replacement');
      expect((await finished('new')).parts.find((part) => part.type === 'text')?.text).toBe('from the replacement');
      complete(closing, sibling.requestID, 'from the closing worker');
      const siblingAssistant = await finished('sibling');
      expect(siblingAssistant.info.finish).toBe('stop');
      expect(siblingAssistant.parts.find((part) => part.type === 'text')?.text).toBe('from the closing worker');

      expect(closing.killed).toBe(false);
      expect(capture.commands.filter((entry) => entry.type === 'prompt').map((entry) => entry.sessionID))
        .toEqual(['ses_failed', 'ses_sibling', 'ses_held', 'ses_new']);
      await runtime.dispose();
      expect(capture.children.map((worker) => worker.killed)).toEqual([true, true]);
      expect((await finished('held')).info.finish).toBe('error');
      expect(oneShot.calls).toHaveLength(0);
    });

    for (const settledBy of ['refusal', 'close']) test(`a prompt a closing worker did not run settles once by its ${settledBy}`, async () => {
      const { capture, oneShot, send, promptFor, finished, child, ready, close } = setupOverlap();
      send('late');
      const worker = await child(0);
      ready(worker);
      const { requestID } = await promptFor('late');
      worker.emitWorkerEvent({ type: 'closing' });
      if (settledBy === 'refusal') worker.emitWorkerEvent({ requestID, type: 'error', error: 'closing', code: 'CURSOR_STREAM_DRAIN_FAILED' });
      else { worker.exitCode = 1; close(worker); }
      const assistant = await finished('late');
      expect(assistant.info.finish).toBe('error');
      expect(assistant.info.error).toEqual({
        name: 'CursorStreamPartialError', message: 'Cursor stream incomplete (CURSOR_STREAM_DRAIN_FAILED).',
      });
      if (settledBy === 'refusal') { worker.exitCode = 1; close(worker); }
      expect(await finished('late')).toEqual(assistant);
      expect(capture.commands.filter((entry) => entry.type === 'prompt')).toHaveLength(1);
      expect(capture.children).toHaveLength(1);
      expect(oneShot.calls).toHaveLength(0);
    });

    test('a malformed line ends the worker and fails every run it had', async () => {
      const { capture, runtime, send, promptFor, finished, child, ready } = setupOverlap();
      send('first');
      const worker = await child(0);
      ready(worker);
      await promptFor('first');
      send('second');
      await promptFor('second');
      worker.stdout.push('not a protocol line\n');
      for (const name of ['first', 'second']) {
        expect((await finished(name)).info.error).toEqual({
          name: 'CursorStreamPartialError', message: 'Cursor stream incomplete (CURSOR_STREAM_DRAIN_FAILED).',
        });
      }
      expect(worker.killed).toBe(true);
      expect(capture.children).toHaveLength(1);
      expect(runtime.getRuntimeStatus().workerRestarts).toBe(1);
    });

    test('a prompt waiting for its worker is not run after dispose', async () => {
      const { oneShot, runtime, send, finished, child } = setupOverlap();
      send('old');
      await child(0);
      await runtime.dispose();
      expect((await finished('old')).info.finish).toBe('error');
      expect(oneShot.calls).toHaveLength(0);
    });

    test('a prompt waiting for a replaced worker is not run after dispose either', async () => {
      const { oneShot, runtime, send, finished, child, close } = setupOverlap();
      send('old');
      const oldWorker = await child(0);
      oldWorker.exitCode = 1;
      send('new');
      await child(1);
      const disposed = runtime.dispose();
      close(oldWorker);
      await disposed;
      expect((await finished('old')).info.finish).toBe('error');
      expect((await finished('new')).info.finish).toBe('error');
      expect(oneShot.calls).toHaveLength(0);
    });

    test('a title waiting for its worker is not generated after dispose', async () => {
      const { oneShot, runtime, child } = setupOverlap({ createOneShotSpawn: createFakeTitleWorkerSpawn });
      const outcome = runtime.generateTitle({ text: 'Name this', directory: '/tmp/project' })
        .then((title) => ({ title }), (error) => ({ code: error.code }));
      await child(0);
      await runtime.dispose();
      expect(await outcome).toEqual({ code: 'CURSOR_PERSISTENT_WORKER_DISPOSED' });
      expect(oneShot.calls).toHaveLength(0);
    });

    test('a title request whose worker dies settles through the one-shot worker', async () => {
      const { capture, oneShot, runtime, child, ready, close } = setupOverlap({ createOneShotSpawn: createFakeTitleWorkerSpawn });
      const title = runtime.generateTitle({ text: 'Name this', directory: '/tmp/project' });
      const worker = await child(0);
      ready(worker);
      await waitFor(() => capture.commands.find((entry) => entry.type === 'title'));
      worker.exitCode = 1;
      close(worker);
      expect(await title).toBe('Worker Generated Title');
      expect(oneShot.calls).toHaveLength(1);
    });

    test('a prepare request whose worker dies settles with the exit error', async () => {
      const { capture, runtime, child, ready, close } = setupOverlap();
      const prepared = runtime.prewarmSession({
        sessionID: 'ses_prepare', directory: '/tmp/project', modelID: 'composer-2.5', agent: 'builder',
      });
      const worker = await child(0);
      ready(worker);
      await waitFor(() => capture.commands.find((entry) => entry.type === 'prepare'));
      worker.exitCode = 1;
      close(worker);
      expect(await prepared).toMatchObject({ ok: false, error: 'Cursor SDK persistent worker exited with code 1.' });
    });

    test('a worker killed by a signal is replaced before its close event', async () => {
      const { send, promptFor, finished, child, ready, complete, close } = setupOverlap();
      send('old');
      const oldWorker = await child(0);
      ready(oldWorker);
      await promptFor('old');
      // Node leaves exitCode null when a signal ended the process.
      oldWorker.signalCode = 'SIGKILL';
      send('new');
      const newWorker = await child(1);
      ready(newWorker);
      complete(newWorker, (await promptFor('new')).requestID, 'replaced');
      expect((await finished('new')).info.finish).toBe('stop');
      close(oldWorker, null);
      expect((await finished('old')).info.finish).toBe('error');
    });

    test("an old worker's late ready does not mark the new worker ready", async () => {
      const { runtime, send, promptFor, finished, child, ready, complete, close } = setupOverlap();
      send('old');
      const oldWorker = await child(0);
      oldWorker.exitCode = 1;
      send('new');
      const newWorker = await child(1);
      ready(oldWorker);
      // The late ready releases the old waiter, whose prompt goes to the new worker.
      const { requestID } = await promptFor('old');
      expect(runtime.getRuntimeStatus().workerReady).toBe(false);
      ready(newWorker);
      complete(newWorker, requestID, 'old');
      complete(newWorker, (await promptFor('new')).requestID, 'new');
      expect((await finished('old')).info.finish).toBe('stop');
      expect((await finished('new')).info.finish).toBe('stop');
      close(oldWorker);
    });
  });

  test('abortSession frees the session immediately even when the underlying cancel never settles', async () => {
    tempDir = makeTempDir('cursor-sdk-abort-nonblock-');
    const events = [];
    let cancelInvoked = false;
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: {},
      emitEvent: (payload) => { events.push(payload); },
      // A run whose stream blocks forever and whose cancel never resolves. The
      // pre-fix abortSession awaited cancel and would hang here, wedging the
      // session so a follow-up model switch / prompt froze.
      createPromptRun: async () => ({
        async *stream() { await new Promise(() => {}); },
        cancel() { cancelInvoked = true; return new Promise(() => {}); },
      }),
    });

    await runtime.handlePromptAsync({
      sessionID: 'ses_hang',
      directory: '/tmp/project',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        messageID: 'msg_hang_user',
        parts: [{ type: 'text', text: 'stop me midway' }],
      },
    });

    await waitFor(() => (runtime.getRuntimeStatus().activeRuns === 1 ? true : null));

    // Must resolve promptly — the test times out against the pre-fix code.
    const aborted = await runtime.abortSession('ses_hang');

    expect(aborted).toBe(true);
    expect(cancelInvoked).toBe(true);
    expect(runtime.getRuntimeStatus().activeRuns).toBe(0);
    const idleEvent = events.find(
      (event) => event?.type === 'session.status'
        && event?.properties?.sessionID === 'ses_hang'
        && event?.properties?.status?.type === 'idle',
    );
    expect(idleEvent).toBeTruthy();
    await runtime.dispose();
  });

  test('abortSession preserves provider-native task output and stops consuming cancel-tail events', async () => {
    tempDir = makeTempDir('cursor-sdk-abort-partial-task-');
    const events = [];
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: {},
      emitEvent: (payload) => { events.push(payload); },
      createPromptRun: async () => ({
        async *stream() {
          yield {
            type: 'tool_call',
            call_id: 'call_abort_partial_task',
            name: 'task',
            status: 'running',
            args: { subagent_type: 'explorer', description: 'Inspect before abort' },
            result: { partialSummary: 'Useful task output before abort' },
          };
          await new Promise(() => {});
        },
        cancel: async () => {},
      }),
    });

    await runtime.handlePromptAsync({
      sessionID: 'ses_abort_partial_task',
      directory: '/tmp/project',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        messageID: 'msg_abort_partial_task_user',
        parts: [{ type: 'text', text: 'inspect and report' }],
      },
    });

    await waitFor(async () => {
      const records = await runtime.getSessionMessages('ses_abort_partial_task');
      const task = records.flatMap((record) => record.parts || []).find((part) => part.tool === 'task');
      return task?.state?.output?.includes('Useful task output before abort') ? true : null;
    });
    expect(await runtime.abortSession('ses_abort_partial_task')).toBe(true);

    const records = await waitFor(async () => {
      const next = await runtime.getSessionMessages('ses_abort_partial_task');
      return next.some((record) => record.info?.role === 'assistant' && record.info?.finish) ? next : null;
    });
    const assistant = records.find((record) => record.info?.role === 'assistant');
    const task = assistant?.parts?.find((part) => part.tool === 'task');
    // Finalization publishes the cancelled assistant message and then idle,
    // possibly after the persisted record is readable; nothing (no cancel-tail
    // event) may arrive after that.
    await waitFor(async () => {
      const finished = events.findIndex((event) => event.type === 'message.updated' && event.properties?.info?.finish === 'cancelled');
      return finished >= 0 && events.slice(finished + 1).some((event) => event.type === 'session.status'
        && event.properties?.status?.type === 'idle') ? true : null;
    });
    const eventCountAfterFinalization = events.length;
    await new Promise((resolve) => setTimeout(resolve, 25));

    expect(assistant?.info.finish).toBe('cancelled');
    expect(task?.state?.status).toBe('cancelled');
    expect(task?.state?.output).toContain('Useful task output before abort');
    expect(task?.state?.error).toBeUndefined();
    expect(runtime.getRuntimeStatus().activeRuns).toBe(0);
    expect(events).toHaveLength(eventCountAfterFinalization);

    await runtime.dispose();
  });

  test('a new prompt supersedes and cancels a prior active run for the same session', async () => {
    tempDir = makeTempDir('cursor-sdk-supersede-');
    const created = [];
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: {},
      emitEvent: () => {},
      createPromptRun: async () => {
        const run = {
          cancelCalled: false,
          async *stream() { await new Promise(() => {}); },
          cancel() { this.cancelCalled = true; return Promise.resolve(); },
        };
        created.push(run);
        return run;
      },
    });

    const send = (text, messageID) => runtime.handlePromptAsync({
      sessionID: 'ses_supersede',
      directory: '/tmp/project',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        messageID,
        parts: [{ type: 'text', text }],
      },
    });

    await send('first', 'msg_one');
    await waitFor(() => (created.length === 1 ? true : null));
    await send('second', 'msg_two');
    await waitFor(() => (created.length === 2 ? true : null));

    // The superseded run was cancelled, and only the new run remains active.
    expect(created[0].cancelCalled).toBe(true);
    expect(runtime.getRuntimeStatus().activeRuns).toBe(1);
    await runtime.dispose();
  });

  test('falls back to the one-shot worker when persistent worker startup fails before prompt submission', async () => {
    tempDir = makeTempDir('cursor-sdk-persistent-fallback-');
    const capture = { calls: [], input: null };
    const spawnImpl = (command, args, options) => {
      if (capture.calls.length === 0) {
        const child = new EventEmitter();
        capture.calls.push({ command, args, options });
        child.exitCode = null;
        child.killed = false;
        child.stdout = new Readable({ read() {} });
        child.stderr = new Readable({ read() {} });
        child.stdin = new Writable({
          write(_chunk, _encoding, callback) {
            callback();
          },
        });
        child.kill = (signal) => {
          child.killed = true;
          child.exitCode = signal === 'SIGKILL' ? 137 : 130;
          queueMicrotask(() => child.emit('close', child.exitCode, signal));
          return true;
        };
        queueMicrotask(() => {
          child.emit('error', new Error('persistent worker failed before ready'));
          child.exitCode = 1;
          child.stdout.push(null);
          child.emit('close', 1, null);
        });
        return child;
      }
      return createFakeWorkerSpawn(capture)(command, args, options);
    };
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: { DEVRYAN_RUNTIME: 'desktop' },
      useNodeWorkerForPrompts: true,
      nodeBinary: '/Applications/DevRyan.app/Contents/MacOS/DevRyan',
      workerPath: '/Applications/DevRyan.app/Contents/Resources/app.asar/node_modules/@devryan/cursor-sdk-runtime/node-worker.mjs',
      workerCwd: '/Applications/DevRyan.app/Contents/Resources',
      workerEnv: { ELECTRON_RUN_AS_NODE: '1' },
      ripgrepPath: PACKAGED_RIPGREP_PATH,
      spawnImpl,
      logger: { warn: () => {}, error: () => {} },
    });

    await runtime.handlePromptAsync({
      sessionID: 'ses_fallback',
      directory: '/tmp/project',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        messageID: 'msg_fallback_user',
        parts: [{ type: 'text', text: 'hello' }],
      },
    });

    const records = await waitFor(async () => {
      const current = await runtime.getSessionMessages('ses_fallback');
      return current.some((record) => record.info?.role === 'assistant' && record.info?.finish)
        ? current
        : null;
    });

    expect(capture.calls).toHaveLength(2);
    expect(capture.calls[0].args).toEqual([
      '/Applications/DevRyan.app/Contents/Resources/app.asar/node_modules/@devryan/cursor-sdk-runtime/persistent-worker.mjs',
    ]);
    expect(capture.calls[1].args).toEqual([
      '/Applications/DevRyan.app/Contents/Resources/app.asar/node_modules/@devryan/cursor-sdk-runtime/node-worker.mjs',
    ]);
    expect(capture.calls[0].options.env.CURSOR_SDK_RIPGREP_PATH).toBe(PACKAGED_RIPGREP_PATH);
    expect(capture.calls[1].options.env.CURSOR_SDK_RIPGREP_PATH).toBe(PACKAGED_RIPGREP_PATH);
    expect(records[1].parts.find((part) => part.type === 'text')?.text).toBe('worker ok');
    await runtime.dispose();
  });

  test('passes question MCP configuration through one-shot worker commands', async () => {
    tempDir = makeTempDir('cursor-sdk-question-one-shot-');
    const capture = { calls: [], input: null };
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: { DEVRYAN_RUNTIME: 'desktop' },
      useNodeWorkerForPrompts: true,
      usePersistentWorkerForPrompts: false,
      spawnImpl: createFakeWorkerSpawn(capture),
      questionRuntime: {
        getMcpServerConfig: async () => ({
          identity: 'question-identity',
          mcpServers: {
            devryan_question: {
              type: 'http',
              url: 'http://127.0.0.1:43123/mcp/scope',
              headers: { Authorization: 'Bearer worker-secret' },
            },
          },
        }),
        listPendingQuestions: () => [],
        replyToQuestion: async () => false,
        rejectQuestion: async () => false,
        cancelSession: () => 0,
        revokeSessionScope: () => true,
        deleteSession: async () => false,
        dispose: async () => {},
      },
    });

    await runtime.handlePromptAsync({
      sessionID: 'ses_question_worker',
      directory: '/tmp/project',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        agent: 'Builder',
        messageID: 'msg_question_worker',
        parts: [{ type: 'text', text: 'ask when ambiguous' }],
      },
    });

    await waitFor(() => capture.input);
    expect(capture.input.mcpServerIdentity).toBe('question-identity');
    expect(capture.input.mcpServers.devryan_question.headers.Authorization).toBe('Bearer worker-secret');
    await runtime.dispose();
  });

  test('passes question MCP configuration through persistent prompt and prewarm commands', async () => {
    tempDir = makeTempDir('cursor-sdk-question-persistent-');
    const capture = { calls: [], children: [], commands: [] };
    const runtime = createCursorSdkRuntime({
      storageDir: tempDir,
      readAuth: () => ({ 'cursor-acp': { key: 'cursor-sdk-key' } }),
      env: { DEVRYAN_RUNTIME: 'desktop' },
      useNodeWorkerForPrompts: true,
      spawnImpl: createFakePersistentWorkerSpawn(capture),
      questionRuntime: {
        getMcpServerConfig: async () => ({
          identity: 'persistent-question-identity',
          mcpServers: {
            devryan_question: {
              type: 'http',
              url: 'http://127.0.0.1:43123/mcp/scope',
              headers: { Authorization: 'Bearer persistent-secret' },
            },
          },
        }),
        listPendingQuestions: () => [],
        replyToQuestion: async () => false,
        rejectQuestion: async () => false,
        cancelSession: () => 0,
        revokeSessionScope: () => true,
        deleteSession: async () => false,
        dispose: async () => {},
      },
    });

    await runtime.prewarmSession({
      sessionID: 'ses_question_prewarm',
      directory: '/tmp/project',
      modelID: 'composer-2.5',
      agent: 'Orchestrator',
    });
    await runtime.handlePromptAsync({
      sessionID: 'ses_question_prompt',
      directory: '/tmp/project',
      body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' },
        agent: 'Builder',
        messageID: 'msg_question_prompt',
        parts: [{ type: 'text', text: 'ask when ambiguous' }],
      },
    });

    const prepare = await waitFor(() => capture.commands.find((entry) => entry.type === 'prepare'));
    const prompt = await waitFor(() => capture.commands.find((entry) => entry.type === 'prompt'));
    for (const command of [prepare, prompt]) {
      expect(command.mcpServerIdentity).toBe('persistent-question-identity');
      expect(command.mcpServers.devryan_question.headers.Authorization).toBe('Bearer persistent-secret');
    }
    await runtime.dispose();
  });
  test('freezes Cursor worker input before owned preparation and checks the remapped payload before spawn', async () => {
    tempDir = makeTempDir('cursor-sdk-frozen-');
    const capture = { calls: [], input: null };
    const definitions = { Helper: { description: 'fixture', prompt: 'original', model: 'inherit' } };
    let preflight;
    const runtime = createCursorSdkRuntime({ storageDir: tempDir, env: {},
      readAuth: () => ({ 'cursor-acp': { key: 'fixture-key' } }), getWorkspaceDiff: async () => '',
      resolveAgentDefinitions: async () => definitions,
      executionAdapter: { beforePrompt: async () => null,
        start: async ({ command, args, input, inputForLease }) => {
          preflight = JSON.parse(input); definitions.Helper.prompt = 'changed during preparation';
          await Promise.resolve();
          const lease = { workingDirectory: '/private/fixture' }, workerInput = inputForLease(lease);
          return { lease, workerInput, child: createFakeWorkerSpawn(capture)(command, args, { cwd: tempDir }), result: Promise.resolve({}), cancel() {} };
        } },
    });
    try {
      await runtime.handlePromptAsync({ sessionID: 'ses_frozen', directory: tempDir, body: {
        model: { providerID: 'cursor-acp', modelID: 'composer-2.5' }, messageID: 'msg_frozen', parts: [{ type: 'text', text: 'fixture task' }],
      } });
      await waitFor(() => capture.input, 5000);
      expect(preflight.agents.Helper.prompt).toBe('original');
      expect(capture.input.agents.Helper.prompt).toBe('original'); expect(capture.input.directory).toBe('/private/fixture');
      await waitFor(() => runtime.getSessionStatus().ses_frozen?.type === 'idle', 5000);
    } finally { await runtime.dispose(); }
  });

  test('Cursor rejects oversized history before admission and oversized final input before spawn', async () => {
    for (const stage of ['preflight', 'final']) {
      tempDir = makeTempDir('cursor-sdk-bound-');
      let admissions = 0, spawns = 0;
      const events = [];
      const runtime = createCursorSdkRuntime({ storageDir: tempDir, env: {},
        readAuth: () => ({ 'cursor-acp': { key: 'fixture-key' } }), getWorkspaceDiff: async () => '', emitEvent: event => events.push(event),
        executionAdapter: { beforePrompt: async () => null,
          start: async ({ inputForLease }) => {
            admissions++;
            inputForLease({ workingDirectory: 'x'.repeat(16 * 1024 * 1024) });
            spawns++; throw new Error('must not spawn');
          } },
      });
      try {
        await runtime.handlePromptAsync({ sessionID: `ses_${stage}`, directory: tempDir, body: {
          model: { providerID: 'cursor-acp', modelID: 'composer-2.5' }, messageID: `msg_${stage}`,
          parts: [{ type: 'text', text: stage === 'preflight' ? '🙂'.repeat(4 * 1024 * 1024) : 'small' }],
        } });
        await waitFor(() => events.some(event => JSON.stringify(event).includes('payload_too_large')), 10000);
        expect(admissions).toBe(stage === 'preflight' ? 0 : 1); expect(spawns).toBe(0);
      } finally { await runtime.dispose(); }
    }
  });

});
