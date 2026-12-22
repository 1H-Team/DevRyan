// Test support: the real admission gate, in a held devryan-edge started for
// one test (package X4c moved the gate from the server's chain into the edge).
// The edge forwards to a stand-in server on `<dir>/c.sock` that reads requests
// and never answers, so a write sent through it stays in flight until its
// client leaves, which leaves the gate uncertain.
import net from 'node:net';
import path from 'node:path';
import { randomBytes } from 'node:crypto';

import { createEdgeAdmission } from './lib/edge/admission.js';
import { createEdgeDirectory, removeEdgeDirectory, spawnHeldEdge } from './lib/edge/held.js';
import { edgeEligibility, locateEdgeBinary } from './lib/edge/native-edge.js';

const started = new Set();
const until = async (done, message) => {
  for (let tries = 0; !await done(); tries++) {
    if (tries > 1000) throw new Error(message);
    await new Promise((resolve) => setTimeout(resolve, 2));
  }
};

/** `{ admission, dir, key, port, isHeld(), state(), startWrite(method, target) -> { finish(), cut() }, cutWrite(method, target), stop() }`; `stopEdgeGates()` stops every one left. */
export async function startEdgeGate() {
  const checked = edgeEligibility(locateEdgeBinary());
  if (!checked.ok) throw new Error(`${checked.code}: run node scripts/ensure-edge-native.mjs`);
  const dir = createEdgeDirectory();
  const key = randomBytes(32);
  const sockets = new Set();
  const accepted = [];
  const upstream = net.createServer((socket) => { sockets.add(socket); accepted.push(socket); socket.on('close', () => sockets.delete(socket)); socket.resume(); });
  await new Promise((resolve, reject) => { upstream.once('error', reject); upstream.listen(path.join(dir, 'c.sock'), resolve); });
  let edge;
  try {
    edge = await spawnHeldEdge({ binary: checked.binary, listen: '127.0.0.1:0', dir, key });
    await edge.go();
  } catch (error) {
    await edge?.stop();
    upstream.close();
    removeEdgeDirectory(dir);
    throw error;
  }
  const admission = createEdgeAdmission({ dir, key });
  const state = () => admission.state();
  const gate = {
    admission,
    dir,
    key,
    port: edge.port,
    isHeld: async () => (await state()).held,
    state,
    /**
     * Sends a write through the edge, which stays in flight; `cut()` leaves
     * before any response, `finish()` has the stand-in server answer it whole.
     */
    async startWrite(method = 'POST', target = '/api/config') {
      const before = (await state()).activeWrites;
      const connections = accepted.length;
      const client = net.createConnection({ host: '127.0.0.1', port: edge.port });
      await new Promise((resolve, reject) => { client.once('connect', resolve); client.once('error', reject); });
      client.write(`${method} ${target} HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n`);
      await until(async () => (await state()).activeWrites > before, 'the write never reached the gate');
      await until(async () => accepted.length > connections, 'the write never reached the server');
      const serverSide = accepted[connections];
      return {
        async finish() {
          const answered = new Promise((resolve) => client.once('data', resolve));
          serverSide.write('HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok');
          await answered;
          await until(async () => (await state()).activeWrites === before, 'the finished write never settled');
          client.destroy();
        },
        async cut() {
          client.destroy();
          await until(async () => (await state()).activeWrites === before, 'the cut write never settled');
        },
      };
    },
    async cutWrite(method, target) { await (await gate.startWrite(method, target)).cut(); },
    async stop() {
      started.delete(gate);
      await admission.dispose();
      await edge.stop();
      for (const socket of sockets) socket.destroy();
      await new Promise((resolve) => upstream.close(resolve));
      removeEdgeDirectory(dir);
    },
  };
  started.add(gate);
  return gate;
}

export async function stopEdgeGates() {
  for (const gate of [...started]) await gate.stop();
}
