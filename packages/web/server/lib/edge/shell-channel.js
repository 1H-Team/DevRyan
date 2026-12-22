// The shell channel's Electron end (design 35 §1.5, package X4-shell;
// ./DOCUMENTATION.md "The shell channel"). Electron main listens on
// `<dir>/s.sock` in the edge's private directory; the edge connects and both
// ends prove the MAC key; then JSON lines flow both ways. The edge's end and
// the wire format are crates/edge/src/shell.rs; both pin the same handshake
// vector (shell-channel.test.js, the_proofs_match_the_shared_vector).
//
// The owner rule: until a row's owner moves into the edge (X4d), the server
// keeps calling Electron's callbacks in-process and Electron keeps calling the
// server's handle in-process. The channel is there for every row, so X4d
// moves an owner without touching it: Electron answers the edge's calls with
// the same functions it passes the server today, and the edge answers
// Electron's calls with `shell_owner_in_process` until it owns them.
import { createHmac, randomBytes, timingSafeEqual } from 'node:crypto';
import fs from 'node:fs';
import net from 'node:net';
import path from 'node:path';

export const SHELL_SOCKET = 's.sock';
export const MAX_LINE = 8 * 1024 * 1024;
const HANDSHAKE_LINE = 1024;
export const SHELL_HANDSHAKE_TIMEOUT_MS = 5_000;

const row = (kind, from, today) => Object.freeze({ kind, from, today });
/**
 * Every row of design 35 §1.5 on the channel: `from` is the end that starts
 * the message. The rows from `server` go no further than the edge, which
 * answers them itself; the edge's own question to the app, `ssh.ask`, is in
 * its table only (shell.rs), because no JavaScript asks or answers it. `getPort` is the edge's ready line and the browser CDP
 * discovery token is handed once on the edge's key pipe; neither is a
 * message. No caller has a deadline today, so none is sent yet.
 */
export const SHELL_ROWS = Object.freeze({
  checkpoint: row('call', 'edge', 'onRuntimeBundleCheckpoint'),
  restartHost: row('call', 'edge', 'onRestartHost'),
  'desktop.notification': row('notify', 'edge', 'onDesktopNotification'),
  'openCode.startupStatus': row('notify', 'edge', 'onOpenCodeStartupStatus'),
  'window.focused': row('push', 'shell', 'getIsWindowFocused'),
  'browserCdp.bridgeStatus': row('call', 'edge', 'getBrowserCdpBridgeStatus'),
  'browserLease.snapshot': row('call', 'edge', 'getBrowserLeaseObservationSnapshot'),
  'browserLease.create': row('call', 'edge', 'createBrowserLease'),
  'browserLease.touch': row('call', 'edge', 'touchBrowserLease'),
  'browserLease.release': row('call', 'edge', 'releaseBrowserLease'),
  'browserLease.closed': row('notify', 'shell', "createBrowserLease's onClosed callback"),
  'browser.managedEnvironment': row('call', 'edge', 'getManagedBrowserEnvironment'),
  'app.metrics': row('call', 'edge', 'getAppMetrics'),
  'browserLease.observe': row('stream', 'edge', 'openBrowserLeaseObservationStream'),
  'runtimeBundle.inspect': row('call', 'shell', 'handle.runtimeBundle.inspect'),
  'runtimeBundle.resume': row('call', 'shell', 'handle.runtimeBundle.resume'),
  issueLocalOwnerSession: row('call', 'shell', 'handle.issueLocalOwnerSession'),
  'quitRisk.status': row('call', 'shell', 'handle.getQuitRiskStatus'),
  'openCode.restart': row('call', 'shell', 'handle.restartOpenCode'),
  'openCode.resumeDeferredStartup': row('call', 'shell', 'handle.resumeDeferredOpenCodeStartup'),
  'openCode.isReady': row('call', 'shell', 'handle.isReady'),
  'server.stop': row('call', 'shell', 'handle.stop'),
  diagnostics: row('push', 'edge', 'handle.getSessionChangeReadDiagnostics, handle.getHostStallDiagnostics'),
  'sshRemotes.list': row('call', 'shell', "Electron's own SSH manager"),
  'sshRemotes.save': row('call', 'shell', "Electron's own SSH manager"),
  'sshRemotes.import': row('call', 'shell', "Electron's own SSH manager"),
  'sshRemotes.connect': row('call', 'shell', "Electron's own SSH manager"),
  'sshRemotes.disconnect': row('call', 'shell', "Electron's own SSH manager"),
  'sshRemotes.logs': row('call', 'shell', "Electron's own SSH manager"),
  'ssh.check': row('call', 'server', 'none'),
  'ssh.hosts': row('call', 'server', 'none'),
  'ssh.open': row('call', 'server', 'none'),
  'ssh.close': row('call', 'server', 'none'),
  'ssh.status': row('call', 'server', 'none'),
  'ssh.logs': row('call', 'server', 'none'),
});

const fail = (code, message = code) => Object.assign(new Error(message), { code });
export const isRow = (name, kind, from) => Object.hasOwn(SHELL_ROWS, name) && SHELL_ROWS[name].kind === kind && SHELL_ROWS[name].from === from;

/** The handshake proof `role` sends: base64url(HMAC-SHA256(key, "devryan-shell-<role>\n<theirs>\n<mine>")). */
export const shellProof = (key, role, theirs, mine) => createHmac('sha256', key).update(`devryan-shell-${role}\n${theirs}\n${mine}`).digest('base64url');

export const sameText = (a, b) => {
  const left = Buffer.from(String(a));
  const right = Buffer.from(String(b));
  return left.length === right.length && timingSafeEqual(left, right);
};

/** Splits a socket's bytes into JSON lines; `onLine(value)` or `onError(code)` once a line passes `limit`. */
export const lineReader = (socket, { onLine, onError }) => {
  let buffered = '';
  let limit = HANDSHAKE_LINE;
  socket.setEncoding('utf8');
  socket.on('data', (chunk) => {
    buffered += chunk;
    let end;
    while ((end = buffered.indexOf('\n')) >= 0) {
      const line = buffered.slice(0, end);
      buffered = buffered.slice(end + 1);
      let value;
      try { value = JSON.parse(line); } catch { value = undefined; }
      if (!value || typeof value !== 'object' || Array.isArray(value)) { onError('shell_protocol'); return; }
      onLine(value);
      if (socket.destroyed) return;
    }
    if (Buffer.byteLength(buffered) > limit) onError('shell_protocol');
  });
  return { setLimit: (bytes) => { limit = bytes; } };
};

/** Room for what the edge adds when it passes a message on: its own id, another way to write a number. */
const LINE_MARGIN = 64 * 1024;

/**
 * Writes one message; false when the socket is closed. The other end is Rust:
 * a lone half of a surrogate pair, which JSON.stringify writes as `\ud83d`, is
 * no text there and would end the channel, so it goes as U+FFFD. A message the
 * other end would refuse to read throws `shell_message_too_large` unwritten.
 */
export const writeLine = (socket, value) => {
  if (socket.destroyed || !socket.writable) return false;
  // Escapes are taken whole, so the text `\ud83d` itself is left alone.
  const line = JSON.stringify(value).replace(/\\(?:u(d[89a-f][0-9a-f]{2})|.)/g, (escape, half) => (half ? '\uFFFD' : escape));
  if (Buffer.byteLength(line) > MAX_LINE - LINE_MARGIN) throw fail('shell_message_too_large', 'a message is too large for the shell channel');
  socket.write(`${line}\n`);
  return true;
};

/** `writeLine` for a message nobody waits for: one that cannot be sent is logged and dropped. */
export const sendLine = (socket, value, log) => {
  try { return writeLine(socket, value); } catch (error) {
    log.warn?.(`[shell] ${value.method ?? value.push} was not sent (${error?.code ?? 'failed'})`);
    return false;
  }
};

/**
 * Listens on `<dir>/s.sock` for the edge. `handlers` answer the edge's call
 * and stream rows (`(params, { signal }) => value`; a stream row returns
 * `{ contentType, body }` with `body` a Readable or async iterable of bytes,
 * today's shape of `openBrowserLeaseObservationStream`); `notifications`
 * take the edge's notification rows. One authenticated peer at a time; a
 * second connection is closed. Returns the channel.
 */
export async function listenShellChannel({ dir, key, handlers = {}, notifications = {}, log = console, handshakeTimeoutMs = SHELL_HANDSHAKE_TIMEOUT_MS } = {}) {
  if (!Buffer.isBuffer(key) || key.length !== 32) throw fail('shell_key_invalid', 'the shell channel needs the 32-byte MAC key');
  for (const name of Object.keys(handlers)) {
    if (!isRow(name, 'call', 'edge') && !isRow(name, 'stream', 'edge')) throw fail('shell_unknown_method', `${name} is not an edge-to-shell call or stream row`);
  }
  for (const name of Object.keys(notifications)) {
    if (!isRow(name, 'notify', 'edge')) throw fail('shell_unknown_method', `${name} is not an edge-to-shell notification row`);
  }
  const socketPath = path.join(dir, SHELL_SOCKET);
  let peer = null;
  let nextId = 1;
  let ended = null;
  // Calls this end made: id -> { resolve, reject, timer }.
  const pending = new Map();
  // Calls the edge made that are still running: id -> { controller, credit, wake }.
  const incoming = new Map();
  // The last value of each push row this end sends, re-sent to a new peer.
  const outgoingPushes = new Map();
  const received = new Map();
  const peerWaiters = new Set();

  const endPeer = (socket, code, message) => {
    if (peer?.socket !== socket) { socket.destroy(); return; }
    peer = null;
    ended = fail(code, message);
    socket.destroy();
    for (const [id, call] of pending) {
      pending.delete(id);
      clearTimeout(call.timer);
      call.reject(fail(code, message));
    }
    for (const [id, call] of incoming) {
      incoming.delete(id);
      call.controller.abort(fail(code, message));
      call.wake?.();
    }
  };

  const send = (value) => (peer ? writeLine(peer.socket, value) : false);
  const tell = (value) => (peer ? sendLine(peer.socket, value, log) : false);

  const answerCall = async (socket, message) => {
    const { id, method } = message;
    const stream = message.stream === true;
    const refuse = (code, text) => writeLine(socket, { id, error: { code, message: text } });
    const handler = Object.hasOwn(handlers, method) ? handlers[method] : null;
    if (!isRow(method, stream ? 'stream' : 'call', 'edge')) {
      refuse(isRow(method, stream ? 'call' : 'stream', 'edge') ? 'shell_kind_mismatch' : 'shell_unknown_method', `${method} is not an edge-to-shell ${stream ? 'stream' : 'call'} row`);
      return;
    }
    if (typeof handler !== 'function') { refuse('shell_no_handler', `the shell has no handler for ${method}`); return; }
    const controller = new AbortController();
    const call = { controller, credit: stream ? Math.max(0, Number(message.window) || 0) : 0, wake: null };
    incoming.set(id, call);
    const stillWanted = () => incoming.get(id) === call && peer?.socket === socket;
    try {
      const value = await handler(message.params ?? null, { signal: controller.signal, deadlineMs: Number.isFinite(message.deadlineMs) ? message.deadlineMs : null });
      if (!stillWanted()) return;
      if (!stream) { writeLine(socket, { id, result: value ?? null }); return; }
      const body = value?.body;
      writeLine(socket, { id, result: { contentType: typeof value?.contentType === 'string' ? value.contentType : null } });
      if (!body) { writeLine(socket, { id, end: true }); return; }
      const abort = () => { body.destroy?.(); };
      controller.signal.addEventListener('abort', abort, { once: true });
      try {
        for await (const chunk of body) {
          // Wait for credit: the producer stops reading, so a slow consumer
          // gets today's behaviour (the source drops frames it cannot push).
          while (call.credit === 0 && stillWanted()) await new Promise((resolve) => { call.wake = resolve; });
          if (!stillWanted()) break;
          const bytes = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
          call.credit -= 1;
          writeLine(socket, { id, item: { bytes: bytes.toString('base64') } });
        }
        if (stillWanted()) writeLine(socket, { id, end: true });
      } finally {
        controller.signal.removeEventListener('abort', abort);
      }
    } catch (error) {
      if (stillWanted()) writeLine(socket, { id, error: { code: typeof error?.code === 'string' ? error.code : 'shell_handler_failed', message: error instanceof Error ? error.message : String(error) } });
    } finally {
      if (incoming.get(id) === call) incoming.delete(id);
    }
  };

  const dispatch = (socket, message) => {
    const hasId = Object.hasOwn(message, 'id');
    if (hasId && !Number.isSafeInteger(message.id)) { endPeer(socket, 'shell_protocol', 'unreadable message from the edge: id'); return; }
    if (Object.hasOwn(message, 'method') && typeof message.method !== 'string') { endPeer(socket, 'shell_protocol', 'unreadable message from the edge: method'); return; }
    if (hasId && message.method) { void answerCall(socket, message); return; }
    if (message.method) {
      const take = isRow(message.method, 'notify', 'edge') && Object.hasOwn(notifications, message.method) ? notifications[message.method] : null;
      try { take?.(message.params ?? null); } catch (error) { log.warn?.(`[shell] ${message.method} notification failed:`, error); }
      return;
    }
    if (hasId) {
      const call = pending.get(message.id);
      if (Object.hasOwn(message, 'result') || Object.hasOwn(message, 'error')) {
        if (!call) return; // A call already ended (its deadline passed).
        pending.delete(message.id);
        clearTimeout(call.timer);
        if (Object.hasOwn(message, 'result')) call.resolve(message.result);
        else call.reject(fail(typeof message.error?.code === 'string' ? message.error.code : 'shell_remote_error', typeof message.error?.message === 'string' ? message.error.message : ''));
        return;
      }
      const running = incoming.get(message.id);
      if (message.cancel === true) {
        if (running) { incoming.delete(message.id); running.controller.abort(fail('shell_cancelled')); running.wake?.(); }
        return;
      }
      if (Number.isSafeInteger(message.credit) && message.credit > 0) {
        if (running) { running.credit += message.credit; running.wake?.(); running.wake = null; }
        return;
      }
      endPeer(socket, 'shell_protocol', 'unreadable message from the edge: kind');
      return;
    }
    if (typeof message.push === 'string') {
      if (isRow(message.push, 'push', 'edge')) received.set(message.push, message.value ?? null);
      return;
    }
    endPeer(socket, 'shell_protocol', 'unreadable message from the edge: kind');
  };

  const accept = (socket) => {
    if (peer) { socket.destroy(); return; }
    const mine = randomBytes(32).toString('base64url');
    let stage = 'hello';
    const timer = setTimeout(() => socket.destroy(), handshakeTimeoutMs);
    timer.unref?.();
    socket.on('error', () => {});
    const reader = lineReader(socket, {
      onError: (code) => { clearTimeout(timer); if (peer?.socket === socket) endPeer(socket, code, 'unreadable message from the edge'); else socket.destroy(); },
      onLine: (message) => {
        if (stage === 'open') { dispatch(socket, message); return; }
        clearTimeout(timer);
        const theirs = message.nonce;
        if (stage !== 'hello' || message.shell !== 1 || typeof theirs !== 'string' || theirs.length !== 43
          || !sameText(message.proof ?? '', shellProof(key, 'edge', mine, theirs)) || peer) {
          // A wrong proof: nothing more is written.
          socket.destroy();
          return;
        }
        stage = 'open';
        writeLine(socket, { proof: shellProof(key, 'shell', theirs, mine) });
        reader.setLimit(MAX_LINE);
        peer = { socket };
        ended = null;
        for (const [name, value] of outgoingPushes) sendLine(socket, { push: name, value }, log);
        for (const wake of peerWaiters) wake();
        peerWaiters.clear();
      },
    });
    socket.on('close', () => { clearTimeout(timer); if (peer?.socket === socket) endPeer(socket, 'shell_peer_gone', 'the edge closed the shell channel'); });
    writeLine(socket, { shell: 1, nonce: mine });
  };

  const server = net.createServer(accept);
  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(socketPath, () => { server.off('error', reject); resolve(); });
  });
  server.unref();

  return {
    path: socketPath,
    connected: () => peer !== null,
    /** Resolves once an edge has proved the key; rejects after `timeoutMs`. */
    waitForPeer: (timeoutMs = SHELL_HANDSHAKE_TIMEOUT_MS) => (peer ? Promise.resolve() : new Promise((resolve, reject) => {
      const timer = setTimeout(() => { peerWaiters.delete(wake); reject(fail('shell_no_peer', 'the edge did not connect to the shell channel')); }, timeoutMs);
      const wake = () => { clearTimeout(timer); resolve(); };
      peerWaiters.add(wake);
    })),
    /**
     * Calls the call row `method` on the edge. `deadlineMs` is the caller's
     * deadline today (none means none added); past it the call fails with
     * `shell_deadline` and the edge is told to cancel. A dead peer fails
     * every pending call with `shell_peer_gone`.
     */
    call: (method, params = null, { deadlineMs = null } = {}) => {
      if (!isRow(method, 'call', 'shell')) return Promise.reject(fail('shell_unknown_method', `${method} is not a shell-to-edge call row`));
      if (!peer) return Promise.reject(ended ?? fail('shell_no_peer', 'no edge is connected to the shell channel'));
      const id = nextId++;
      return new Promise((resolve, reject) => {
        const call = { resolve, reject, timer: null };
        if (Number.isFinite(deadlineMs) && deadlineMs >= 0) {
          call.timer = setTimeout(() => {
            if (pending.get(id) !== call) return;
            pending.delete(id);
            send({ id, cancel: true });
            reject(fail('shell_deadline', 'the edge did not answer before the caller\'s deadline'));
          }, deadlineMs);
        }
        pending.set(id, call);
        try { send({ id, method, params, ...(call.timer ? { deadlineMs: Math.trunc(deadlineMs) } : {}) }); } catch (error) {
          pending.delete(id);
          clearTimeout(call.timer);
          reject(error);
        }
      });
    },
    /** Sends the notification row `method` to the edge. */
    notify: (method, params = null) => {
      if (!isRow(method, 'notify', 'shell')) throw fail('shell_unknown_method', `${method} is not a shell-to-edge notification row`);
      return tell({ method, params });
    },
    /** Pushes this end's value for the push row `name`; a peer that connects later gets the last one. */
    push: (name, value) => {
      if (!isRow(name, 'push', 'shell')) throw fail('shell_unknown_method', `${name} is not a shell-to-edge push row`);
      outgoingPushes.set(name, value);
      return tell({ push: name, value });
    },
    /** The last value the edge pushed for the push row `name` (`diagnostics`), or undefined. */
    lastPushed: (name) => received.get(name),
    /** Stops listening, ends the peer and removes the socket. */
    close: async () => {
      if (peer) endPeer(peer.socket, 'shell_closed', 'the shell channel was closed');
      await new Promise((resolve) => server.close(() => resolve()));
      try { fs.unlinkSync(socketPath); } catch { /* not there */ }
    },
  };
}
