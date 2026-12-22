// The server's own held edge, with the real devryan-edge this checkout builds
// (the web `test` script runs scripts/ensure-edge-native.mjs first).
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import { describe, expect, it, vi } from 'vitest';
import { createEdgeServer, clientIp, isLoopbackPeer, localPort, peerAddress } from '../security/edge-facts.js';
import { isDirectLocalRequest } from '../security/direct-local-request.js';
import { edgeRequestSocket, validateEdgeOptions } from './child.js';
import { spawn, spawnSync } from 'node:child_process';
import path from 'node:path';
import { EDGE_OWNER_FILE, createEdgeDirectory, removeEdgeDirectory, resolveEdgeListen, spawnHeldEdge, startBehindEdge, sweepStaleEdgeDirectories } from './held.js';
import { locateEdgeBinary, tuneEdgeUpstream } from './native-edge.js';
import { SHELL_ROWS, SHELL_SOCKET } from './shell-channel.js';
import { startServer } from './start-server.js';

// A stand-in entry: listens the way both entries do behind the edge and records what each request's accessors read.
const stubEntry = ({ seen = [], profile, respond = (_req, res) => res.end('ok') } = {}) => {
  const state = { seen, stops: 0, server: null, edge: null, recorded: [] };
  state.start = async (options) => {
    const edge = validateEdgeOptions(options.edge);
    state.edge = edge;
    const server = createEdgeServer((req, res) => {
      seen.push({ peer: peerAddress(req), loopback: isLoopbackPeer(req), direct: isDirectLocalRequest(req), ip: clientIp(req), port: localPort(req), url: req.url });
      respond(req, res);
    }, { key: edge.key });
    state.server = server;
    await new Promise((resolve) => server.listen(edgeRequestSocket(edge), resolve));
    edge.ready(server, profile);
    return {
      getPort: () => edge.publicPort,
      recordEdgeExited: (detail) => state.recorded.push(detail),
      stop: async () => { state.stops += 1; await new Promise((resolve) => server.close(resolve)); },
    };
  };
  return state;
};

/** One request on a raw connection: the response's bytes up to the server's close. */
const rawExchange = (port, request) => new Promise((resolve, reject) => {
  const socket = net.connect(port, '127.0.0.1');
  let out = '';
  socket.setEncoding('latin1');
  socket.on('data', (chunk) => { out += chunk; });
  socket.on('end', () => resolve(out.replace(/\r\nDate: [^\r]*/, '')));
  socket.on('error', reject);
  socket.write(request);
});

const get = (host, port, path = '/', { localAddress, headers } = {}) => new Promise((resolve, reject) => {
  const req = http.get({ host, port, path, localAddress, headers, agent: false }, (res) => {
    let body = '';
    res.setEncoding('utf8');
    res.on('data', (chunk) => { body += chunk; });
    res.on('end', () => resolve({ status: res.statusCode, body }));
  });
  req.on('error', reject);
});

const alive = (pid) => { try { process.kill(pid, 0); return true; } catch { return false; } };
const waitFor = async (check, ms = 10_000) => {
  const until = Date.now() + ms;
  while (!check()) {
    if (Date.now() > until) throw new Error('timed out');
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
};

/** Starts the real edge, but hands its `go` line to `onGo({ forward, child })` instead of writing it. */
const holdGo = (onGo, extra = {}) => ({ spawnEdge: (options) => spawnHeldEdge({ ...options, ...extra, spawnProcess: (...args) => {
  const child = spawn(...args);
  const write = child.stdin.write.bind(child.stdin);
  child.stdin.write = (line, ...rest) => {
    if (!String(line).startsWith('go')) return write(line, ...rest);
    onGo({ forward: (other = line) => write(other), child });
    return true;
  };
  return child;
} }) });

describe('startBehindEdge', () => {
  it('opens the edge with the front layers of the entry the server names', async () => {
    // A route as Express answers it, with its own Content-Type and length (no X-Powered-By: the child has it off).
    const respond = (_req, res) => { res.setHeader('Content-Type', 'text/plain'); res.setHeader('Content-Length', '2'); res.end('ok'); };
    const main = stubEntry({ respond });
    let handle = await startBehindEdge(main.start, { host: '127.0.0.1', port: 0 });
    try {
      const port = handle.getPort();
      expect(await rawExchange(port, 'GET /api/x HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n')).toBe(
        'HTTP/1.1 200 OK\r\nX-Powered-By: Express\r\nX-Robots-Tag: noindex, nofollow\r\nCache-Control: no-store, max-age=0\r\nPragma: no-cache\r\nExpires: 0\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok');
      const robots = await rawExchange(port, 'GET /robots.txt HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n');
      expect(robots).toMatch(/^HTTP\/1\.1 200 OK\r\nX-Powered-By: Express\r\nX-Robots-Tag: noindex, nofollow\r\nCache-Control: no-store\r\n[^]*\r\n\r\nUser-agent: \*\nDisallow: \/$/);
      expect(main.seen.map((seen) => seen.url)).toEqual(['/api/x']);
    } finally { await handle.stop(); }
    const recovery = stubEntry({ respond, profile: 'recovery' });
    handle = await startBehindEdge(recovery.start, { host: '127.0.0.1', port: 0 });
    try {
      expect(await rawExchange(handle.getPort(), 'GET /robots.txt HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n')).toBe(
        'HTTP/1.1 200 OK\r\nCache-Control: no-store\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok');
      expect(recovery.seen.map((seen) => seen.url)).toEqual(['/robots.txt']);
    } finally { await handle.stop(); }
  });

  it('starts the server behind a held edge on port 0 and stops both, leaving no directory', async () => {
    const entry = stubEntry();
    const tuned = [];
    const handle = await startBehindEdge(entry.start, { host: '127.0.0.1', port: 0 }, { tune: (server, options) => { const result = tuneEdgeUpstream(server, options); tuned.push(result); return result; } });
    const port = handle.getPort();
    try {
      expect(port).toBeGreaterThan(0);
      expect(entry.edge.publicHost).toBe('127.0.0.1');
      expect(entry.edge.listenHost).toBe('127.0.0.1');
      expect((fs.statSync(entry.edge.dir).mode & 0o777)).toBe(0o700);
      expect(edgeRequestSocket(entry.edge).length).toBeLessThanOrEqual(103);
      expect(await get('127.0.0.1', port)).toEqual({ status: 200, body: 'ok' });
      expect(entry.seen[0]).toMatchObject({ peer: '127.0.0.1', loopback: true, direct: true, ip: '127.0.0.1', port });
      // The listener got the edge's socket buffers once, before the edge opened.
      expect(tuned).toHaveLength(1);
      expect(tuned[0].ok).toBe(true);
      expect(tuned[0].sndbuf).toBeGreaterThanOrEqual(1024 * 1024);
      expect(JSON.parse(fs.readFileSync(path.join(entry.edge.dir, EDGE_OWNER_FILE), 'utf8')).pid).toBe(process.pid);
    } finally { await handle.stop(); }
    expect(entry.stops).toBe(1);
    expect(alive(handle.edgePid)).toBe(false);
    expect(fs.existsSync(entry.edge.dir)).toBe(false);
    // Nothing listens on the public port any more.
    await expect(get('127.0.0.1', port)).rejects.toMatchObject({ code: 'ECONNREFUSED' });
  });

  it('refuses a taken port as EADDRINUSE and a missing binary by code, starting nothing', async () => {
    const blocker = net.createServer();
    await new Promise((resolve) => blocker.listen(0, '127.0.0.1', resolve));
    try {
      const entry = stubEntry();
      await expect(startBehindEdge(entry.start, { host: '127.0.0.1', port: blocker.address().port })).rejects.toMatchObject({ code: 'EADDRINUSE' });
      expect(entry.edge).toBeNull();
    } finally { await new Promise((resolve) => blocker.close(resolve)); }
    const entry = stubEntry();
    await expect(startBehindEdge(entry.start, { port: 0 }, { locate: () => '/nonexistent/devryan-edge' })).rejects.toMatchObject({ code: 'edge_native_missing' });
    await expect(startBehindEdge(entry.start, { port: 0, edge: {} })).rejects.toMatchObject({ code: 'edge_already_given' });
    expect(entry.edge).toBeNull();
  });

  it('tells an installed app to reinstall and a source checkout to build, when the edge binary is missing or altered', async () => {
    const entry = stubEntry();
    const refusal = (env, code) => startBehindEdge(entry.start, { port: 0 }, { env, locate: () => '/private/devryan-edge', eligibility: () => ({ ok: false, code }) })
      .then(() => { throw new Error('started'); }, (error) => error);
    for (const code of ['edge_native_missing', 'edge_native_hash']) {
      const installed = await refusal({ DEVRYAN_PACKAGED_DESKTOP: '1' }, code);
      expect(installed.code).toBe(code);
      expect(installed.message).toBe('The DevRyan app is damaged: a required part is missing or was changed. Reinstall DevRyan from the latest DMG. Your existing data has not been reset.');
      const checkout = await refusal({}, code);
      expect(checkout.code).toBe(code);
      expect(checkout.message).toContain('node scripts/ensure-edge-native.mjs');
      expect(checkout.message).not.toContain('DMG');
    }
    expect(entry.edge).toBeNull();
  });

  it('opens the shell channel with the real edge: both ends prove the key, every shell call row is refused in-process, a dead edge ends calls', async () => {
    const entry = stubEntry();
    const handle = await startBehindEdge(entry.start, { host: '127.0.0.1', port: 0 }, { shell: { handlers: {}, browserCdpDiscoveryToken: 'a'.repeat(64) } });
    const channel = handle.shell;
    const socket = path.join(entry.edge.dir, SHELL_SOCKET);
    try {
      expect(channel.connected()).toBe(true);
      expect(fs.statSync(socket).isSocket()).toBe(true);
      // Focus is pushed; the edge keeps it and answers what comes after it.
      expect(channel.push('window.focused', true)).toBe(true);
      channel.notify('browserLease.closed', { leaseId: 'l1', detail: { reason: 'window_closed' } });
      for (const [name, row] of Object.entries(SHELL_ROWS)) {
        if (row.kind !== 'call' || row.from !== 'shell') continue;
        // No owner has moved: the server's handle still answers in-process, the edge refuses at once.
        await expect(channel.call(name, {})).rejects.toMatchObject({ code: 'shell_owner_in_process' });
      }
      expect(await get('127.0.0.1', handle.getPort())).toEqual({ status: 200, body: 'ok' });
    } catch (error) { await handle.stop(); throw error; }
    // A dead edge: the channel ends and a call fails at once (the server stops, as without the channel).
    process.kill(handle.edgePid, 'SIGKILL');
    await waitFor(() => entry.stops === 1);
    expect(channel.connected()).toBe(false);
    await expect(channel.call('quitRisk.status')).rejects.toMatchObject({ code: expect.stringMatching(/^shell_(peer_gone|closed)$/) });
    expect(fs.existsSync(socket)).toBe(false);
    expect(fs.existsSync(entry.edge.dir)).toBe(false);
  });

  it('stops the shell channel with the edge on a clean stop', async () => {
    const entry = stubEntry();
    const handle = await startBehindEdge(entry.start, { host: '127.0.0.1', port: 0 }, { shell: {} });
    const socket = path.join(entry.edge.dir, SHELL_SOCKET);
    expect(handle.shell.connected()).toBe(true);
    await handle.stop();
    expect(handle.shell.connected()).toBe(false);
    expect(alive(handle.edgePid)).toBe(false);
    expect(fs.existsSync(socket)).toBe(false);
    expect(fs.existsSync(entry.edge.dir)).toBe(false);
  });

  it('refuses the start when the shell channel cannot open or the token is not a string', async () => {
    const entry = stubEntry();
    await expect(startBehindEdge(entry.start, { host: '127.0.0.1', port: 0 }, { shell: { browserCdpDiscoveryToken: 7 } })).rejects.toMatchObject({ code: 'shell_token_invalid' });
    // An edge with --shell and no listener at s.sock refuses to start.
    const dir = createEdgeDirectory();
    try {
      await expect(spawnHeldEdge({ binary: locateEdgeBinary(), listen: '127.0.0.1:0', dir, key: Buffer.alloc(32, 1), shell: true }))
        .rejects.toThrow(/the shell channel: shell_connect/);
    } finally { removeEdgeDirectory(dir); }
    expect(entry.edge).toBeNull();
  });

  it('stops the edge when the server start throws', async () => {
    let dir = null;
    await expect(startBehindEdge(async (options) => { dir = options.edge.dir; throw Object.assign(new Error('boom'), { code: 'boom' }); }, { host: '127.0.0.1', port: 0 }))
      .rejects.toMatchObject({ code: 'boom' });
    expect(fs.existsSync(dir)).toBe(false);
  });

  it('is started only once the edge says it is open: the first connection then is answered', async () => {
    const entry = stubEntry();
    let started = false;
    let starting;
    const { forward } = await new Promise((resolve, reject) => {
      starting = startBehindEdge(entry.start, { host: '127.0.0.1', port: 0 }, holdGo(resolve));
      starting.then(() => { started = true; }, reject);
    });
    // The edge has not read `go`: it resets this connection, and the start must still be waiting after that round trip.
    await expect(get('127.0.0.1', entry.edge.publicPort)).rejects.toThrow();
    const early = started;
    forward();
    const handle = await starting;
    try {
      expect(early).toBe(false);
      expect(await get('127.0.0.1', handle.getPort())).toEqual({ status: 200, body: 'ok' });
    } finally { await handle.stop(); }
  });

  it.each([
    ['exits', 'edge_exited', ({ child }) => child.kill('SIGKILL')],
    ['refuses the profile', 'edge_open_refused', ({ forward }) => forward('go nonsense\n')],
    ['stays silent', 'edge_open_timeout', () => {}],
  ])('fails the start and stops the server when the edge %s instead of opening', async (_name, code, onGo) => {
    const entry = stubEntry();
    let child = null;
    await expect(startBehindEdge(entry.start, { host: '127.0.0.1', port: 0 }, {
      ...holdGo((control) => { child = control.child; onGo(control); }, code === 'edge_open_timeout' ? { openTimeoutMs: 50 } : {}), log: { error: vi.fn(), warn: vi.fn() },
    })).rejects.toMatchObject({ code });
    expect(entry.stops).toBe(1);
    expect(entry.server.listening).toBe(false);
    expect(alive(child.pid)).toBe(false);
    expect(fs.existsSync(entry.edge.dir)).toBe(false);
  });

  it('journals edge_exited and stops the server when the edge dies', async () => {
    const entry = stubEntry();
    const log = { error: vi.fn(), warn: vi.fn() };
    const handle = await startBehindEdge(entry.start, { host: '127.0.0.1', port: 0 }, { log });
    process.kill(handle.edgePid, 'SIGKILL');
    await waitFor(() => entry.stops === 1);
    expect(entry.recorded).toEqual([{ code: null, signal: 'SIGKILL' }]);
    expect(fs.existsSync(entry.edge.dir)).toBe(false);
    expect(log.error).toHaveBeenCalledOnce();
  });

  it('a LAN-bound edge hands the server a non-loopback peer: not local, keyed by its own address', async () => {
    const lan = Object.values(os.networkInterfaces()).flat().find((entry) => entry && entry.family === 'IPv4' && !entry.internal);
    expect(lan, 'this test needs a non-loopback IPv4 interface').toBeTruthy();
    const entry = stubEntry();
    const handle = await startBehindEdge(entry.start, { host: '0.0.0.0', port: 0 });
    try {
      expect(entry.edge.listenHost).toBe('0.0.0.0');
      expect(entry.edge.publicHost).toBe('127.0.0.1');
      const port = handle.getPort();
      expect(await get(lan.address, port, '/', { localAddress: lan.address, headers: { 'X-Forwarded-For': '203.0.113.9' } })).toEqual({ status: 200, body: 'ok' });
      expect(await get(lan.address, port, '/', { localAddress: lan.address })).toEqual({ status: 200, body: 'ok' });
      // Rows 1-6 read the peer: not loopback, not local. Rows 7-8 key on clientIp, row 10 on the public port.
      expect(entry.seen[0]).toMatchObject({ peer: lan.address, loopback: false, direct: false, ip: '203.0.113.9', port });
      expect(entry.seen[1]).toMatchObject({ peer: lan.address, loopback: false, direct: false, ip: lan.address, port });
    } finally { await handle.stop(); }
  });

  it('hands the relay headers through: a loopback request that carries one is not direct, the edge decides nothing', async () => {
    const entry = stubEntry();
    const handle = await startBehindEdge(entry.start, { host: '127.0.0.1', port: 0 });
    try {
      const names = ['Forwarded', 'Via', 'X-Real-IP', 'True-Client-IP', 'X-Client-IP', 'Fly-Client-IP', 'X-Cluster-Client-IP', 'X-Forwarded-For', 'CF-Connecting-IP'];
      for (const name of [null, ...names]) {
        expect(await get('127.0.0.1', handle.getPort(), '/', name ? { headers: { [name]: '203.0.113.9' } } : {})).toEqual({ status: 200, body: 'ok' });
      }
      expect(entry.seen.map((seen) => [seen.loopback, seen.direct])).toEqual([[true, true], ...names.map(() => [true, false])]);
    } finally { await handle.stop(); }
  });

  it('resolves host and port as the entries do', () => {
    expect(resolveEdgeListen({}, {})).toEqual({ host: '127.0.0.1', port: 3000 });
    expect(resolveEdgeListen({}, { DEVRYAN_HOST: ' 0.0.0.0 ' })).toEqual({ host: '0.0.0.0', port: 3000 });
    expect(resolveEdgeListen({ host: 'localhost', port: 0 }, { DEVRYAN_HOST: '0.0.0.0' })).toEqual({ host: 'localhost', port: 0 });
    expect(() => resolveEdgeListen({ port: 70000 }, {})).toThrow('Invalid port');
    const dir = createEdgeDirectory({ tmpdir: `/tmp/${'x'.repeat(120)}` });
    try { expect(dir.startsWith('/tmp/dre-')).toBe(true); } finally { removeEdgeDirectory(dir); }
  });

  it('a start sweeps the directories a killed owner left, and only those', () => {
    const parent = fs.mkdtempSync(path.join(os.tmpdir(), 'edge-sweep-'));
    try {
      const gone = spawnSync(process.execPath, ['-e', '0']).pid;
      const now = Date.now();
      const make = (name, owner, extra) => {
        const dir = path.join(parent, name);
        fs.mkdirSync(dir, { mode: 0o700 });
        if (owner) fs.writeFileSync(path.join(dir, EDGE_OWNER_FILE), JSON.stringify(owner));
        if (extra) fs.writeFileSync(path.join(dir, extra), '');
        fs.writeFileSync(path.join(dir, 'c.sock'), '');
        return dir;
      };
      // The edge's gate socket (e.sock, package X4c) is one of the exact names removed.
      const dead = make('dre-00000001', { pid: gone, startMs: now }, 'e.sock');
      const reused = make('dre-00000002', { pid: 4242, startMs: now - 3_600_000 });
      const live = make('dre-00000003', { pid: 4343, startMs: now });
      const unknownStart = make('dre-00000004', { pid: 4444, startMs: now - 3_600_000 });
      const noOwner = make('dre-00000005', null);
      const foreign = make('dre-00000006', { pid: gone, startMs: now }, 'other');
      const notOurs = make('other-00000007', { pid: gone, startMs: now });
      fs.symlinkSync(dead, path.join(parent, 'dre-00000008'));
      const alive = (pid) => pid !== gone;
      const startOf = (pid) => (pid === 4444 ? null : now);
      const real = fs.realpathSync(parent);
      expect(sweepStaleEdgeDirectories({ parents: [parent, parent], alive, startOf }).sort()).toEqual([dead, reused].map((dir) => real + dir.slice(parent.length)).sort());
      for (const dir of [live, unknownStart, noOwner, foreign, notOurs]) expect(fs.existsSync(dir)).toBe(true);
      expect(fs.existsSync(path.join(foreign, 'c.sock'))).toBe(false);
      expect(fs.lstatSync(path.join(parent, 'dre-00000008')).isSymbolicLink()).toBe(true);
    } finally { fs.rmSync(parent, { recursive: true, force: true }); }
  });

  it('a listener the edge binary cannot tune keeps its buffers, said once by code', () => {
    const warnings = [];
    const log = { warn: (message) => warnings.push(message) };
    expect(tuneEdgeUpstream({}, { binary: '/bin/true', log })).toEqual({ ok: false, code: 'edge_upstream_fd_unknown' });
    expect(tuneEdgeUpstream({ _handle: { fd: 0 } }, { binary: '/usr/bin/false', log })).toEqual({ ok: false, code: 'edge_upstream_tune_refused' });
    expect(warnings).toHaveLength(2);
  });
});

describe('startServer', () => {
  it('starts whatever entry it loads behind the edge', async () => {
    const entry = stubEntry();
    const handle = await startServer({ host: '127.0.0.1', port: 0 }, { loadServer: async () => ({ startWebUiServer: entry.start }) });
    try { expect(await get('127.0.0.1', handle.getPort())).toEqual({ status: 200, body: 'ok' }); } finally { await handle.stop(); }
    expect(alive(handle.edgePid)).toBe(false);
  });
});
