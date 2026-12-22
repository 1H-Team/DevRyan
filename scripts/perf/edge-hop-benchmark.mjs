#!/usr/bin/env node
// What the edge's hop costs (design X4a §4.3, M1 to M3; packages/native/DOCUMENTATION.md,
// devryan-edge). One child process serves the same handler twice: directly on loopback TCP
// (the direct arm, as a server listened before X4b) and behind its own held devryan-edge
// (lib/edge/held.js, the product's start path: createEdgeServer on the private socket, the
// facts verified per request). The parent is the client:
//   M1  GET /api/session on one keep-alive connection per arm, alternating, ROUNDS each (warm),
//       and COLD times on a new connection each (connect, request and response: cold);
//   M2  two simultaneous subscriptions (SSE and a WebSocket) per arm to one broadcast: each
//       event goes to all four at the same instant, and the per-event difference between the
//       edge's arrival and the direct arm's, matched by id, is the added latency;
//   M3  a 40 MiB response per arm, alternating, and the edge's RSS idle and with 300 open
//       connections, beside the child's (the whole tree behind the public port is both).
// The handler is a stand-in (fixed JSON, a timer broadcast), so the numbers are the hop's
// own cost, not the server's. Run it on a quiet machine (HEAVY_EXCLUSIVE=1 through the
// heavy-slot queue in the refactor program); the load average is reported with the result.
//
//   node scripts/perf/edge-hop-benchmark.mjs [--rounds 300] [--cold 100] [--events 200] [--json FILE]
import { execFileSync, fork } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import { fileURLToPath } from 'node:url';

const argv = process.argv.slice(2);
const option = (name, fallback) => { const index = argv.indexOf(name); return index >= 0 ? argv[index + 1] : fallback; };
const SESSION_BODY = JSON.stringify(Array.from({ length: 20 }, (_, index) => ({ id: `ses_${index}`, title: `Session ${index}`, time: { created: 1, updated: 2 } })));
const BIG_BYTES = 40 * 1024 * 1024;
const WS_GUID = '258EAFA5-E914-47DA-95CA-C5AB0DC11B65';

// ---- the child: one handler, two listeners ----
async function child() {
  const { createEdgeServer } = await import('../../packages/web/server/lib/security/edge-facts.js');
  const { edgeRequestSocket, validateEdgeOptions } = await import('../../packages/web/server/lib/edge/child.js');
  const { startBehindEdge } = await import('../../packages/web/server/lib/edge/held.js');
  const streams = new Set();
  const sockets = new Set();
  const big = Buffer.alloc(BIG_BYTES, 0x61);
  const handler = (req, res) => {
    if (req.url === '/api/session') { res.setHeader('Content-Type', 'application/json'); res.end(SESSION_BODY); return; }
    if (req.url === '/big') { res.setHeader('Content-Length', String(big.length)); res.end(big); return; }
    if (req.url === '/sse') {
      res.writeHead(200, { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-cache' });
      res.write(': ready\n\n');
      streams.add(res);
      req.on('close', () => streams.delete(res));
      return;
    }
    res.statusCode = 404; res.end();
  };
  const upgrade = (req, socket) => {
    const accept = createHash('sha1').update(`${req.headers['sec-websocket-key']}${WS_GUID}`).digest('base64');
    socket.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`);
    sockets.add(socket);
    socket.on('close', () => sockets.delete(socket));
    socket.on('error', () => sockets.delete(socket));
  };
  const direct = http.createServer({ keepAliveTimeout: 60_000 }, handler);
  direct.on('upgrade', upgrade);
  await new Promise((resolve) => direct.listen(0, '127.0.0.1', resolve));
  let edgeServer = null;
  const handle = await startBehindEdge(async (options) => {
    const edge = validateEdgeOptions(options.edge);
    edgeServer = createEdgeServer(handler, { key: edge.key });
    edgeServer.keepAliveTimeout = 60_000;
    edgeServer.on('upgrade', upgrade);
    await new Promise((resolve) => edgeServer.listen(edgeRequestSocket(edge), resolve));
    edge.ready(edgeServer);
    return { getPort: () => edge.publicPort, stop: () => new Promise((resolve) => { edgeServer.closeAllConnections?.(); edgeServer.close(resolve); }) };
  }, { host: '127.0.0.1', port: 0 });
  process.on('message', async (message) => {
    if (message.type === 'broadcast') {
      // One event to every subscriber at the same instant.
      const frame = (text) => { const payload = Buffer.from(text); return Buffer.concat([Buffer.from([0x81, payload.length]), payload]); };
      const body = JSON.stringify({ id: message.id, pad: 'x'.repeat(64) });
      for (const res of streams) res.write(`id: ${message.id}\ndata: ${body}\n\n`);
      for (const socket of sockets) socket.write(frame(body));
      process.send({ type: 'sent', id: message.id });
    } else if (message.type === 'stop') {
      for (const res of streams) res.end();
      for (const socket of sockets) socket.destroy();
      direct.closeAllConnections?.();
      await new Promise((resolve) => direct.close(resolve));
      await handle.stop();
      process.send({ type: 'stopped' });
      process.exit(0);
    }
  });
  process.send({ type: 'ready', direct: direct.address().port, edge: handle.getPort(), edgePid: handle.edgePid });
}

// ---- the parent: the client ----
const quantile = (values, q) => { const sorted = [...values].sort((a, b) => a - b); return sorted[Math.min(sorted.length - 1, Math.floor(q * sorted.length))]; };
const summary = (values) => ({ n: values.length, median: +quantile(values, 0.5).toFixed(4), p90: +quantile(values, 0.9).toFixed(4), p95: +quantile(values, 0.95).toFixed(4) });
const nowMs = () => Number(process.hrtime.bigint()) / 1e6;

function keepAliveClient(port) {
  const agent = new http.Agent({ keepAlive: true, maxSockets: 1 });
  return (path) => new Promise((resolve, reject) => {
    const started = nowMs();
    http.get({ host: '127.0.0.1', port, path, agent }, (res) => {
      let bytes = 0;
      res.on('data', (chunk) => { bytes += chunk.length; });
      res.on('end', () => resolve({ ms: nowMs() - started, bytes, status: res.statusCode }));
    }).on('error', reject);
  });
}

/** One request on a connection of its own, timed from before the connect to the response's end. */
function coldRequest(port, path) {
  return new Promise((resolve, reject) => {
    const started = nowMs();
    http.get({ host: '127.0.0.1', port, path, agent: false, headers: { Connection: 'close' } }, (res) => {
      let bytes = 0;
      res.on('data', (chunk) => { bytes += chunk.length; });
      res.on('end', () => resolve({ ms: nowMs() - started, bytes, status: res.statusCode }));
    }).on('error', reject);
  });
}

function sseSubscriber(port, arrivals) {
  return new Promise((resolve, reject) => {
    http.get({ host: '127.0.0.1', port, path: '/sse', agent: false }, (res) => {
      let buffered = '';
      res.setEncoding('utf8');
      res.on('data', (chunk) => {
        const at = nowMs();
        buffered += chunk;
        let end;
        while ((end = buffered.indexOf('\n\n')) >= 0) {
          const block = buffered.slice(0, end);
          buffered = buffered.slice(end + 2);
          if (block.startsWith(': ready')) resolve(res);
          const id = /^id: (\d+)$/m.exec(block)?.[1];
          if (id) arrivals.set(Number(id), at);
        }
      });
    }).on('error', reject);
  });
}

function wsSubscriber(port, arrivals) {
  return new Promise((resolve, reject) => {
    const socket = net.connect(port, '127.0.0.1');
    let buffered = Buffer.alloc(0), upgraded = false;
    socket.on('connect', () => socket.write(`GET /ws HTTP/1.1\r\nHost: 127.0.0.1:${port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n`));
    socket.on('data', (chunk) => {
      const at = nowMs();
      buffered = Buffer.concat([buffered, chunk]);
      if (!upgraded) {
        const end = buffered.indexOf('\r\n\r\n');
        if (end < 0) return;
        upgraded = true;
        buffered = buffered.subarray(end + 4);
        resolve(socket);
      }
      while (buffered.length >= 2 && buffered.length >= 2 + (buffered[1] & 0x7f)) {
        const length = buffered[1] & 0x7f;
        const id = JSON.parse(buffered.subarray(2, 2 + length).toString('utf8')).id;
        arrivals.set(id, at);
        buffered = buffered.subarray(2 + length);
      }
    });
    socket.on('error', reject);
  });
}

const rssKiB = (pid) => Number(execFileSync('/bin/ps', ['-o', 'rss=', '-p', String(pid)], { encoding: 'utf8' }).trim());

async function parent() {
  const rounds = Number(option('--rounds', '300'));
  const events = Number(option('--events', '200'));
  const cold = Number(option('--cold', '100'));
  const server = fork(fileURLToPath(import.meta.url), ['--child'], { stdio: ['ignore', 'inherit', 'inherit', 'ipc'] });
  const messages = [];
  let waiting = null;
  server.on('message', (message) => { messages.push(message); waiting?.(); });
  const next = (type) => new Promise((resolve) => {
    const check = () => { const index = messages.findIndex((message) => message.type === type); if (index >= 0) { waiting = null; resolve(messages.splice(index, 1)[0]); } };
    waiting = check; check();
  });
  const ready = await next('ready');
  const phase = (name) => process.stderr.write(`[edge-hop] ${name}\n`);
  const result = { loadStart: os.loadavg(), cpus: os.cpus().length, node: process.version, rounds, cold, events };

  phase('M1');
  // M1: one keep-alive connection per arm, alternating, after a warm-up.
  const direct = keepAliveClient(ready.direct), edge = keepAliveClient(ready.edge);
  for (let index = 0; index < 50; index += 1) { await direct('/api/session'); await edge('/api/session'); }
  const m1 = { direct: [], edge: [] };
  for (let index = 0; index < rounds; index += 1) {
    const order = index % 2 ? [['edge', edge], ['direct', direct]] : [['direct', direct], ['edge', edge]];
    for (const [arm, client] of order) m1[arm].push((await client('/api/session')).ms);
  }
  result.M1 = { direct: summary(m1.direct), edge: summary(m1.edge) };
  result.M1.addedMedianMs = +(result.M1.edge.median - result.M1.direct.median).toFixed(4);
  result.M1.addedP95Ms = +(result.M1.edge.p95 - result.M1.direct.p95).toFixed(4);
  // M1 cold: a new connection per request, arms alternating.
  const m1Cold = { direct: [], edge: [] };
  for (let index = 0; index < cold; index += 1) {
    const order = index % 2 ? [['edge', ready.edge], ['direct', ready.direct]] : [['direct', ready.direct], ['edge', ready.edge]];
    for (const [arm, port] of order) m1Cold[arm].push((await coldRequest(port, '/api/session')).ms);
  }
  result.M1cold = { direct: summary(m1Cold.direct), edge: summary(m1Cold.edge) };
  result.M1cold.addedMedianMs = +(result.M1cold.edge.median - result.M1cold.direct.median).toFixed(4);

  phase('M2');
  // M2: SSE and WebSocket, both arms subscribed at once, events matched by id.
  const arrivals = { sseDirect: new Map(), sseEdge: new Map(), wsDirect: new Map(), wsEdge: new Map() };
  const subscriptions = [await sseSubscriber(ready.direct, arrivals.sseDirect), await sseSubscriber(ready.edge, arrivals.sseEdge),
    await wsSubscriber(ready.direct, arrivals.wsDirect), await wsSubscriber(ready.edge, arrivals.wsEdge)];
  for (let id = 1; id <= events; id += 1) {
    server.send({ type: 'broadcast', id });
    await next('sent');
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
  await new Promise((resolve) => setTimeout(resolve, 200));
  const added = (through, straight) => [...through].filter(([id]) => straight.has(id)).map(([id, at]) => at - straight.get(id));
  result.M2 = { sse: summary(added(arrivals.sseEdge, arrivals.sseDirect)), websocket: summary(added(arrivals.wsEdge, arrivals.wsDirect)),
    received: Object.fromEntries(Object.entries(arrivals).map(([name, map]) => [name, map.size])) };
  for (const subscription of subscriptions) subscription.destroy();

  phase('M3');
  // M3: a 40 MiB response per arm, alternating; the edge's RSS idle and with 300 connections.
  const m3 = { direct: [], edge: [] };
  for (let index = 0; index < 10; index += 1) {
    for (const [arm, client] of index % 2 ? [['edge', edge], ['direct', direct]] : [['direct', direct], ['edge', edge]]) {
      const answer = await client('/big');
      if (answer.bytes !== BIG_BYTES) throw new Error(`${arm}: ${answer.bytes} bytes`);
      m3[arm].push(answer.ms);
    }
  }
  result.M3 = { bigResponse: { direct: summary(m3.direct), edge: summary(m3.edge) } };
  result.M3.bigResponse.ratioMedian = +(result.M3.bigResponse.edge.median / result.M3.bigResponse.direct.median).toFixed(4);
  const idle = rssKiB(ready.edgePid);
  const childIdle = rssKiB(server.pid);
  // Opened one after another: macOS caps every listen backlog (Node's too) at kern.ipc.somaxconn, 128.
  const held = [];
  for (let index = 0; index < 300; index += 1) {
    held.push(await new Promise((resolve, reject) => {
      const socket = net.connect(ready.edge, '127.0.0.1', () => socket.write(`GET /api/session HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n`));
      socket.once('data', () => resolve(socket));
      socket.on('error', reject);
    }));
  }
  const loaded = rssKiB(ready.edgePid);
  const childLoaded = rssKiB(server.pid);
  for (const socket of held) socket.destroy();
  result.M3.edgeRssMiB = { idle: +(idle / 1024).toFixed(2), with300Connections: +(loaded / 1024).toFixed(2) };
  result.M3.childRssMiB = { idle: +(childIdle / 1024).toFixed(2), with300Connections: +(childLoaded / 1024).toFixed(2) };
  result.M4toM6 = 'not measurable: no request calls k.sock, no group is linked into the edge and there is no slot (design §4.3; e.sock carries lifecycle calls only, none per request)';
  result.loadEnd = os.loadavg();
  server.send({ type: 'stop' });
  await next('stopped');
  const text = JSON.stringify(result, null, 2);
  const file = option('--json');
  if (file) fs.writeFileSync(file, `${text}\n`);
  process.stdout.write(`${text}\n`);
}

if (argv.includes('--child')) await child();
else await parent();
