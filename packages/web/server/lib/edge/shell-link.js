// The server's end of the shell channel when an app owns the edge that started
// it (`devryan-edge serve --spawn --shell`). The server connects to
// `<dir>/k.sock`, on which the edge listens, both prove the MAC key (the
// server as `server`, the edge as `relay`), and the edge passes the rows of
// SHELL_ROWS between this link and the app (crates/edge/src/relay.rs). The
// lines are the shell channel's (shell-channel.js), with this end in the
// edge's place: it starts the `from: 'edge'` rows and answers the
// `from: 'shell'` ones.
import { randomBytes } from 'node:crypto';
import net from 'node:net';
import path from 'node:path';
import { MAX_LINE, SHELL_HANDSHAKE_TIMEOUT_MS, isRow, lineReader, sameText, sendLine, shellProof, writeLine } from './shell-channel.js';

export const SHELL_LINK_SOCKET = 'k.sock';
/** Items the app may send of a stream before this end has taken one (shell.rs STREAM_WINDOW). */
const STREAM_WINDOW = 8;

const fail = (code, message = code) => Object.assign(new Error(message), { code });

/**
 * Connects to the edge's relay. `handlers` answer the app's call rows and
 * `notifications` take its notification rows. Rejects with
 * `shell_link_unavailable` or `shell_proof_invalid`; once the link ends, every
 * pending call and stream ends with `shell_peer_gone` and later ones are refused.
 * `received` keeps the app's pushed values; `onEnd(error)` hears the link's end.
 */
export async function connectShellLink({ dir, key, handlers = {}, notifications = {}, log = console, handshakeTimeoutMs = SHELL_HANDSHAKE_TIMEOUT_MS, received = new Map(), onEnd } = {}) {
  for (const [names, kind] of [[handlers, 'call'], [notifications, 'notify']]) {
    for (const name of Object.keys(names)) if (!isRow(name, kind, 'shell')) throw fail('shell_unknown_method', `${name} is not a shell-to-edge ${kind} row`);
  }
  const socket = net.createConnection(path.join(dir, SHELL_LINK_SOCKET));
  // What this end started: id -> { take(message), end(error) }; what the app started: the ids still wanted.
  const pending = new Map();
  const incoming = new Set();
  let nextId = 1;
  let ended = null;

  const end = (error) => {
    if (ended) return;
    ended = error;
    socket.destroy();
    incoming.clear();
    const waiting = [...pending.values()];
    pending.clear();
    onEnd?.(error);
    for (const call of waiting) call.end(error);
  };

  const answer = async (id, method, params) => {
    const refuse = (error) => writeLine(socket, { id, error: { code: typeof error?.code === 'string' ? error.code : 'shell_handler_failed', message: error instanceof Error ? error.message : String(error) } });
    if (!isRow(method, 'call', 'shell')) { refuse(fail('shell_unknown_method', `${method} is not a shell-to-edge call row`)); return; }
    if (!Object.hasOwn(handlers, method)) { refuse(fail('shell_no_handler', `the server has no handler for ${method}`)); return; }
    incoming.add(id);
    let reply;
    try {
      const value = await handlers[method](params ?? null);
      reply = () => writeLine(socket, { id, result: value ?? null });
    } catch (error) { reply = () => refuse(error); }
    if (!incoming.delete(id)) return;
    try { reply(); } catch (error) { refuse(error); }
  };

  const dispatch = (message) => {
    const { id, method } = message;
    const invalid = () => end(fail('shell_protocol', 'unreadable message from the edge'));
    if (id !== undefined && !Number.isSafeInteger(id)) { invalid(); return; }
    if (method !== undefined) {
      if (typeof method !== 'string') { invalid(); return; }
      if (id !== undefined) { void answer(id, method, message.params); return; }
      const take = isRow(method, 'notify', 'shell') && Object.hasOwn(notifications, method) ? notifications[method] : null;
      try { take?.(message.params ?? null); } catch (error) { log.warn?.(`[shell] ${method} notification failed:`, error); }
      return;
    }
    if (id !== undefined) {
      if (message.cancel === true) incoming.delete(id);
      // An answer to a call this end gave up on is dropped.
      else pending.get(id)?.take(message);
      return;
    }
    if (typeof message.push !== 'string') { invalid(); return; }
    if (isRow(message.push, 'push', 'shell')) received.set(message.push, message.value ?? null);
  };

  await new Promise((resolve, reject) => {
    const mine = randomBytes(32).toString('base64url');
    let theirs = null;
    let open = false;
    const refused = (code, message) => { clearTimeout(timer); socket.destroy(); reject(fail(code, message)); };
    const timer = setTimeout(() => refused('shell_link_unavailable', 'the edge did not answer the server\'s handshake'), handshakeTimeoutMs);
    const reader = lineReader(socket, {
      onError: (code) => { if (open) end(fail(code, 'unreadable message from the edge')); else refused('shell_link_unavailable', 'unreadable handshake from the edge'); },
      onLine: (message) => {
        if (open) { dispatch(message); return; }
        if (theirs === null) {
          if (message.shell !== 1 || typeof message.nonce !== 'string' || message.nonce.length !== 43) { refused('shell_link_unavailable', 'unreadable handshake from the edge'); return; }
          theirs = message.nonce;
          writeLine(socket, { shell: 1, nonce: mine, proof: shellProof(key, 'server', theirs, mine) });
          return;
        }
        if (!sameText(message.proof ?? '', shellProof(key, 'relay', mine, theirs))) { refused('shell_proof_invalid', 'the edge did not prove the key'); return; }
        open = true;
        clearTimeout(timer);
        reader.setLimit(MAX_LINE);
        resolve();
      },
    });
    socket.on('error', (error) => { if (!open) refused('shell_link_unavailable', `the edge's shell socket: ${error.code ?? 'failed'}`); });
    socket.on('close', () => { if (open) end(fail('shell_peer_gone', 'the edge closed the shell link')); else refused('shell_link_unavailable', 'the edge closed the shell link'); });
  });

  const assertRow = (method, kind) => { if (!isRow(method, kind, 'edge')) throw fail('shell_unknown_method', `${method} is not an edge-to-shell ${kind} row`); };
  const remoteError = (error) => fail(typeof error?.code === 'string' ? error.code : 'shell_remote_error', typeof error?.message === 'string' ? error.message : '');

  return {
    connected: () => ended === null,
    /** Calls the call row `method` on the app, or on the edge where it is the edge's; no deadline is added (no caller has one today). */
    call: async (method, params = null) => {
      if (!isRow(method, 'call', 'server')) assertRow(method, 'call');
      if (ended) throw ended;
      const id = nextId++;
      return new Promise((resolve, reject) => {
        pending.set(id, {
          take: (message) => {
            pending.delete(id);
            if (Object.hasOwn(message, 'result')) resolve(message.result);
            else reject(remoteError(message.error));
          },
          end: reject,
        });
        try { writeLine(socket, { id, method, params }); } catch (error) {
          pending.delete(id);
          reject(error);
        }
      });
    },
    /**
     * Opens the stream row `method`: `{ contentType, body }`, `body` an async
     * iterable of Buffers that grants the app one more item for each it hands
     * out. An aborted `signal` or a reader that stops cancels it.
     */
    stream: async (method, params = null, { signal } = {}) => {
      assertRow(method, 'stream');
      signal?.throwIfAborted();
      if (ended) throw ended;
      const id = nextId++;
      const items = [];
      // Why the stream is over: `{ error }`, with none for the app's own end.
      let over = null;
      let wake = null;
      let opened;
      const finish = (error) => {
        if (over) return;
        over = { error };
        pending.delete(id);
        signal?.removeEventListener('abort', aborted);
        opened.reject(error ?? fail('shell_protocol', 'the stream ended before it opened'));
        wake?.();
      };
      const cancel = (error) => {
        if (over) return;
        writeLine(socket, { id, cancel: true });
        finish(error);
      };
      const aborted = () => { items.length = 0; cancel(signal.reason); };
      const opening = new Promise((resolve, reject) => { opened = { resolve, reject }; });
      pending.set(id, {
        take: (message) => {
          if (Object.hasOwn(message, 'result')) opened.resolve(message.result);
          else if (Object.hasOwn(message, 'item')) { items.push(Buffer.from(String(message.item?.bytes ?? ''), 'base64')); wake?.(); }
          else finish(message.end === true ? undefined : remoteError(message.error));
        },
        end: finish,
      });
      signal?.addEventListener('abort', aborted, { once: true });
      try { writeLine(socket, { id, method, params, stream: true, window: STREAM_WINDOW }); } catch (error) { finish(error); }
      const { contentType = null } = (await opening) ?? {};
      return {
        contentType,
        body: (async function* read() {
          try {
            for (;;) {
              if (items.length) {
                const item = items.shift();
                if (!over) writeLine(socket, { id, credit: 1 });
                yield item;
              } else if (over) {
                if (over.error) throw over.error;
                return;
              } else await new Promise((resolve) => { wake = resolve; });
            }
          } finally { cancel(); }
        })(),
      };
    },
    notify: (method, params = null) => { assertRow(method, 'notify'); return ended ? false : sendLine(socket, { method, params }, log); },
    push: (name, value) => { assertRow(name, 'push'); return ended ? false : sendLine(socket, { push: name, value }, log); },
    /** The app's last value for the push row `name` (`window.focused`), or undefined. */
    lastPushed: (name) => received.get(name),
    /** Ends the link once everything written has been handed to the edge. */
    close: () => new Promise((resolve) => {
      if (ended) { resolve(); return; }
      socket.once('close', () => resolve());
      socket.end();
    }),
  };
}

/** How long after a refused connection the next one is tried. */
const RELINK_DELAY_MS = 250;

/**
 * `connectShellLink` for the life of the server: a link that is lost while the
 * edge lives is made again, so it costs the calls that were open and nothing
 * else. What is asked or told meanwhile waits for the connection being made;
 * the app's pushed values stay. If the edge is gone there is nothing to
 * connect to: calls fail as on an ended link, and the watchdog or the edge
 * ends the server (main.rs RELINK_TIMEOUT).
 */
export async function keepShellLink(options, { delayMs = RELINK_DELAY_MS } = {}) {
  const { log = console } = options;
  const received = new Map();
  let link = null;
  let connecting = null;
  let retry;
  let closed = false;
  const connect = () => {
    connecting = connectShellLink({ ...options, received, onEnd: (error) => {
      if (closed) return;
      log.warn?.(`[shell] the link to the app ended (${error.code}); connecting again`);
      relink();
    } });
    return connecting;
  };
  const relink = () => {
    const attempt = connect();
    attempt.then((next) => {
      link = next;
      // Unless it has ended already, and the next one is being made.
      if (connecting === attempt) connecting = null;
      if (closed) void link.close();
    }, () => {
      connecting = null;
      if (closed) return;
      retry = setTimeout(relink, delayMs);
      retry.unref();
    });
  };
  const first = connect();
  link = await first;
  if (connecting === first) connecting = null;
  // The link to use once the connection being made, if any, has settled.
  const settled = async () => { while (connecting) await connecting.catch(() => {}); return link; };
  const using = async (run) => run(connecting ? await settled() : link);
  const tell = (run) => { if (!connecting) return run(link); using(run).catch(() => {}); return true; };
  return {
    connected: () => link.connected(),
    call: (...args) => using((current) => current.call(...args)),
    stream: (...args) => using((current) => current.stream(...args)),
    notify: (...args) => tell((current) => current.notify(...args)),
    push: (...args) => tell((current) => current.push(...args)),
    lastPushed: (name) => received.get(name),
    close: async () => {
      closed = true;
      clearTimeout(retry);
      if (!connecting) await link.close();
    },
  };
}
