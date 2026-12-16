// The server's side of the Rust edge's socket facts (packages/native/crates/edge,
// design X4a §2.2; packages/web/server/lib/edge/DOCUMENTATION.md). Behind the
// edge every connection arrives on a private Unix socket, so the socket itself
// says nothing about the client. The edge adds one signed header as the last
// line of every request head:
//
//   X-DevRyan-Edge-Facts: 1.<base64url(json)>.<base64url(HMAC-SHA256(key, "devryan-edge-facts\n" + json + "\n" + method + " " + target))>
//
// `createEdgeServer` verifies it before any route handler or upgrade listener
// runs, removes it from the request, and freezes what it says on
// `req.edgeFacts`. Every site that used to read the socket reads these
// accessors instead (the source scan in edge-facts-sites.test.js keeps it that way).
import { createHmac, timingSafeEqual } from 'node:crypto';
import http from 'node:http';

export const EDGE_FACTS_HEADER = 'x-devryan-edge-facts';
const DOMAIN = 'devryan-edge-facts\n';
/** Node's limits (measured on Electron 44's bundled Node and a newer one), which the edge enforces on the client's head: 16 KiB of
 * target, names and trimmed values, and 1,000 headers (with `maxHeadersCount`
 * unset, more fail as HPE_HEADER_OVERFLOW; measured). */
export const NODE_MAX_HEADER_SIZE = 16 * 1024;
export const NODE_MAX_HEADERS_COUNT = 1000;
/** The facts header's bound (`facts::MAX_HEADER_BYTES` in the edge). */
export const EDGE_FACTS_MAX_BYTES = 1024;
/** What a request without valid facts gets; no handler or listener runs. */
const REFUSAL = 'HTTP/1.1 400 Bad Request\r\nConnection: close\r\nContent-Length: 0\r\n\r\n';

const lastSeq = new WeakMap();
const connectionIds = new WeakMap();
// Per key (one edge's life): every connection number already bound to a socket, as a bit set.
// The edge numbers its connections from 1 up, so a number seen on one socket and then
// presented on another is a header carried from one connection to the next: refused.
const boundConnections = new WeakMap();
/** The largest connection number taken; the edge would need this many connections first. */
const MAX_CONNECTION = 2 ** 31;

/** Binds `conn` to its first socket; false when another socket already had it. */
const bindConnection = (key, conn) => {
  let bits = boundConnections.get(key);
  const byte = Math.floor(conn / 8), bit = 1 << (conn % 8);
  if (!bits || byte >= bits.length) {
    const grown = new Uint8Array(Math.max(byte + 1, (bits?.length ?? 64) * 2));
    if (bits) grown.set(bits);
    bits = grown;
    boundConnections.set(key, bits);
  }
  if (bits[byte] & bit) return false;
  bits[byte] |= bit;
  return true;
};

const isObject = value => value !== null && typeof value === 'object' && !Array.isArray(value);
const isPort = value => Number.isSafeInteger(value) && value >= 0 && value <= 65535;
const isAddress = value => typeof value === 'string' && value.length > 0 && value.length <= 64;

const validFacts = value => isObject(value)
  && isObject(value.peer) && isAddress(value.peer.address) && isPort(value.peer.port)
  && (value.peer.family === 'IPv4' || value.peer.family === 'IPv6')
  && isObject(value.local) && isAddress(value.local.address) && isPort(value.local.port)
  && isObject(value.listen) && isAddress(value.listen.address) && isPort(value.listen.port)
  && value.tls === false && Number.isSafeInteger(value.conn) && value.conn > 0
  && Number.isSafeInteger(value.seq) && value.seq > 0;

const deepFreeze = value => {
  for (const nested of Object.values(value)) if (isObject(nested)) deepFreeze(nested);
  return Object.freeze(value);
};

/** Removes every header named `x-devryan-edge-*` from both header views. */
const removeEdgeHeaders = req => {
  for (const name of Object.keys(req.headers)) if (name.startsWith('x-devryan-edge-')) delete req.headers[name];
  const raw = req.rawHeaders;
  for (let index = raw.length - 2; index >= 0; index -= 2) {
    if (String(raw[index]).toLowerCase().startsWith('x-devryan-edge-')) raw.splice(index, 2);
  }
};

/**
 * Checks the facts header of `req` against `key`: one header, a MAC over its
 * JSON and this request's method and target, a sequence that grows on its
 * connection, and a connection number no other socket presented first. On success the header is gone from the request and the facts
 * are frozen on `req.edgeFacts`; on failure the reason is returned.
 */
export function verifyEdgeFacts(req, key) {
  const values = [];
  const raw = req.rawHeaders ?? [];
  for (let index = 0; index < raw.length; index += 2) {
    if (String(raw[index]).toLowerCase() === EDGE_FACTS_HEADER) values.push(String(raw[index + 1]));
  }
  if (values.length !== 1) return values.length === 0 ? 'edge_facts_missing' : 'edge_facts_repeated';
  const parts = values[0].split('.');
  if (parts.length !== 3 || parts[0] !== '1') return 'edge_facts_malformed';
  let json;
  try { json = Buffer.from(parts[1], 'base64url').toString('utf8'); } catch { return 'edge_facts_malformed'; }
  const target = Buffer.from(String(req.url ?? ''), 'latin1');
  const message = Buffer.concat([Buffer.from(DOMAIN + json + '\n' + String(req.method ?? '') + ' ', 'utf8'), target]);
  const expected = createHmac('sha256', key).update(message).digest();
  let given;
  try { given = Buffer.from(parts[2], 'base64url'); } catch { return 'edge_facts_malformed'; }
  if (given.length !== expected.length || !timingSafeEqual(given, expected)) return 'edge_facts_mac';
  let facts;
  try { facts = JSON.parse(json); } catch { return 'edge_facts_malformed'; }
  if (!validFacts(facts)) return 'edge_facts_malformed';
  const socket = req.socket;
  if (socket) {
    const known = connectionIds.get(socket);
    if (known !== undefined && known !== facts.conn) return 'edge_facts_connection';
    if (facts.seq <= (lastSeq.get(socket) ?? 0)) return 'edge_facts_replayed';
    if (known === undefined && (facts.conn > MAX_CONNECTION || !bindConnection(key, facts.conn))) return 'edge_facts_connection_reused';
    connectionIds.set(socket, facts.conn);
    lastSeq.set(socket, facts.seq);
  }
  removeEdgeHeaders(req);
  Object.defineProperty(req, 'edgeFacts', { value: deepFreeze(facts), enumerable: false, writable: false, configurable: false });
  return null;
}

const refuseSocket = socket => {
  try { socket.end(REFUSAL); } catch { /* already gone */ }
  setImmediate(() => { try { socket.destroy(); } catch { /* already gone */ } });
};

/** Events that carry a request to the server's listeners. */
const REQUEST_EVENTS = new Set(['request', 'checkContinue', 'checkExpectation']);
const SOCKET_EVENTS = new Set(['upgrade', 'connect']);

/**
 * The server every entry listens with behind the edge. Every listener of a
 * request, an `Expect` check, an upgrade or a CONNECT (including listeners
 * added later or prepended) runs only for a request whose facts verified: the
 * check sits in the server's own `emit`. Any other request is answered 400
 * and its connection closed. `onRefused(reason)` is told why, never the header.
 */
export function createEdgeServer(app, { key, onRefused } = {}) {
  if (!Buffer.isBuffer(key) || key.length !== 32) throw Object.assign(new Error('edge_key_invalid'), { code: 'edge_key_invalid' });
  // The edge enforces Node's own limits on the client's head; the server
  // allows exactly one more header and the facts header's bytes on top.
  const server = http.createServer({ maxHeaderSize: NODE_MAX_HEADER_SIZE + EDGE_FACTS_MAX_BYTES });
  server.maxHeadersCount = NODE_MAX_HEADERS_COUNT + 1;
  const emit = server.emit;
  server.emit = function emitAfterFacts(event, ...args) {
    if (REQUEST_EVENTS.has(event) || SOCKET_EVENTS.has(event)) {
      const [req, target] = args;
      const reason = req?.edgeFacts ? null : verifyEdgeFacts(req, key);
      if (reason) {
        onRefused?.(reason);
        if (SOCKET_EVENTS.has(event)) refuseSocket(target);
        else {
          target.shouldKeepAlive = false;
          target.writeHead(400, { Connection: 'close', 'Content-Length': '0' }).end();
        }
        return true;
      }
    }
    return emit.call(this, event, ...args);
  };
  if (app) server.on('request', app);
  return server;
}

/**
 * An entry's `onRefused`: one warning line and one diagnostic-journal event
 * `edge_facts_invalid` (`record`, when the entry has a journal), both with the
 * reason code only, never the header. A journal failure does not stop the refusal.
 */
export const reportEdgeRefusal = ({ record, warn = console.warn } = {}) => (reason) => {
  warn(`[edge] request refused: ${reason}`);
  try { record?.({ type: 'lifecycle', event: 'edge_facts_invalid', payload: { reason } }); } catch { /* best effort */ }
};

const facts = req => req?.edgeFacts;
const socketOf = req => req?.socket ?? req?.connection;

/** The client's address as Node writes `socket.remoteAddress`; behind the edge, from its facts. */
export const peerAddress = req => facts(req)?.peer.address ?? socketOf(req)?.remoteAddress;

/** True when the client connected from 127.0.0.0/8 or ::1 (or their mapped forms). */
export const isLoopbackPeer = req => {
  const address = String(peerAddress(req) ?? '').replace(/^::ffff:/, '');
  return address === '::1' || /^127(?:\.\d{1,3}){3}$/.test(address);
};

/** The public port the client connected to. */
export const localPort = req => facts(req)?.local.port ?? socketOf(req)?.localPort;

/** The public listener's address and port (`server.address()` before the edge). */
export const listenAddress = req => {
  if (facts(req)) return { address: facts(req).listen.address, port: facts(req).listen.port };
  const address = socketOf(req)?.server?.address?.();
  return address && typeof address === 'object' ? { address: address.address, port: address.port } : undefined;
};

/** Whether the client's connection was TLS (never, today: no listener terminates TLS). */
export const isEncryptedSocket = req => (facts(req) ? facts(req).tls === true : socketOf(req)?.encrypted === true);

/**
 * The client address as Express computes `req.ip` under `trust proxy: true`:
 * the leftmost `X-Forwarded-For` entry, else the peer address.
 */
export const clientIp = req => {
  const forwarded = req?.headers?.['x-forwarded-for'];
  if (typeof forwarded === 'string' && forwarded.trim()) return forwarded.split(',')[0].trim();
  return peerAddress(req) ?? '';
};
