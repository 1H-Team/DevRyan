// Electron's end of the shell channel (design 35 §1.5): every row the edge
// starts reaches the callback startLocalServer passes the server today,
// through the real channel, from a scripted edge; and main.mjs hands the
// channel those rows. The edge's end is crates/edge/tests/shell.rs; the
// channel itself is packages/web/server/lib/edge/shell-channel.test.js.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import net from 'node:net';
import { Readable } from 'node:stream';
import { describe, test } from 'node:test';
import { SHELL_ROWS, listenShellChannel, shellProof } from '@devryan/web/server/lib/edge/shell-channel.js';
import { createEdgeDirectory, removeEdgeDirectory } from '@devryan/web/server/lib/edge/held.js';
import { createShellRows } from '../shell-rows.mjs';

const KEY = Buffer.alloc(32, 0x24);

/** A scripted edge, after its side of the handshake. */
const connectEdge = async (socketPath) => {
  const socket = net.createConnection(socketPath);
  const lines = [];
  const waiters = [];
  let buffered = '';
  socket.setEncoding('utf8');
  socket.on('data', (chunk) => {
    buffered += chunk;
    let end;
    while ((end = buffered.indexOf('\n')) >= 0) {
      lines.push(JSON.parse(buffered.slice(0, end)));
      buffered = buffered.slice(end + 1);
    }
    while (waiters.length && lines.length) waiters.shift()();
  });
  socket.on('error', () => {});
  const recv = () => new Promise((resolve, reject) => {
    const take = () => resolve(lines.shift());
    if (lines.length) { take(); return; }
    const timer = setTimeout(() => reject(new Error('timed out')), 5000);
    waiters.push(() => { clearTimeout(timer); take(); });
  });
  const send = (value) => socket.write(`${JSON.stringify(value)}\n`);
  await new Promise((resolve) => socket.once('connect', resolve));
  const hello = await recv();
  const mine = Buffer.alloc(32, 5).toString('base64url');
  send({ shell: 1, nonce: mine, proof: shellProof(KEY, 'edge', hello.nonce, mine) });
  assert.equal((await recv()).proof, shellProof(KEY, 'shell', mine, hello.nonce));
  return { socket, recv, send };
};

const withChannel = async (rows, run) => {
  const dir = createEdgeDirectory();
  const channel = await listenShellChannel({ dir, key: KEY, ...rows, log: { warn: () => {} } });
  const edge = await connectEdge(channel.path);
  await channel.waitForPeer();
  try { await run(channel, edge); } finally {
    edge.socket.destroy();
    await channel.close();
    removeEdgeDirectory(dir);
  }
};

describe('the shell rows', () => {
  test('every edge call and notification row reaches the callback the server gets today', async () => {
    const seen = [];
    const record = (name, result) => (...args) => { seen.push({ name, args }); return result; };
    const callbacks = {
      onRuntimeBundleCheckpoint: record('onRuntimeBundleCheckpoint', undefined),
      onRestartHost: record('onRestartHost', undefined),
      onDesktopNotification: record('onDesktopNotification'),
      onOpenCodeStartupStatus: record('onOpenCodeStartupStatus'),
      getBrowserCdpBridgeStatus: record('getBrowserCdpBridgeStatus', { state: 'ready' }),
      getBrowserLeaseObservationSnapshot: record('getBrowserLeaseObservationSnapshot', { leases: [] }),
      createBrowserLease: (request) => { seen.push({ name: 'createBrowserLease', args: [{ ...request, onClosed: typeof request.onClosed }] }); request.onClosed({ reason: 'window_closed' }); return { ok: true }; },
      touchBrowserLease: record('touchBrowserLease', { ok: true }),
      releaseBrowserLease: record('releaseBrowserLease', true),
      getManagedBrowserEnvironment: record('getManagedBrowserEnvironment', { DEVRYAN_AGENT_BROWSER_BIN: '/x' }),
      getAppMetrics: record('getAppMetrics', [{ pid: 1 }]),
      openBrowserLeaseObservationStream: () => null,
    };
    let shellChannel = null;
    const rows = createShellRows(callbacks, { notifyLeaseClosed: (params) => shellChannel.notify('browserLease.closed', params) });
    const edgeCalls = Object.entries(SHELL_ROWS).filter(([, row]) => row.from === 'edge' && row.kind === 'call').map(([name]) => name);
    assert.deepEqual(Object.keys(rows.handlers).sort(), [...edgeCalls, 'browserLease.observe'].sort());
    await withChannel(rows, async (channel, edge) => {
      shellChannel = channel;
      const expected = {
        checkpoint: [null, 'onRuntimeBundleCheckpoint', []],
        restartHost: [null, 'onRestartHost', []],
        'browserCdp.bridgeStatus': [{ state: 'ready' }, 'getBrowserCdpBridgeStatus', []],
        'browserLease.snapshot': [{ leases: [] }, 'getBrowserLeaseObservationSnapshot', [{ leaseIds: ['l1'] }]],
        'browserLease.touch': [{ ok: true }, 'touchBrowserLease', [{ leaseId: 'l1' }]],
        'browserLease.release': [true, 'releaseBrowserLease', [{ leaseId: 'l1', reason: 'released' }]],
        'browser.managedEnvironment': [{ DEVRYAN_AGENT_BROWSER_BIN: '/x' }, 'getManagedBrowserEnvironment', []],
        'app.metrics': [[{ pid: 1 }], 'getAppMetrics', []],
      };
      let id = 1;
      for (const [method, [result, name, args]] of Object.entries(expected)) {
        seen.length = 0;
        edge.send({ id, method, params: args[0] ?? null });
        assert.deepEqual(await edge.recv(), { id, result });
        assert.deepEqual(seen, [{ name, args }]);
        id += 1;
      }
      // createBrowserLease's onClosed comes back to the edge as a notification.
      seen.length = 0;
      edge.send({ id, method: 'browserLease.create', params: { leaseId: 'l2', metadata: { agent: 'a' } } });
      const [first, second] = [await edge.recv(), await edge.recv()];
      const byKind = first.method ? [first, second] : [second, first];
      assert.deepEqual(byKind[0], { method: 'browserLease.closed', params: { leaseId: 'l2', detail: { reason: 'window_closed' } } });
      assert.deepEqual(byKind[1], { id, result: { ok: true } });
      assert.deepEqual(seen, [{ name: 'createBrowserLease', args: [{ leaseId: 'l2', metadata: { agent: 'a' }, onClosed: 'function' }] }]);
      seen.length = 0;
      edge.send({ method: 'desktop.notification', params: { title: 't' } });
      edge.send({ method: 'openCode.startupStatus', params: 'Starting…' });
      edge.send({ id: 99, method: 'app.metrics' });
      await edge.recv();
      assert.deepEqual(seen.slice(0, 2), [
        { name: 'onDesktopNotification', args: [{ title: 't' }] },
        { name: 'onOpenCodeStartupStatus', args: ['Starting…'] },
      ]);
    });
  });

  test('the observation stream row is today\'s stream, under credit, and the edge\'s cancel aborts it', async () => {
    let request = null;
    const frames = ['a', 'b', 'c'];
    const rows = createShellRows({
      openBrowserLeaseObservationStream: (input) => {
        request = input;
        return { contentType: 'multipart/x-mixed-replace; boundary=f', body: Readable.from(frames.map((frame) => Buffer.from(frame))) };
      },
    }, { notifyLeaseClosed: () => {} });
    await withChannel(rows, async (_channel, edge) => {
      edge.send({ id: 1, method: 'browserLease.observe', params: { leaseId: 'l1' }, stream: true, window: 1 });
      assert.deepEqual(await edge.recv(), { id: 1, result: { contentType: 'multipart/x-mixed-replace; boundary=f' } });
      assert.equal(request.leaseId, 'l1');
      assert.equal(request.signal.aborted, false);
      const got = [];
      got.push(Buffer.from((await edge.recv()).item.bytes, 'base64').toString());
      for (let at = 1; at < frames.length; at += 1) {
        edge.send({ id: 1, credit: 1 });
        got.push(Buffer.from((await edge.recv()).item.bytes, 'base64').toString());
      }
      edge.send({ id: 1, credit: 1 });
      assert.deepEqual(await edge.recv(), { id: 1, end: true });
      assert.deepEqual(got, frames);
    });
  });

  test('a missing callback fails the row by code', async () => {
    const rows = createShellRows({}, { notifyLeaseClosed: () => {} });
    await withChannel(rows, async (_channel, edge) => {
      edge.send({ id: 1, method: 'app.metrics' });
      assert.deepEqual(await edge.recv(), { id: 1, error: { code: 'shell_callback_missing', message: "the shell row's callback getAppMetrics is missing" } });
    });
  });

  test('main.mjs hands the edge the rows from the server\'s own callbacks and pushes window focus', () => {
    const source = readFileSync(new URL('../main.mjs', import.meta.url), 'utf8');
    assert.match(source, /createShellRows\(serverOptions,/);
    assert.match(source, /startBehindEdge\(startWebUiServer, serverOptions, \{ shell \}\)/);
    assert.match(source, /browserCdpDiscoveryToken: state\.browserCdpDiscoveryToken/);
    assert.match(source, /push\('window\.focused', isAnyWindowFocused\(\)\)/);
    assert.equal((source.match(/pushWindowFocus\(\);/g) ?? []).length, 2);
  });
});
