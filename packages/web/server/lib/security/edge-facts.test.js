import { createHmac } from 'node:crypto';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import {
  clientIp,
  createEdgeServer,
  isEncryptedSocket,
  isLoopbackPeer,
  listenAddress,
  localPort,
  peerAddress,
  reportEdgeRefusal,
  verifyEdgeFacts,
} from './edge-facts.js';

const KEY = Buffer.alloc(32, 0x5a);
// The vector `the_header_matches_the_shared_vector` pins in crates/edge/src/facts.rs.
const SHARED_JSON = '{"peer":{"address":"::ffff:127.0.0.1","port":5000,"family":"IPv6"},"local":{"address":"127.0.0.1","port":3000},"listen":{"address":"0.0.0.0","port":3000},"tls":false,"conn":4,"seq":2}';
const SHARED_VALUE = '1.eyJwZWVyIjp7ImFkZHJlc3MiOiI6OmZmZmY6MTI3LjAuMC4xIiwicG9ydCI6NTAwMCwiZmFtaWx5IjoiSVB2NiJ9LCJsb2NhbCI6eyJhZGRyZXNzIjoiMTI3LjAuMC4xIiwicG9ydCI6MzAwMH0sImxpc3RlbiI6eyJhZGRyZXNzIjoiMC4wLjAuMCIsInBvcnQiOjMwMDB9LCJ0bHMiOmZhbHNlLCJjb25uIjo0LCJzZXEiOjJ9.LjcoZBNr-ohvHGEvy1VC5IB4vU8jLu-udvuL_QMaWUw';

// Each call is a new edge connection unless the test names one: the edge never numbers two connections alike.
let lastConnection = 100;
const factsJson = ({ peer = '192.168.1.20', port = 51000, conn = ++lastConnection, seq = 1, listen = '0.0.0.0' } = {}) => JSON.stringify({
  peer: { address: peer, port, family: peer.includes(':') ? 'IPv6' : 'IPv4' },
  local: { address: '192.168.1.5', port: 3000 },
  listen: { address: listen, port: 3000 },
  tls: false,
  conn,
  seq,
});
const sign = (json, method, target, key = KEY) => {
  const mac = createHmac('sha256', key).update(Buffer.concat([Buffer.from(`devryan-edge-facts\n${json}\n${method} `), Buffer.from(target, 'latin1')])).digest();
  return `1.${Buffer.from(json).toString('base64url')}.${mac.toString('base64url')}`;
};
const fakeRequest = (method, url, headers) => {
  const rawHeaders = headers.flat();
  const lower = {};
  for (const [name, value] of headers) lower[name.toLowerCase()] = value;
  return { method, url, rawHeaders, headers: lower, socket: {} };
};

const cleanups = [];
afterEach(async () => { while (cleanups.length) await cleanups.pop()(); });

const listen = async (server) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'dre-test-'));
  const socket = path.join(dir, 'c.sock');
  await new Promise(resolve => server.listen(socket, resolve));
  cleanups.push(async () => {
    server.closeAllConnections?.();
    await new Promise(resolve => server.close(resolve));
    fs.rmSync(socket, { force: true });
    fs.rmdirSync(dir);
  });
  return socket;
};
/** Writes raw bytes and reads until the server closes or `until` matches. */
const exchange = (socket, bytes, until) => new Promise((resolve, reject) => {
  const connection = net.createConnection(socket);
  let received = '';
  const done = () => { connection.destroy(); resolve(received); };
  connection.on('data', chunk => { received += chunk.toString('latin1'); if (until?.test(received)) done(); });
  connection.on('end', done);
  connection.on('close', () => resolve(received));
  connection.on('error', reject);
  connection.write(bytes);
});

describe('edge facts', () => {
  it('verifies the vector the Rust edge signs', () => {
    const req = fakeRequest('GET', '/a?b=%C3%A9', [['Host', 'x'], ['X-DevRyan-Edge-Facts', SHARED_VALUE]]);
    expect(sign(SHARED_JSON, 'GET', '/a?b=%C3%A9')).toBe(SHARED_VALUE);
    expect(verifyEdgeFacts(req, KEY)).toBeNull();
    expect(peerAddress(req)).toBe('::ffff:127.0.0.1');
    expect(isLoopbackPeer(req)).toBe(true);
    expect(localPort(req)).toBe(3000);
    expect(listenAddress(req)).toEqual({ address: '0.0.0.0', port: 3000 });
    expect(isEncryptedSocket(req)).toBe(false);
    expect(req.headers['x-devryan-edge-facts']).toBeUndefined();
    expect(req.rawHeaders).toEqual(['Host', 'x']);
    expect(Object.isFrozen(req.edgeFacts.peer)).toBe(true);
  });

  it('refuses a missing, repeated, forged, re-targeted or replayed header', () => {
    const value = sign(factsJson(), 'GET', '/');
    const cases = [
      [fakeRequest('GET', '/', [['Host', 'x']]), 'edge_facts_missing'],
      [fakeRequest('GET', '/', [['X-DevRyan-Edge-Facts', value], ['x-devryan-edge-facts', value]]), 'edge_facts_repeated'],
      [fakeRequest('GET', '/', [['X-DevRyan-Edge-Facts', sign(factsJson(), 'GET', '/', Buffer.alloc(32, 1))]]), 'edge_facts_mac'],
      [fakeRequest('GET', '/admin', [['X-DevRyan-Edge-Facts', value]]), 'edge_facts_mac'],
      [fakeRequest('POST', '/', [['X-DevRyan-Edge-Facts', value]]), 'edge_facts_mac'],
      [fakeRequest('GET', '/', [['X-DevRyan-Edge-Facts', `1.${Buffer.from(factsJson({ peer: '127.0.0.1' })).toString('base64url')}.${value.split('.')[2]}`]]), 'edge_facts_mac'],
      [fakeRequest('GET', '/', [['X-DevRyan-Edge-Facts', 'garbage']]), 'edge_facts_malformed'],
    ];
    for (const [req, reason] of cases) {
      expect(verifyEdgeFacts(req, KEY)).toBe(reason);
      expect(req.edgeFacts).toBeUndefined();
    }
    const socket = {};
    const first = { ...fakeRequest('GET', '/', [['X-DevRyan-Edge-Facts', sign(factsJson({ seq: 2, conn: 5 }), 'GET', '/')]]), socket };
    const replay = { ...fakeRequest('GET', '/', [['X-DevRyan-Edge-Facts', sign(factsJson({ seq: 2, conn: 5 }), 'GET', '/')]]), socket };
    const older = { ...fakeRequest('GET', '/', [['X-DevRyan-Edge-Facts', sign(factsJson({ seq: 1, conn: 5 }), 'GET', '/')]]), socket };
    const otherConnection = { ...fakeRequest('GET', '/', [['X-DevRyan-Edge-Facts', sign(factsJson({ seq: 3, conn: 9 }), 'GET', '/')]]), socket };
    expect(verifyEdgeFacts(first, KEY)).toBeNull();
    expect(verifyEdgeFacts(replay, KEY)).toBe('edge_facts_replayed');
    expect(verifyEdgeFacts(older, KEY)).toBe('edge_facts_replayed');
    expect(verifyEdgeFacts(otherConnection, KEY)).toBe('edge_facts_connection');
    // A header carried to another connection: its number was first seen on another socket.
    const carried = sign(factsJson({ conn: 7 }), 'GET', '/');
    expect(verifyEdgeFacts({ ...fakeRequest('GET', '/', [['X-DevRyan-Edge-Facts', carried]]), socket: {} }, KEY)).toBeNull();
    const elsewhere = { ...fakeRequest('GET', '/', [['Host', 'other'], ['X-DevRyan-Edge-Facts', carried]]), socket: {} };
    expect(verifyEdgeFacts(elsewhere, KEY)).toBe('edge_facts_connection_reused');
    expect(elsewhere.edgeFacts).toBeUndefined();
    // Another edge (another key) numbers its own connections from 1 again.
    const otherKey = Buffer.alloc(32, 0x33);
    expect(verifyEdgeFacts({ ...fakeRequest('GET', '/', [['X-DevRyan-Edge-Facts', sign(factsJson({ conn: 7 }), 'GET', '/', otherKey)]]), socket: {} }, otherKey)).toBeNull();
  });

  it('reports a LAN peer behind the edge as remote, and X-Forwarded-For only through clientIp', () => {
    const req = fakeRequest('GET', '/', [['X-Forwarded-For', '127.0.0.1'], ['X-DevRyan-Edge-Facts', sign(factsJson(), 'GET', '/')]]);
    req.socket = { remoteAddress: '127.0.0.1', localPort: 1 };
    expect(verifyEdgeFacts(req, KEY)).toBeNull();
    expect(peerAddress(req)).toBe('192.168.1.20');
    expect(isLoopbackPeer(req)).toBe(false);
    expect(localPort(req)).toBe(3000);
    expect(clientIp(req)).toBe('127.0.0.1');
  });

  it('falls back to the socket for a server not behind the edge', () => {
    const req = { headers: {}, socket: { remoteAddress: '::ffff:127.0.0.2', localPort: 4100, encrypted: true, server: { address: () => ({ address: '127.0.0.1', port: 4100 }) } } };
    expect(peerAddress(req)).toBe('::ffff:127.0.0.2');
    expect(isLoopbackPeer(req)).toBe(true);
    expect(localPort(req)).toBe(4100);
    expect(listenAddress(req)).toEqual({ address: '127.0.0.1', port: 4100 });
    expect(isEncryptedSocket(req)).toBe(true);
    expect(clientIp(req)).toBe('::ffff:127.0.0.2');
  });

  it('runs no request, Expect or upgrade listener for a request without valid facts', async () => {
    const reached = [];
    const refused = [];
    const server = createEdgeServer((req, res) => { reached.push(`request ${req.url}`); res.end('ok'); }, { key: KEY, onRefused: reason => refused.push(reason) });
    server.prependListener('request', req => reached.push(`prepended ${req.url}`));
    server.on('upgrade', (req, socket) => { reached.push(`upgrade ${req.url}`); socket.end('HTTP/1.1 101 Switching Protocols\r\n\r\n'); });
    server.on('checkContinue', (req, res) => { reached.push(`continue ${req.url}`); res.end('ok'); });
    const socket = await listen(server);

    const bare = await exchange(socket, 'GET /a HTTP/1.1\r\nHost: x\r\n\r\n');
    const forged = await exchange(socket, `GET /b HTTP/1.1\r\nHost: x\r\nX-DevRyan-Edge-Facts: ${sign(factsJson(), 'GET', '/b', Buffer.alloc(32, 1))}\r\n\r\n`);
    const upgrade = await exchange(socket, 'GET /c HTTP/1.1\r\nHost: x\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n');
    const expectation = await exchange(socket, 'POST /d HTTP/1.1\r\nHost: x\r\nContent-Length: 2\r\nExpect: 100-continue\r\n\r\n');
    for (const answer of [bare, forged, upgrade, expectation]) expect(answer).toMatch(/^HTTP\/1\.1 400 Bad Request\r\n/);
    expect(reached).toEqual([]);
    expect(refused).toEqual(['edge_facts_missing', 'edge_facts_mac', 'edge_facts_missing', 'edge_facts_missing']);

    // What an entry passes as onRefused: a warning and a journal event, each with the code only.
    const journal = [];
    const warnings = [];
    const report = reportEdgeRefusal({ record: entry => journal.push(entry), warn: line => warnings.push(line) });
    for (const reason of refused) report(reason);
    expect(journal).toEqual(refused.map(reason => ({ type: 'lifecycle', event: 'edge_facts_invalid', payload: { reason } })));
    expect(warnings).toEqual(refused.map(reason => `[edge] request refused: ${reason}`));
    expect(() => reportEdgeRefusal({ record: () => { throw new Error('journal closed'); }, warn: () => {} })('edge_facts_mac')).not.toThrow();

    const good = await exchange(socket, `GET /e HTTP/1.1\r\nHost: x\r\nConnection: close\r\nX-DevRyan-Edge-Facts: ${sign(factsJson(), 'GET', '/e')}\r\n\r\n`);
    expect(good).toMatch(/^HTTP\/1\.1 200 OK\r\n[\s\S]*\r\n\r\nok$/);
    const goodUpgrade = await exchange(socket, `GET /f HTTP/1.1\r\nHost: x\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nX-DevRyan-Edge-Facts: ${sign(factsJson(), 'GET', '/f')}\r\n\r\n`, /\r\n\r\n/);
    expect(goodUpgrade).toMatch(/^HTTP\/1\.1 101 /);
    expect(reached).toEqual(['prepended /e', 'request /e', 'upgrade /f']);
  });

  it('accepts a head at Node limits plus the facts header, as the edge forwards it', async () => {
    const server = createEdgeServer((req, res) => res.end(String(req.rawHeaders.length / 2)), { key: KEY });
    const socket = await listen(server);
    const target = '/big';
    // 1000 client headers (Host, Connection and 998 more), whose target, names and
    // trimmed values come to 16,383 bytes: one under Node's limit.
    const headers = [['Host', 'x'], ['Connection', 'close'], ...Array.from({ length: 998 }, (_, index) => [`h${index}`, 'v'])];
    const used = target.length + headers.reduce((sum, [name, value]) => sum + name.length + value.length, 0);
    headers[2][1] += 'a'.repeat(16383 - used);
    const head = `GET ${target} HTTP/1.1\r\n${headers.map(([name, value]) => `${name}: ${value}`).join('\r\n')}\r\nX-DevRyan-Edge-Facts: ${sign(factsJson(), 'GET', target)}\r\n\r\n`;
    const answer = await exchange(socket, head);
    expect(answer).toMatch(/^HTTP\/1\.1 200 OK\r\n/);
    expect(answer.endsWith('\r\n\r\n1000')).toBe(true);
    // One header more than the edge forwards is refused by the server too.
    headers.push(['h-extra', 'v']);
    const over = `GET ${target} HTTP/1.1\r\n${headers.map(([name, value]) => `${name}: ${value}`).join('\r\n')}\r\nX-DevRyan-Edge-Facts: ${sign(factsJson(), 'GET', target)}\r\n\r\n`;
    expect(await exchange(socket, over)).toMatch(/^HTTP\/1\.1 431 /);
  });

  it('refuses a key that is not 32 bytes', () => {
    expect(() => createEdgeServer(() => {}, { key: Buffer.alloc(16) })).toThrow('edge_key_invalid');
  });
});
