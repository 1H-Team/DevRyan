import { randomBytes } from 'node:crypto';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { afterEach, expect, test } from 'vitest';

import { createEdgeAdmission, gateCallMac } from './admission.js';
import { createEdgeDirectory, removeEdgeDirectory, spawnHeldEdge } from './held.js';
import { locateEdgeBinary } from './native-edge.js';
import { startEdgeGate, stopEdgeGates } from '../../test-edge-gate.js';

afterEach(stopEdgeGates);

test('the call MAC is the edge gate domain, nonce, id, op and idle under the key', () => {
  const key = Buffer.alloc(32, 0x5a);
  expect(gateCallMac(key, 'ab', 1, 'close')).toMatch(/^[0-9a-f]{64}$/);
  expect(gateCallMac(key, 'ab', 1, 'endIdleCheck', true)).not.toBe(gateCallMac(key, 'ab', 1, 'endIdleCheck', false));
  expect(gateCallMac(key, 'ab', 1, 'close')).not.toBe(gateCallMac(key, 'ab', 2, 'close'));
});

test('an idle check that throws ends as not idle, and the gate stays open', async () => {
  const gate = await startEdgeGate();
  await expect(gate.admission.reserveIdle(async () => { throw new Error('probe failed'); })).rejects.toThrow('probe failed');
  expect(await gate.state()).toMatchObject({ held: false, checkingIdle: false });
  // Writes in flight refuse the check before it starts.
  const write = await gate.startWrite('PUT', '/api/x');
  let asked = false;
  expect(await gate.admission.reserveIdle(async () => { asked = true; return true; })).toBe(false);
  expect(asked).toBe(false);
  await write.cut();
  expect(await gate.state()).toMatchObject({ uncertainWrite: true, held: false });
});

/** A connection to the gate whose reply to `endIdleCheck` is lost: it ends when that reply arrives (the edge has acted). */
const losingEndIdleCheckReply = (socketPath) => {
  const socket = net.createConnection(socketPath);
  const write = socket.write.bind(socket);
  let endId = null;
  socket.write = (line, ...rest) => {
    const call = JSON.parse(line);
    if (call.op === 'endIdleCheck') endId = call.id;
    return write(line, ...rest);
  };
  const emit = socket.emit.bind(socket);
  socket.emit = (event, ...args) => {
    if (event === 'data' && endId !== null && String(args[0]).includes(`"id":${endId},`)) {
      socket.destroy();
      return true;
    }
    return emit(event, ...args);
  };
  return socket;
};

test('S4: a lost endIdleCheck reply releases the reservation the edge made, and the gate can be reserved again', async () => {
  const gate = await startEdgeGate();
  const admission = createEdgeAdmission({ dir: gate.dir, key: gate.key }, { connect: losingEndIdleCheckReply });
  try {
    expect(await admission.reserveIdle(async () => true)).toBe(false);
    // The edge reserved before the reply was lost; the client released it.
    expect(await gate.state()).toMatchObject({ held: false, idleReservation: false, checkingIdle: false });
    expect(await gate.admission.reserveIdle(async () => true)).toBe(true);
    await gate.admission.releaseIdle();
  } finally { await admission.dispose(); }
});

test('S4: when the release fails too, reserveIdle fails instead of returning false', async () => {
  const gate = await startEdgeGate();
  let connections = 0;
  const admission = createEdgeAdmission({ dir: gate.dir, key: gate.key }, {
    connect: (socketPath) => {
      connections += 1;
      if (connections === 1) return losingEndIdleCheckReply(socketPath);
      return net.createConnection(path.join(gate.dir, 'missing.sock'));
    },
  });
  try {
    await expect(admission.reserveIdle(async () => true)).rejects.toMatchObject({ code: 'edge_gate_unavailable', status: 503 });
  } finally {
    await admission.dispose();
    await gate.admission.releaseIdle();
  }
});

test('a closed gate answers the server routes but forwards health and the lifecycle', async () => {
  const gate = await startEdgeGate();
  await gate.admission.close();
  await gate.admission.assertClosed();
  const held = await fetch(`http://127.0.0.1:${gate.port}/api/openchamber/session`);
  expect(held.status).toBe(503);
  expect(held.headers.get('x-powered-by')).toBe('Express');
  expect(await held.json()).toEqual({ code: 'bundle_runtime_admission_held' });
  // The stand-in server never answers: a forwarded request is still waiting when cut.
  const forwarded = await fetch(`http://127.0.0.1:${gate.port}/api/health`, { signal: AbortSignal.timeout(200) }).then(() => 'answered', (error) => error.name);
  expect(forwarded).toBe('TimeoutError');
});

test('calls with another key are refused, and an edge that is gone is unavailable', async () => {
  const gate = await startEdgeGate();
  const stranger = createEdgeAdmission({ dir: gate.dir, key: Buffer.alloc(32, 1) });
  await expect(stranger.close()).rejects.toMatchObject({ code: 'edge_gate_refused', status: 503 });
  expect(await gate.isHeld()).toBe(false);
  await stranger.dispose();
  await gate.stop();
  await expect(gate.admission.state()).rejects.toMatchObject({ code: 'edge_gate_unavailable', status: 503 });
});

test('a greeting that is not the edge\'s is refused', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'dre-gate-test-'));
  const server = net.createServer((socket) => socket.end('{"nonce":"short"}\n'));
  await new Promise((resolve) => server.listen(path.join(dir, 'e.sock'), resolve));
  try {
    const admission = createEdgeAdmission({ dir, key: Buffer.alloc(32) });
    await expect(admission.state()).rejects.toMatchObject({ code: 'edge_gate_reply_invalid' });
  } finally {
    await new Promise((resolve) => server.close(resolve));
    try { fs.unlinkSync(path.join(dir, 'e.sock')); } catch { /* removed by close */ }
    fs.rmdirSync(dir);
  }
});

test('m5: calls that find the channel lost open one new connection, not one each', async () => {
  const gate = await startEdgeGate();
  const sockets = [];
  const admission = createEdgeAdmission({ dir: gate.dir, key: gate.key }, {
    connect: (socketPath) => { const socket = net.createConnection(socketPath); sockets.push(socket); return socket; },
  });
  try {
    await admission.state();
    await new Promise((resolve) => { sockets[0].once('close', resolve); sockets[0].destroy(); });
    await Promise.all([admission.state(), admission.state(), admission.state()]);
    expect(sockets).toHaveLength(2);
  } finally { await admission.dispose(); }
});

test('awaitOpen is answered once the edge forwards connections, not before', async () => {
  const dir = createEdgeDirectory();
  const key = randomBytes(32);
  const edge = await spawnHeldEdge({ binary: locateEdgeBinary(), listen: '127.0.0.1:0', dir, key });
  const admission = createEdgeAdmission({ dir, key });
  try {
    let open = false;
    const waiting = admission.awaitOpen().then(() => { open = true; });
    // Another connection is answered meanwhile, so the wait holds up nothing else.
    const other = createEdgeAdmission({ dir, key });
    expect(await other.state()).toMatchObject({ held: false });
    await other.dispose();
    expect(open).toBe(false);
    await edge.go();
    await waiting;
    expect(open).toBe(true);
    await admission.awaitOpen();
  } finally {
    await admission.dispose();
    await edge.stop();
    removeEdgeDirectory(dir);
  }
});
