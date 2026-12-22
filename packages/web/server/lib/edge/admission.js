// The runtime-bundle lifecycle's side of the admission gate, which the edge
// holds since package X4c (packages/native/crates/edge/src/gate.rs). Every
// request meets the gate in the edge, ahead of this server's chain; the
// lifecycle closes, asserts and reserves it here over `<dir>/e.sock`.
//
// The edge greets a connection with a nonce. Each call is one JSON line
// `{"id","op","idle"?,"mac"}` with ids increasing and `mac` the hex
// HMAC-SHA256 of "devryan-edge-gate\n" + nonce + "\n" + id + "\n" + op + "\n" +
// ("1" | "0" | "") under the edge's key; the answer is `{"id","ok","value"|"code"}`.
import crypto from 'node:crypto';
import net from 'node:net';
import path from 'node:path';

export const EDGE_GATE_SOCKET = 'e.sock';
const DOMAIN = 'devryan-edge-gate\n';
const MAX_LINE = 4096;

const fail = (code) => Object.assign(new Error(code), { code, status: 503 });

/** The MAC of one call, as the edge checks it. */
export const gateCallMac = (key, nonce, id, op, idle) =>
  crypto.createHmac('sha256', key).update(`${DOMAIN}${nonce}\n${id}\n${op}\n${idle === undefined ? '' : idle ? '1' : '0'}`).digest('hex');

/** One connection to the gate; a call on a lost connection fails with `edge_gate_unavailable`. */
function openChannel(socketPath, key, connect) {
  return new Promise((resolve, reject) => {
    const socket = connect(socketPath);
    const pending = new Map();
    let nonce = null, nextId = 0, buffer = '', closed = false;
    const end = (error) => {
      if (closed) return;
      closed = true;
      socket.destroy();
      if (nonce === null) reject(error);
      for (const { reject: refuse } of pending.values()) refuse(error);
      pending.clear();
    };
    socket.setEncoding('utf8');
    socket.on('error', () => end(fail('edge_gate_unavailable')));
    socket.on('close', () => end(fail('edge_gate_unavailable')));
    socket.on('data', (chunk) => {
      buffer += chunk;
      for (let at = buffer.indexOf('\n'); at >= 0; at = buffer.indexOf('\n')) {
        const line = buffer.slice(0, at);
        buffer = buffer.slice(at + 1);
        let message;
        try { message = JSON.parse(line); } catch { return end(fail('edge_gate_reply_invalid')); }
        if (nonce === null) {
          if (typeof message?.nonce !== 'string' || !/^[0-9a-f]{32}$/.test(message.nonce)) return end(fail('edge_gate_reply_invalid'));
          nonce = message.nonce;
          resolve(channel);
          continue;
        }
        const call = pending.get(message?.id);
        if (!call || typeof message.ok !== 'boolean') return end(fail('edge_gate_reply_invalid'));
        pending.delete(message.id);
        if (message.ok) call.resolve(message.value);
        else call.reject(fail(typeof message.code === 'string' ? message.code : 'edge_gate_reply_invalid'));
      }
      if (buffer.length > MAX_LINE) end(fail('edge_gate_reply_invalid'));
    });
    const channel = {
      get closed() { return closed; },
      call(op, idle) {
        if (closed) return Promise.reject(fail('edge_gate_unavailable'));
        const id = ++nextId;
        const request = { id, op, mac: gateCallMac(key, nonce, id, op, idle) };
        if (idle !== undefined) request.idle = idle;
        return new Promise((resolveCall, rejectCall) => {
          pending.set(id, { resolve: resolveCall, reject: rejectCall });
          socket.write(`${JSON.stringify(request)}\n`);
        });
      },
      close: () => end(fail('edge_gate_unavailable')),
    };
  });
}

/**
 * The gate's lifecycle calls for the edge started with `edge` (`dir`, `key`).
 * Errors carry `code` and `status: 503`, as the lifecycle's own refusals do:
 * `bundle_host_requests_unsettled` from the gate, `edge_gate_unavailable` when
 * the edge cannot be reached.
 */
export function createEdgeAdmission(edge, { connect = (socketPath) => net.createConnection(socketPath) } = {}) {
  const socketPath = path.join(edge.dir, EDGE_GATE_SOCKET);
  let channel = null;
  const current = async () => {
    const seen = channel;
    if ((await seen?.catch(() => null))?.closed === false) return seen;
    // Calls that find the same channel closed open one in its place, not one each.
    if (channel === seen) channel = openChannel(socketPath, edge.key, connect);
    return channel;
  };
  const call = async (op, idle) => (await current()).call(op, idle);
  return {
    close: async () => { await call('close'); },
    assertClosed: async () => { await call('assertClosed'); },
    releaseIdle: async () => { await call('releaseIdle'); },
    /** Holds the gate for an idle owner when nothing writes and `isIdle()` says so. */
    async reserveIdle(isIdle) {
      // The check belongs to this connection: a connection lost mid-check ends it as not idle.
      const checking = await current();
      if (!await checking.call('beginIdleCheck')) return false;
      let idle = false, lost = null;
      try { idle = Boolean(await isIdle()); } finally {
        await checking.call('endIdleCheck', idle).then((held) => { idle = idle && held === true; }, (error) => { idle = false; lost = error; });
      }
      if (lost) {
        // The edge may have reserved before the reply was lost: release a
        // reservation, if one was made (releaseIdle releases nothing else).
        // If that fails too the gate's state is unknown: fail, never return
        // false, so the caller does not wait on a gate that may hold for good.
        await call('releaseIdle').catch(() => { throw lost; });
      }
      return idle;
    },
    /** Answered once the edge forwards connections (gate.rs `awaitOpen`), or fails with `edge_open_timeout`. */
    awaitOpen: async () => { await call('awaitOpen'); },
    state: async () => call('state'),
    dispose: async () => { if (channel) (await channel.catch(() => null))?.close(); channel = null; },
  };
}
