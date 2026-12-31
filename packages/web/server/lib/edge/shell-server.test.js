// The server's end of the shell channel (shell-link.js) and what it carries
// (shell-server.js), against a scripted relay on `k.sock`: every callback the
// application may be given, every call on its handle, and an app that goes.
// The relay itself is crates/edge/tests/relay.rs; the whole path through the
// real edge is app-shell-application.test.js.
import net from 'node:net';
import path from 'node:path';
import { randomBytes } from 'node:crypto';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { runCliEntryIfMain } from '../opencode/cli-entry-runtime.js';
import { createEdgeDirectory, removeEdgeDirectory } from './held.js';
import { MAX_LINE, SHELL_ROWS, shellProof } from './shell-channel.js';
import { connectShellLink } from './shell-link.js';
import { startUnderShell } from './shell-server.js';

const KEY = Buffer.alloc(32, 0x24);
const TOKEN = 'discovery-token';
const cleanups = [];
afterEach(async () => { while (cleanups.length) await cleanups.pop()(); });

/** The relay's end: `{ edge, peer }`, `peer` a promise of the proven connection; `answers` reply to the server's calls. */
const relay = async (answers = {}, { key = KEY } = {}) => {
  const dir = createEdgeDirectory();
  const seen = [];
  const diagnostics = [];
  const lines = [];
  const waiters = [];
  // The first proven connection, then each later one of a server that connects again.
  const proven = [];
  const peers = [0, 1].map((at) => new Promise((resolve) => { proven[at] = resolve; }));
  const listener = net.createServer((socket) => {
    cleanups.push(async () => { socket.destroy(); });
    socket.on('error', () => {});
    const send = (value) => socket.write(`${JSON.stringify(value)}\n`);
    const mine = randomBytes(32).toString('base64url');
    let buffered = '';
    let open = false;
    socket.setEncoding('utf8');
    socket.on('data', (chunk) => {
      buffered += chunk;
      for (let at = buffered.indexOf('\n'); at >= 0; at = buffered.indexOf('\n')) {
        const message = JSON.parse(buffered.slice(0, at));
        buffered = buffered.slice(at + 1);
        if (!open) {
          expect(message.proof).toBe(shellProof(KEY, 'server', mine, message.nonce));
          open = true;
          send({ proof: shellProof(key, 'relay', message.nonce, mine) });
          proven.shift()?.({ socket, send, recv: () => new Promise((resolve) => { if (lines.length) resolve(lines.shift()); else waiters.push(resolve); }) });
          continue;
        }
        // One comes every second: kept apart, so a test reads only what it caused.
        if (message.push === 'diagnostics') { diagnostics.push(message.value); continue; }
        if (message.method) seen.push(message);
        const reply = message.id !== undefined && Object.hasOwn(answers, message.method) ? answers[message.method] : null;
        if (reply) send({ id: message.id, ...reply(message.params) });
        else if (waiters.length) waiters.shift()(message);
        else lines.push(message);
      }
    });
    send({ shell: 1, nonce: mine });
  });
  await new Promise((resolve) => { listener.listen(path.join(dir, 'k.sock'), resolve); });
  cleanups.push(async () => { listener.close(); removeEdgeDirectory(dir); });
  return { edge: { dir, key: KEY }, peer: peers[0], again: peers[1], listener, seen, diagnostics };
};

/** Starts a fake application under the relay; returns the options it was given, its handle and the app's end. */
const startFake = async (answers, handle = {}, { start, createBrowserSetup, edge = {} } = {}) => {
  const at = await relay(answers);
  const exit = vi.fn();
  let options;
  const started = startUnderShell(start ?? (async (given) => { options = given; return { isReady: () => false, ...handle }; }),
    { edge: { ...at.edge, ...edge }, port: 1 }, { browserCdpDiscoveryToken: TOKEN }, { exit, createBrowserSetup });
  started.catch(() => {});
  const app = await at.peer;
  if (!start) await started;
  return { ...at, app, options, exit, started };
};

const ok = (result) => () => ({ result });
const call = async (app, id, method, params = null) => { app.send({ id, method, params }); return app.recv(); };

describe('a server whose app does not host it', () => {
  it('gives the application every callback the app would pass it in-process, over the channel', async () => {
    const lease = { wsUrl: 'ws://127.0.0.1:1/x' };
    const { options, seen, app } = await startFake({
      checkpoint: ok(null), restartHost: ok(null), 'browserCdp.bridgeStatus': ok({ state: 'ready' }), 'browserLease.snapshot': ok([1]),
      'browserLease.create': ok(lease), 'browserLease.touch': ok({ ok: true }), 'browserLease.release': ok(true),
      'app.metrics': ok([{ pid: 1 }]),
    });
    expect(options.port).toBe(1);
    expect(options.deferOpenCodeStartup).toBe(true);
    expect(await options.onRuntimeBundleCheckpoint()).toBeUndefined();
    await options.onRestartHost();
    expect(await options.getBrowserCdpBridgeStatus()).toEqual({ state: 'ready' });
    expect(options.getBrowserCdpDiscoveryToken()).toBe(TOKEN);
    expect(await options.getBrowserLeaseObservationSnapshot({ leaseIds: ['l'] })).toEqual([1]);
    const onClosed = vi.fn();
    expect(await options.createBrowserLease({ leaseId: 'l', metadata: { a: 1 }, onClosed })).toEqual(lease);
    expect(await options.touchBrowserLease({ leaseId: 'l' })).toEqual({ ok: true });
    expect(await options.getAppMetrics()).toEqual([{ pid: 1 }]);
    app.send({ method: 'browserLease.closed', params: { leaseId: 'other', detail: null } });
    app.send({ method: 'browserLease.closed', params: { leaseId: 'l', detail: { reason: 'window_closed' } } });
    await vi.waitFor(() => expect(onClosed).toHaveBeenCalledExactlyOnceWith({ reason: 'window_closed' }));
    expect(await options.releaseBrowserLease({ leaseId: 'l', reason: 'done' })).toBe(true);
    expect(options.getIsWindowFocused()).toBe(false);
    app.send({ push: 'window.focused', value: true });
    await vi.waitFor(() => expect(options.getIsWindowFocused()).toBe(true));
    options.onDesktopNotification({ title: 't' });
    options.onOpenCodeStartupStatus('starting');
    expect(await app.recv()).toEqual({ method: 'desktop.notification', params: { title: 't' } });
    expect(await app.recv()).toEqual({ method: 'openCode.startupStatus', params: 'starting' });
    // Nothing the socket cannot carry was sent, and the token never travels.
    expect(seen.find(({ method }) => method === 'browserLease.create').params).toEqual({ leaseId: 'l', metadata: { a: 1 } });
    expect(JSON.stringify(seen)).not.toContain(TOKEN);
    // Every row the server starts was used here or is the stream below.
    // `browser.managedEnvironment` is Electron's: this server prepares the browser tool itself (below).
    const used = new Set([...seen.map(({ method }) => method), 'browserLease.observe', 'diagnostics', 'browser.managedEnvironment']);
    expect(Object.entries(SHELL_ROWS).filter(([name, row]) => row.from === 'edge' && !used.has(name))).toEqual([]);
  });

  it('prepares the agents\' browser itself, for an app that has one', async () => {
    const made = [];
    const createBrowserSetup = (given) => { made.push(given); return { getManagedEnvironment: async () => (await given.hasBrowser() ? { A: 'b' } : undefined) }; };
    const edge = { publicPort: 4321 };
    const { options, seen } = await startFake({ 'browserCdp.bridgeStatus': ok({ state: 'stopped' }) }, {}, { createBrowserSetup, edge });
    expect(await options.getManagedBrowserEnvironment()).toEqual({ A: 'b' });
    expect(made).toEqual([{ dataRoot: expect.any(String), port: 4321, discoveryToken: TOKEN, hasBrowser: expect.any(Function), log: console }]);
    expect(seen.map(({ method }) => method)).toEqual(['browserCdp.bridgeStatus']);
    // An app without one, or whose answer fails.
    for (const code of ['shell_no_handler', 'browser_failed']) {
      const other = await startFake({ 'browserCdp.bridgeStatus': () => ({ error: { code, message: '' } }) }, {}, { createBrowserSetup });
      expect(await other.options.getManagedBrowserEnvironment(), code).toBeUndefined();
    }
  });

  it('answers as a server without an app does where the app has no handler, and keeps the app\'s own errors', async () => {
    const none = () => ({ error: { code: 'shell_no_handler', message: '' } });
    const { options } = await startFake({ checkpoint: none, 'browserCdp.bridgeStatus': none, 'app.metrics': none,
      'browserLease.create': () => ({ error: { code: 'agent_browser_disabled', message: 'off' } }) });
    expect(await options.onRuntimeBundleCheckpoint()).toBeUndefined();
    expect(await options.getManagedBrowserEnvironment()).toBeUndefined();
    expect(await options.getAppMetrics()).toBeNull();
    await expect(options.createBrowserLease({ leaseId: 'l', onClosed: () => {} })).rejects.toMatchObject({ code: 'agent_browser_disabled' });
  });

  it('streams the observation under credit, and an aborted or finished reader cancels it', async () => {
    const { options, app } = await startFake({});
    const controller = new AbortController();
    const open = async (leaseId, signal) => {
      const opening = options.openBrowserLeaseObservationStream({ leaseId, signal });
      const request = await app.recv();
      expect(request).toEqual({ id: request.id, method: 'browserLease.observe', params: { leaseId }, stream: true, window: 8 });
      app.send({ id: request.id, result: { contentType: 'multipart/x' } });
      return { id: request.id, ...(await opening) };
    };
    const first = await open('a', controller.signal);
    expect(first.contentType).toBe('multipart/x');
    app.send({ id: first.id, item: { bytes: Buffer.from('one').toString('base64') } });
    const reading = first.body[Symbol.asyncIterator]();
    expect((await reading.next()).value.toString()).toBe('one');
    expect(await app.recv()).toEqual({ id: first.id, credit: 1 });
    const waiting = reading.next();
    controller.abort(new Error('viewer left'));
    await expect(waiting).rejects.toThrow('viewer left');
    expect(await app.recv()).toEqual({ id: first.id, cancel: true });
    // The app's own end ends it; a reader that stops cancels.
    const second = await open('b');
    app.send({ id: second.id, item: { bytes: '' } });
    app.send({ id: second.id, end: true });
    let count = 0;
    for await (const _ of second.body) count += 1;
    expect(count).toBe(1);
    const third = await open('c');
    app.send({ id: third.id, item: { bytes: '' } });
    for await (const _ of third.body) break;
    expect(await app.recv()).toEqual({ id: third.id, credit: 1 });
    expect(await app.recv()).toEqual({ id: third.id, cancel: true });
  });

  it('answers every call the app makes on the handle, and pushes the diagnostics', async () => {
    const handle = {
      runtimeBundle: { inspect: async (params) => ({ inspected: params ?? null }), resume: async (params) => ({ state: 'restart_required', params }) },
      issueLocalOwnerSession: async () => null,
      getQuitRiskStatus: async () => ({ tunnel: { active: false } }),
      restartOpenCode: async () => ({ circular: null }),
      resumeDeferredOpenCodeStartup: async () => { throw Object.assign(new Error('no'), { code: 'opencode_startup_failed' }); },
      isReady: () => true,
      getSessionChangeReadDiagnostics: () => ({ reads: 1 }),
      getHostStallDiagnostics: () => ({ stalls: 2 }),
    };
    const at = await relay();
    const started = startUnderShell(async () => handle, { edge: at.edge }, { browserCdpDiscoveryToken: '' }, { exit: vi.fn() });
    const app = await at.peer;
    await started;
    await vi.waitFor(() => expect(at.diagnostics[0]).toEqual({ sessionChangeRead: { reads: 1 }, hostStall: { stalls: 2 } }));
    expect(await call(app, 1, 'runtimeBundle.inspect', { checkUpdates: false })).toEqual({ id: 1, result: { inspected: { checkUpdates: false } } });
    expect(await call(app, 2, 'runtimeBundle.resume', { expectedRevision: 3 })).toEqual({ id: 2, result: { state: 'restart_required', params: { expectedRevision: 3 } } });
    expect(await call(app, 3, 'issueLocalOwnerSession')).toEqual({ id: 3, result: null });
    expect(await call(app, 4, 'quitRisk.status')).toEqual({ id: 4, result: { tunnel: { active: false } } });
    expect(await call(app, 5, 'openCode.restart')).toEqual({ id: 5, result: null });
    expect(await call(app, 6, 'openCode.resumeDeferredStartup')).toEqual({ id: 6, error: { code: 'opencode_startup_failed', message: 'no' } });
    expect(await call(app, 7, 'openCode.isReady')).toEqual({ id: 7, result: true });
    expect((await call(app, 8, 'checkpoint')).error.code).toBe('shell_unknown_method');
  });

  it('answers for the SSH remotes with what the application gives it and what the edge answers', async () => {
    const remote = { id: 'one', sshCommand: 'ssh box' };
    const refused = { code: 'ssh_option_refused', message: 'not allowed' };
    const sshRemotes = { ownsHost: async (session) => session === 'cookie', version: '1.2.3', readSettings: async () => ({ desktopSshInstances: [remote] }) };
    const { app, seen } = await startFake({ 'ssh.status': ok([{ id: 'one', phase: 'ready' }]), 'ssh.check': () => ({ error: refused }) }, { sshRemotes });
    expect((await call(app, 1, 'sshRemotes.list', { session: 'other' })).error.code).toBe('ssh_owner_only');
    expect(seen).toEqual([]);
    expect(await call(app, 2, 'sshRemotes.list', { session: 'cookie' }))
      .toMatchObject({ id: 2, result: { remotes: [{ id: 'one', refused }], statuses: [{ id: 'one', phase: 'ready' }] } });
    // The edge's rows are the server's to call, not the app's.
    expect((await call(app, 3, 'ssh.open', {})).error.code).toBe('shell_unknown_method');
  });

  it('a refused stop can be asked again; a granted one is answered before the process exits', async () => {
    let refuse = true;
    let release;
    const stop = vi.fn(async () => { if (refuse) throw Object.assign(new Error('busy'), { code: 'bundle_execution_unsettled' }); await new Promise((resolve) => { release = resolve; }); });
    const { app, exit } = await startFake({}, { stop });
    expect((await call(app, 1, 'server.stop')).error.code).toBe('bundle_execution_unsettled');
    expect(exit).not.toHaveBeenCalled();
    refuse = false;
    app.send({ id: 2, method: 'server.stop' });
    app.send({ id: 3, method: 'server.stop' });
    await vi.waitFor(() => expect(release).toBeTypeOf('function'));
    // The second waits for the same stop: the application would have answered it at once.
    expect(stop).toHaveBeenCalledTimes(2);
    expect(stop).toHaveBeenLastCalledWith({ exitProcess: false });
    release();
    expect(await app.recv()).toEqual({ id: 2, result: null });
    expect(await app.recv()).toEqual({ id: 3, result: null });
    await vi.waitFor(() => expect(exit).toHaveBeenCalledWith(0));
  });

  it('a message too large for the channel costs that message, not the link', async () => {
    const huge = 'x'.repeat(MAX_LINE);
    const { options, app } = await startFake({}, { getQuitRiskStatus: async () => huge });
    expect(await call(app, 1, 'quitRisk.status')).toMatchObject({ id: 1, error: { code: 'shell_message_too_large' } });
    await expect(options.touchBrowserLease({ leaseId: huge })).rejects.toMatchObject({ code: 'shell_message_too_large' });
    await expect(options.openBrowserLeaseObservationStream({ leaseId: huge })).rejects.toMatchObject({ code: 'shell_message_too_large' });
    options.onDesktopNotification({ title: huge });
    options.onDesktopNotification({ title: 'next' });
    expect(await app.recv()).toEqual({ method: 'desktop.notification', params: { title: 'next' } });
  });

  it('a call during the start waits for it, and hears it fail', async () => {
    let finish;
    const { app, started } = await startFake({}, {}, { start: () => new Promise((resolve, reject) => { finish = reject; }) });
    app.send({ id: 1, method: 'openCode.isReady' });
    await vi.waitFor(() => expect(finish).toBeTypeOf('function'));
    finish(Object.assign(new Error('no'), { code: 'start_failed' }));
    await expect(started).rejects.toMatchObject({ code: 'start_failed' });
    expect(await app.recv()).toEqual({ id: 1, error: { code: 'start_failed', message: 'no' } });
  });

  it('connects again when the link is lost: what was asked ends, what comes next goes through', async () => {
    const { options, app, again } = await startFake({}, { isReady: () => true });
    app.send({ push: 'window.focused', value: true });
    await vi.waitFor(() => expect(options.getIsWindowFocused()).toBe(true));
    const asked = options.touchBrowserLease({ leaseId: 'l' });
    await app.recv();
    // A line that is no JSON object ends the link; the edge would end it the same way.
    app.socket.write('half a line\n');
    await expect(asked).rejects.toMatchObject({ code: 'shell_protocol' });
    // Asked and told while there is no link: neither is lost, and the window is still focused.
    options.onDesktopNotification({ title: 'meanwhile' });
    const next = options.getBrowserCdpBridgeStatus();
    expect(options.getIsWindowFocused()).toBe(true);
    const second = await again;
    expect(await second.recv()).toEqual({ method: 'desktop.notification', params: { title: 'meanwhile' } });
    const request = await second.recv();
    second.send({ id: request.id, result: { state: 'ready' } });
    expect(await next).toEqual({ state: 'ready' });
    expect(await call(second, 1, 'openCode.isReady')).toEqual({ id: 1, result: true });
  });

  it('planted: an app and an edge that go leave no callback waiting', async () => {
    const { options, app, listener } = await startFake({});
    listener.close();
    const release = options.releaseBrowserLease({ leaseId: 'l' });
    const opening = options.openBrowserLeaseObservationStream({ leaseId: 'l' });
    await app.recv();
    app.socket.destroy();
    await expect(release).rejects.toMatchObject({ code: 'shell_peer_gone' });
    await expect(opening).rejects.toMatchObject({ code: 'shell_peer_gone' });
    await expect(options.getBrowserCdpBridgeStatus()).rejects.toMatchObject({ code: 'shell_peer_gone' });
    expect(() => options.onDesktopNotification({})).not.toThrow();
    // Where a server without an app has an answer of its own, so has one whose app is out of reach.
    expect(await options.getManagedBrowserEnvironment()).toBeUndefined();
    expect(await options.getAppMetrics()).toBeNull();
    // A checkpoint that did not reach the app was not made.
    await expect(options.onRuntimeBundleCheckpoint()).rejects.toMatchObject({ code: 'shell_peer_gone' });
  });

  it('refuses an edge that does not prove the key, and a missing one', async () => {
    const { edge } = await relay({}, { key: Buffer.alloc(32) });
    await expect(connectShellLink(edge)).rejects.toMatchObject({ code: 'shell_proof_invalid' });
    const dir = createEdgeDirectory();
    cleanups.push(async () => removeEdgeDirectory(dir));
    await expect(connectShellLink({ dir, key: KEY })).rejects.toMatchObject({ code: 'shell_link_unavailable' });
  });
});

describe('the entry', () => {
  const run = (edgeChild) => {
    const started = [];
    const file = '/repo/server/index.js';
    runCliEntryIfMain({ process: { argv: ['bun', file], env: {} }, currentFilename: file, parseServeCliOptions: () => ({ port: 1, host: '127.0.0.1' }),
      setExitOnShutdown: () => {}, readEdge: () => edgeChild,
      startServer: async () => { started.push('server'); }, startHeld: async () => { started.push('held'); }, startShell: async (_start, _options, shell) => { started.push(shell); } });
    return started;
  };
  it('takes the channel only when an app owns the edge', () => {
    const edge = { dir: '/d' };
    expect(run(null)).toEqual(['held']);
    expect(run({ edge, uiPassword: null, shell: null })).toEqual(['server']);
    expect(run({ edge, uiPassword: null, shell: { browserCdpDiscoveryToken: 't' } })).toEqual([{ browserCdpDiscoveryToken: 't' }]);
  });
});
