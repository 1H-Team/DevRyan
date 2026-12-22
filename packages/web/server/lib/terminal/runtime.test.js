import { EventEmitter } from 'node:events';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import http from 'node:http';
import { once } from 'node:events';
import WebSocket from 'ws';
import express from 'express';
import request from '../../test-supertest.js';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import * as nodePty from 'node-pty';

import { TERMINAL_CLIENT_MAX_UNREAD_BYTES, TERMINAL_WS_CLOSE_SLOW_CLIENT, createTerminalRuntime, killTerminalProcess } from './runtime.js';

const mockPtyProcess = {
  pid: 12345,
  write: vi.fn(),
  resize: vi.fn(),
  kill: vi.fn(),
  onData: vi.fn(() => ({ dispose: vi.fn() })),
  onExit: vi.fn(() => ({ dispose: vi.fn() })),
};

vi.mock('node-pty', () => ({
  spawn: vi.fn(() => mockPtyProcess),
}));

function createRuntime(server, options = {}) {
  const routes = {
    post: new Map(),
    get: new Map(),
    delete: new Map(),
  };

  const app = options.app ?? {
    use() {},
    post(route, ...handlers) {
      routes.post.set(route, handlers);
    },
    get(route, ...handlers) {
      routes.get.set(route, handlers);
    },
    delete(route, ...handlers) {
      routes.delete.set(route, handlers);
    },
  };

  const runtime = createTerminalRuntime({
    app,
    server,
    express: { text: () => (_req, _res, next) => next?.() },
    fs,
    path,
    uiAuthController: null,
    buildAugmentedPath: () => process.env.PATH || '',
    searchPathFor: () => null,
    isExecutable: options.isExecutable ?? (() => false),
    isRequestOriginAllowed: async () => true,
    rejectWebSocketUpgrade: options.rejectWebSocketUpgrade ?? (() => {}),
    TERMINAL_INPUT_WS_HEARTBEAT_INTERVAL_MS: 30_000,
    TERMINAL_INPUT_WS_REBIND_WINDOW_MS: 1_000,
    TERMINAL_INPUT_WS_MAX_REBINDS_PER_WINDOW: 3,
    multiUserRuntime: options.multiUserRuntime,
    onTerminalSessionClosed: options.onTerminalSessionClosed,
    killPtyProcess: options.killPtyProcess,
    platform: options.platform ?? 'darwin',
  });

  return { runtime, routes };
}

function createMockResponse() {
  return {
    statusCode: 200,
    body: null,
    status(code) {
      this.statusCode = code;
      return this;
    },
    json(body) {
      this.body = body;
      return this;
    },
  };
}

async function callRoute(routes, method, route, req) {
  const handlers = routes[method].get(route);
  expect(handlers).toBeTruthy();
  const handler = handlers.at(-1);
  const res = createMockResponse();
  await handler(req, res);
  return res;
}

/** A listening runtime with one terminal; `connect` gives a socket and what arrived on it. */
async function withTerminal(run, options = {}) {
  const server = http.createServer(options.app);
  const { runtime, routes } = createRuntime(server, { isExecutable: (candidate) => candidate === '/bin/sh', ...options });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const sockets = [];
  const connect = async () => {
    const socket = new WebSocket(`ws://127.0.0.1:${server.address().port}/api/terminal/ws`);
    sockets.push(socket);
    const frames = [];
    socket.on('message', (bytes, binary) => frames.push(binary ? JSON.parse(bytes.subarray(1).toString()) : bytes.toString()));
    await once(socket, 'open');
    return {
      socket, frames,
      send: (payload) => socket.send(Buffer.concat([Buffer.from([1]), Buffer.from(JSON.stringify(payload))])),
      control: (type) => vi.waitFor(() => {
        const found = frames.find((frame) => frame.t === type);
        expect(found).toBeTruthy();
        return found;
      }),
      text: () => frames.filter((frame) => typeof frame === 'string').join(''),
    };
  };
  const create = async (principal) => (await callRoute(routes, 'post', '/api/terminal/create', { principal, body: { cwd: process.cwd(), cols: 80, rows: 24 } })).body.sessionId;
  try {
    const sessionId = await create();
    await run({
      runtime, routes, server, connect, create, sessionId,
      output: mockPtyProcess.onData.mock.calls.at(-1)[0], exit: mockPtyProcess.onExit.mock.calls.at(-1)[0],
    });
  } finally {
    for (const socket of sockets) socket.terminate();
    await runtime.shutdown();
    await new Promise((resolve) => server.close(resolve));
  }
}

describe('terminal runtime', () => {
  afterEach(() => { vi.restoreAllMocks(); });
  beforeEach(() => {
    vi.clearAllMocks();
    vi.spyOn(process, 'kill').mockImplementation(() => true);
  });

  it('advertises Windows unavailability and refuses HTTP/WS before PTY or filesystem work', async () => {
    const app = express();
    app.use(express.json());
    const server = new EventEmitter();
    const rejected = vi.fn();
    const access = vi.spyOn(fs.promises, 'access');
    const stat = vi.spyOn(fs.promises, 'stat');
    const { runtime } = createRuntime(server, { app, platform: 'win32', rejectWebSocketUpgrade: rejected });
    try {
      const capability = { available: false, code: 'terminal_platform_unsupported' };
      expect((await request(app).get('/api/terminal/capabilities')).body).toEqual(capability);
      expect(runtime.getCapabilities()).toEqual(capability);
      expect(Object.isFrozen(runtime.getCapabilities())).toBe(true);
      for (const endpoint of ['create', 'existing/restart', 'force-kill', 'existing/input', 'existing/resize']) {
        const response = await request(app).post(`/api/terminal/${endpoint}`).send({ cwd: 'C:\\Owned 雪', input: 'probe' });
        expect(response.status).toBe(503);
        expect(response.body).toMatchObject(capability);
      }
      expect((await request(app).get('/api/terminal/existing/stream')).status).toBe(503);
      expect((await request(app).delete('/api/terminal/existing')).status).toBe(503);
      const socket = {};
      server.emit('upgrade', { url: '/api/terminal/ws?probe=1' }, socket);
      expect(rejected).toHaveBeenCalledWith(socket, 503, 'Persistent terminals are unavailable');
      server.emit('upgrade', { url: '/another-feature' }, socket);
      expect(rejected).toHaveBeenCalledTimes(1);
      expect(access).not.toHaveBeenCalled();
      expect(stat).not.toHaveBeenCalled();
      expect(nodePty.spawn).not.toHaveBeenCalled();
      expect(runtime.getSessionDescriptor('existing')).toBeNull();
      expect(runtime.touchSession('existing')).toBeNull();
      expect(await runtime.terminateOwnerSessions('owner')).toBe(0);
    } finally { await runtime.shutdown(); }
    expect(server.listenerCount('upgrade')).toBe(0);
  });

  it('awaits removed-session cleanup on close and concurrent shutdown', async () => {
    let release;
    const killPtyProcess = vi.fn(() => new Promise(resolve => { release = resolve; }));
    const { runtime, routes } = createRuntime(http.createServer(), {
      isExecutable: candidate => candidate === '/bin/sh', killPtyProcess,
    });
    const created = await callRoute(routes, 'post', '/api/terminal/create', { body: { cwd: process.cwd() } });
    let closed = false, stopped = false;
    const close = callRoute(routes, 'delete', '/api/terminal/:sessionId', { params: { sessionId: created.body.sessionId } }).then(() => { closed = true; });
    const shutdown = runtime.shutdown().then(() => { stopped = true; });
    await Promise.resolve();
    expect(runtime.getSessionDescriptor(created.body.sessionId)).toBeNull();
    expect(killPtyProcess).toHaveBeenCalledTimes(1);
    expect(closed).toBe(false); expect(stopped).toBe(false);
    release(); await Promise.all([close, shutdown]);
    expect(closed).toBe(true); expect(stopped).toBe(true);
  });

  it('does not spawn the replacement PTY until restart cleanup completes', async () => {
    let release;
    const { runtime, routes } = createRuntime(http.createServer(), {
      isExecutable: candidate => candidate === '/bin/sh',
      killPtyProcess: () => new Promise(resolve => { release = resolve; }),
    });
    const created = await callRoute(routes, 'post', '/api/terminal/create', { body: { cwd: process.cwd() } });
    const spawnCount = nodePty.spawn.mock.calls.length;
    const restart = callRoute(routes, 'post', '/api/terminal/:sessionId/restart', {
      params: { sessionId: created.body.sessionId }, body: { cwd: process.cwd() },
    });
    await Promise.resolve(); expect(nodePty.spawn).toHaveBeenCalledTimes(spawnCount);
    release(); const replacement = await restart;
    expect(replacement.statusCode).toBe(200); expect(nodePty.spawn).toHaveBeenCalledTimes(spawnCount + 1);
    const shutdown = runtime.shutdown(); release(); await shutdown;
  });

  it('does not create a PTY when shutdown races a waiting restart', async () => {
    let release;
    const { runtime, routes } = createRuntime(http.createServer(), {
      isExecutable: candidate => candidate === '/bin/sh',
      killPtyProcess: () => new Promise(resolve => { release = resolve; }),
    });
    const created = await callRoute(routes, 'post', '/api/terminal/create', { body: { cwd: process.cwd() } });
    const spawnCount = nodePty.spawn.mock.calls.length;
    const restart = callRoute(routes, 'post', '/api/terminal/:sessionId/restart', {
      params: { sessionId: created.body.sessionId }, body: { cwd: process.cwd() },
    });
    const shutdown = runtime.shutdown();
    release(); const [response] = await Promise.all([restart, shutdown]);
    expect(response.statusCode).toBe(500);
    expect(response.body.error).toContain('shutting down');
    expect(nodePty.spawn).toHaveBeenCalledTimes(spawnCount);
  });

  it('marks historical output only for clients that opt in, before live output', async () => {
    const server = http.createServer();
    const { runtime, routes } = createRuntime(server, { isExecutable: (candidate) => candidate === '/bin/sh' });
    const sockets = [];
    await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
    try {
      const created = await callRoute(routes, 'post', '/api/terminal/create', { body: { cwd: process.cwd(), cols: 80, rows: 24 } });
      const output = mockPtyProcess.onData.mock.calls.at(-1)[0];
      output('history\x1b[6n');
      for (const replay of [true, false]) {
        const socket = new WebSocket(`ws://127.0.0.1:${server.address().port}/api/terminal/ws`);
        sockets.push(socket);
        const frames = [];
        socket.on('message', (bytes) => frames.push(bytes[0] === 1 ? JSON.parse(bytes.subarray(1).toString()).t : bytes.toString()));
        await once(socket, 'open');
        socket.send(Buffer.concat([Buffer.from([1]), Buffer.from(JSON.stringify({ t: 'b', s: created.body.sessionId, v: 2, replay }))]));
        await vi.waitFor(() => expect(frames).toContain(replay ? 'replay-end' : 'history\x1b[6n'));
        expect(frames.slice(0, replay ? 5 : 3)).toEqual(replay
          ? ['ok', 'bok', 'replay-start', 'history\x1b[6n', 'replay-end'] : ['ok', 'bok', 'history\x1b[6n']);
        if (replay) {
          output('live\x1b[6n');
          await vi.waitFor(() => expect(frames.at(-1)).toBe('live\x1b[6n'));
        } else expect(frames).not.toContain('replay-start');
        socket.close(); await once(socket, 'close');
      }
    } finally {
      for (const socket of sockets) socket.terminate();
      await runtime.shutdown();
      await new Promise((resolve) => server.close(resolve));
    }
  });

  it('drops a client that stops reading, with a reason, and leaves the others and the PTY alone', async () => {
    await withTerminal(async ({ connect, output, sessionId }) => {
      const reader = await connect();
      const stalled = await connect();
      for (const client of [reader, stalled]) { client.send({ t: 'b', s: sessionId, v: 2 }); await client.control('bok'); }
      stalled.socket.pause();
      const closed = once(stalled.socket, 'close');
      const chunk = 'x'.repeat(64 * 1024);
      const total = 4 * TERMINAL_CLIENT_MAX_UNREAD_BYTES;
      const received = () => reader.frames.reduce((sum, frame) => sum + (typeof frame === 'string' ? frame.length : 0), 0);
      for (let sent = 0; sent < total;) {
        output(chunk);
        sent += chunk.length;
        if (sent % (1024 * 1024) === 0) await vi.waitFor(() => expect(received()).toBe(sent), { interval: 1 });
      }
      stalled.socket.resume();
      const [code, reason] = await closed;
      expect(code).toBe(TERMINAL_WS_CLOSE_SLOW_CLIENT);
      expect(reason.toString()).toBe('too much unread output');
      const queued = stalled.frames.reduce((sum, frame) => sum + (typeof frame === 'string' ? frame.length : 0), 0);
      // The limit plus what the operating system holds for the connection.
      expect(queued).toBeLessThan(2 * TERMINAL_CLIENT_MAX_UNREAD_BYTES);
      expect(reader.socket.readyState).toBe(1);
    });
  });

  it('never pauses the PTY for a stream client and drops the one that stops reading', async () => {
    await withTerminal(async ({ routes, sessionId }) => {
      const pause = vi.fn();
      mockPtyProcess.pause = pause;
      try {
        const [handler] = routes.get.get('/api/terminal/:sessionId/stream');
        const stream = () => ({ setHeader() {}, write: vi.fn(() => false), once: vi.fn(), end: vi.fn(), destroy: vi.fn(), writableLength: 0 });
        const req = { params: { sessionId }, on() {} };
        const slow = stream(), other = stream();
        handler(req, slow); const toSlow = mockPtyProcess.onData.mock.calls.at(-1)[0];
        handler(req, other); const toOther = mockPtyProcess.onData.mock.calls.at(-1)[0];
        toSlow('a'); toOther('a');
        slow.writableLength = TERMINAL_CLIENT_MAX_UNREAD_BYTES + 1;
        toSlow('b'); toOther('b');
        expect(slow.destroy).toHaveBeenCalledTimes(1);
        expect(other.destroy).not.toHaveBeenCalled();
        expect(other.write).toHaveBeenLastCalledWith(expect.stringContaining('"b"'));
        expect(pause).not.toHaveBeenCalled();
      } finally { delete mockPtyProcess.pause; }
    });
  });

  it('sends a returning client only what it missed, and says where it stands', async () => {
    await withTerminal(async ({ connect, output, sessionId }) => {
      output('one'); output('two');
      const first = await connect();
      first.send({ t: 'b', s: sessionId, v: 2, r: 0, replay: true });
      await vi.waitFor(() => expect(first.text()).toBe('onetwo'));
      expect(await first.control('bok')).toMatchObject({ cols: 80, rows: 24, cut: false, from: 0 });
      output('three');
      await vi.waitFor(() => expect(first.text()).toBe('onetwothree'));
      first.socket.terminate();
      output('four');
      const again = await connect();
      again.send({ t: 'b', s: sessionId, v: 2, r: 3, replay: true });
      await again.control('replay-end');
      expect(await again.control('bok')).toMatchObject({ cut: false, from: 3 });
      expect(again.text()).toBe('four');
      expect(mockPtyProcess.resize).not.toHaveBeenCalled();
    });
  });

  it('restores the modes after a cut and has the program draw its screen again, in the size it has', async () => {
    await withTerminal(async ({ connect, routes, output, sessionId }) => {
      output('\x1b[?1049h\x1b[?1h'); output('x'.repeat(64 * 1024));
      await callRoute(routes, 'post', '/api/terminal/:sessionId/resize', { params: { sessionId }, body: { cols: 100, rows: 30 } });
      const client = await connect();
      client.send({ t: 'b', s: sessionId, v: 2, r: 0, replay: true });
      expect(await client.control('bok')).toMatchObject({ cols: 100, rows: 30, cut: true, from: 1 });
      await client.control('replay-end');
      expect(client.text()).toContain('\x1b[?1047h');
      expect(client.text()).toContain('\x1b[?1h');
      await vi.waitFor(() => expect(mockPtyProcess.resize.mock.calls).toEqual([[100, 30], [100, 29], [100, 30]]));
    });
  });

  it('keeps the last output and the exit code of a program for its owner, for a while', async () => {
    const closed = vi.fn();
    await withTerminal(async ({ connect, output, exit, sessionId, runtime }) => {
      output('last words');
      exit({ exitCode: 3, signal: 0 });
      expect(closed).toHaveBeenCalledTimes(1);
      expect(runtime.getSessionDescriptor(sessionId)).toBeNull();
      const late = await connect();
      late.send({ t: 'b', s: sessionId, v: 2, r: 0, replay: true });
      expect(await late.control('x')).toMatchObject({ s: sessionId, exitCode: 3, signal: 0 });
      expect(late.frames.map((frame) => frame.t ?? frame)).toEqual(['ok', 'bok', 'replay-start', 'last words', 'replay-end', 'x']);
      late.socket.send('typed');
      expect(await late.control('e')).toMatchObject({ c: 'NOT_BOUND' });

      const now = Date.now();
      const clock = vi.spyOn(Date, 'now').mockReturnValue(now + 31 * 60 * 1000);
      const tooLate = await connect();
      tooLate.send({ t: 'b', s: sessionId, v: 2, r: 0, replay: true });
      expect(await tooLate.control('e')).toMatchObject({ c: 'SESSION_NOT_FOUND' });
      clock.mockRestore();
    }, { onTerminalSessionClosed: closed });
  });

  it('keeps nothing of a terminal of another owner, one that was closed, or of too many', async () => {
    await withTerminal(async ({ connect, create, sessionId, exit, runtime, routes }) => {
      const ask = async (id) => {
        const client = await connect();
        client.send({ t: 'b', s: id, v: 2, r: 0 });
        await vi.waitFor(() => expect(client.frames.some((frame) => frame.t === 'x' || frame.t === 'e')).toBe(true));
        return client.frames.at(-1).c ?? 'exit';
      };
      const other = await create({ id: 'someone-else', scope: 'managed' });
      mockPtyProcess.onExit.mock.calls.at(-1)[0]({ exitCode: 0 });
      expect(await ask(other)).toBe('SESSION_NOT_FOUND');

      const deleted = await create();
      const exitDeleted = mockPtyProcess.onExit.mock.calls.at(-1)[0];
      await callRoute(routes, 'delete', '/api/terminal/:sessionId', { params: { sessionId: deleted } });
      exitDeleted({ exitCode: 0 });
      expect(await ask(deleted)).toBe('SESSION_NOT_FOUND');

      exit({ exitCode: 0 });
      expect(await ask(sessionId)).toBe('exit');
      for (let count = 0; count < 20; count += 1) {
        await create();
        mockPtyProcess.onExit.mock.calls.at(-1)[0]({ exitCode: 0 });
      }
      expect(await ask(sessionId)).toBe('SESSION_NOT_FOUND');

      const mine = await create();
      mockPtyProcess.onExit.mock.calls.at(-1)[0]({ exitCode: 0 });
      await runtime.terminateOwnerSessions('local-admin');
      expect(await ask(mine)).toBe('SESSION_NOT_FOUND');
    });
  });

  it('resizes on the socket, in order with input, and refuses a size that is none', async () => {
    await withTerminal(async ({ connect, sessionId }) => {
      const client = await connect();
      expect(await client.control('ok')).toMatchObject({ resize: true });
      client.send({ t: 'r', s: sessionId, v: 2, cols: 90, rows: 20 });
      expect(await client.control('e')).toMatchObject({ c: 'NOT_BOUND', f: false });
      client.frames.length = 0;
      client.send({ t: 'b', s: sessionId, v: 2, r: 0 });
      const calls = [];
      mockPtyProcess.write.mockImplementation((data) => { calls.push(data); });
      mockPtyProcess.resize.mockImplementation((...size) => { calls.push(size); });
      try {
        client.socket.send('a');
        client.send({ t: 'r', s: sessionId, v: 2, cols: 90, rows: 20 });
        client.socket.send('b');
        for (const [cols, rows] of [[0, 20], [90, -1], [1.5, 20], ['90', 20], [90, 70_000]]) client.send({ t: 'r', s: sessionId, v: 2, cols, rows });
        client.send({ t: 'r', s: 'another', v: 2, cols: 10, rows: 10 });
        client.socket.send('c');
        await vi.waitFor(() => expect(calls).toEqual(['a', [90, 20], 'b', 'c']));
        expect(client.frames.filter((frame) => frame.c === 'BAD_FRAME')).toHaveLength(5);
      } finally { mockPtyProcess.write.mockReset(); mockPtyProcess.resize.mockReset(); }
    });
  });

  it('tells a page that creates no session how to connect', async () => {
    const app = express();
    const { runtime } = createRuntime(new EventEmitter(), { app });
    try {
      const { body } = await request(app).get('/api/terminal/capabilities');
      expect(body).toMatchObject({ available: true, code: null, transports: { stream: { preferred: 'ws', ws: { path: '/api/terminal/ws', v: 2 } } } });
    } finally { await runtime.shutdown(); }
  });

  it('cleans up an idle owned PTY through the same process cleanup path', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] });
    const clock = vi.spyOn(Date, 'now').mockReturnValue(1000);
    const onTerminalSessionClosed = vi.fn();
    const { runtime, routes } = createRuntime(http.createServer(), { isExecutable: (candidate) => candidate === '/bin/sh', onTerminalSessionClosed });
    try {
      const created = await callRoute(routes, 'post', '/api/terminal/create', { body: { cwd: process.cwd() } });
      clock.mockReturnValue(32 * 60 * 1000);
      await vi.advanceTimersByTimeAsync(5 * 60 * 1000);
      expect(runtime.getSessionDescriptor(created.body.sessionId)).toBeNull();
      expect(mockPtyProcess.kill).toHaveBeenCalled();
      expect(onTerminalSessionClosed).toHaveBeenCalledWith(expect.objectContaining({ sessionId: created.body.sessionId, reason: 'idle-timeout' }));
    } finally { await runtime.shutdown(); vi.useRealTimers(); }
  });

  it('removes its websocket upgrade listener on shutdown', async () => {
    const server = new EventEmitter();
    const { runtime } = createRuntime(server);

    expect(server.listenerCount('upgrade')).toBe(1);

    await runtime.shutdown();

    expect(server.listenerCount('upgrade')).toBe(0);
  });

  it('returns 404 when touching a missing terminal session', async () => {
    const server = new EventEmitter();
    const { runtime, routes } = createRuntime(server);

    const res = await callRoute(routes, 'post', '/api/terminal/:sessionId/touch', {
      params: { sessionId: 'missing-session' },
    });

    expect(res.statusCode).toBe(404);
    expect(res.body).toEqual({ error: 'Terminal session not found' });

    await runtime.shutdown();
  });

  it('touches an existing terminal session and returns the updated activity timestamp', async () => {
    const server = new EventEmitter();
    const { runtime, routes } = createRuntime(server, {
      isExecutable: (candidate) => candidate === '/bin/sh',
    });

    const createRes = await callRoute(routes, 'post', '/api/terminal/create', {
      body: { cwd: process.cwd(), cols: 80, rows: 24 },
    });

    expect(createRes.statusCode).toBe(200);
    const sessionId = createRes.body.sessionId;
    const beforeTouch = Date.now();

    const touchRes = await callRoute(routes, 'post', '/api/terminal/:sessionId/touch', {
      params: { sessionId },
    });

    expect(touchRes.statusCode).toBe(200);
    expect(touchRes.body.success).toBe(true);
    expect(touchRes.body.lastActivity).toBeGreaterThanOrEqual(beforeTouch);

    await runtime.shutdown();
  });

  it('renews a live session only for its exact owner', async () => {
    const server = new EventEmitter();
    const { runtime, routes } = createRuntime(server, {
      isExecutable: (candidate) => candidate === '/bin/sh',
    });
    const dateNow = vi.spyOn(Date, 'now').mockReturnValue(1_000);

    try {
      const createRes = await callRoute(routes, 'post', '/api/terminal/create', {
        principal: { id: 'owner', scope: 'managed' },
        body: { cwd: process.cwd(), cols: 80, rows: 24 },
      });
      const sessionId = createRes.body.sessionId;

      dateNow.mockReturnValue(2_000);
      expect(runtime.touchSession(sessionId, 'other-owner')).toBe(false);
      expect(runtime.touchSession('missing-session', 'owner')).toBe(false);
      expect(runtime.getSessionDescriptor(sessionId)?.lastActivity).toBe(1_000);

      expect(runtime.touchSession(sessionId, 'owner')).toBe(true);
      expect(runtime.getSessionDescriptor(sessionId)?.lastActivity).toBe(2_000);

      dateNow.mockReturnValue(3_000);
      const touchRes = await callRoute(routes, 'post', '/api/terminal/:sessionId/touch', {
        principal: { id: 'owner', scope: 'managed' },
        params: { sessionId },
      });
      expect(touchRes.statusCode).toBe(200);
      expect(touchRes.body).toEqual({ success: true, lastActivity: 3_000 });
    } finally {
      dateNow.mockRestore();
      await runtime.shutdown();
    }
  });

  it('builds managed terminal environments from an allowlist with no server secrets', async () => {
    const server = new EventEmitter();
    const originalValues = {
      OPENAI_API_KEY: process.env.OPENAI_API_KEY,
      CURSOR_API_KEY: process.env.CURSOR_API_KEY,
      OPENCODE_JWT_SECRET: process.env.OPENCODE_JWT_SECRET,
      DEVRYAN_UI_PASSWORD: process.env.DEVRYAN_UI_PASSWORD,
      DEVRYAN_ORCHESTRATION_TOKEN: process.env.DEVRYAN_ORCHESTRATION_TOKEN,
      OPENCODE_SERVER_PASSWORD: process.env.OPENCODE_SERVER_PASSWORD,
      SUPABASE_SECRET_KEY: process.env.SUPABASE_SECRET_KEY,
    };
    process.env.OPENAI_API_KEY = 'openai-secret-test';
    process.env.CURSOR_API_KEY = 'cursor-secret-test';
    process.env.OPENCODE_JWT_SECRET = 'jwt-secret-test';
    process.env.DEVRYAN_UI_PASSWORD = 'ui-password-test';
    process.env.DEVRYAN_ORCHESTRATION_TOKEN = 'orchestration-secret-test';
    process.env.OPENCODE_SERVER_PASSWORD = 'opencode-server-password-test';
    process.env.SUPABASE_SECRET_KEY = 'supabase-secret-test';
    const { runtime, routes } = createRuntime(server, {
      isExecutable: (candidate) => candidate === '/bin/sh',
    });

    try {
      const response = await callRoute(routes, 'post', '/api/terminal/create', {
        principal: { id: 'developer', scope: 'managed' },
        body: { cwd: process.cwd(), cols: 80, rows: 24 },
      });

      expect(response.statusCode).toBe(200);
      const spawnedEnv = vi.mocked(nodePty.spawn).mock.calls.at(-1)[2].env;
      expect(spawnedEnv.PATH).toBeTruthy();
      expect(spawnedEnv.HOME).toBe(process.env.HOME);
      for (const key of Object.keys(originalValues)) expect(spawnedEnv[key]).toBeUndefined();
    } finally {
      for (const [key, value] of Object.entries(originalValues)) {
        if (value === undefined) delete process.env[key];
        else process.env[key] = value;
      }
      await runtime.shutdown();
    }
  });

  it('adds only the assigned project public environment on create and reloads it on restart', async () => {
    const server = new EventEmitter();
    const repositoryPath = await fs.promises.mkdtemp(path.join(os.tmpdir(), 'devryan-terminal-project-'));
    const worktreePath = await fs.promises.mkdtemp(path.join(os.tmpdir(), 'devryan-terminal-worktree-'));
    await Promise.all([
      fs.promises.writeFile(path.join(repositoryPath, '.env'), [
        'VITE_SUPABASE_URL=https://base.supabase.test',
        'SUPABASE_URL=https://compat.supabase.test',
        'SUPABASE_SECRET_KEY=server-secret',
      ].join('\n')),
      fs.promises.writeFile(path.join(repositoryPath, '.env.development.local'), [
        'VITE_SUPABASE_URL=https://development.supabase.test',
        'VITE_SUPABASE_PUBLISHABLE_KEY=publishable-test-key',
        'VITE_SUPABASE_SERVICE_ROLE_KEY=server-secret-too',
      ].join('\n')),
    ]);
    const resolveManagedProjectForDirectory = vi.fn(async () => ({
      id: 'project-1',
      repository_path: repositoryPath,
    }));
    const { runtime, routes } = createRuntime(server, {
      isExecutable: (candidate) => candidate === '/bin/sh',
      multiUserRuntime: { resolveManagedProjectForDirectory },
    });
    const principal = {
      id: 'developer',
      role: 'developer',
      scope: 'managed',
      assignments: [{ projectId: 'project-1', repositoryPath }],
    };

    try {
      const createResponse = await callRoute(routes, 'post', '/api/terminal/create', {
        principal,
        body: { cwd: worktreePath, cols: 80, rows: 24 },
      });

      expect(createResponse.statusCode).toBe(200);
      const createdEnvironment = vi.mocked(nodePty.spawn).mock.calls.at(-1)[2].env;
      expect(createdEnvironment).toMatchObject({
        VITE_SUPABASE_URL: 'https://development.supabase.test',
        VITE_SUPABASE_PUBLISHABLE_KEY: 'publishable-test-key',
        SUPABASE_URL: 'https://compat.supabase.test',
      });
      expect(createdEnvironment.SUPABASE_SECRET_KEY).toBeUndefined();
      expect(createdEnvironment.VITE_SUPABASE_SERVICE_ROLE_KEY).toBeUndefined();

      await fs.promises.writeFile(
        path.join(repositoryPath, '.env.development.local'),
        'VITE_SUPABASE_URL=https://restarted.supabase.test\nVITE_SUPABASE_ANON_KEY=anon-test-key\n',
      );
      const restartResponse = await callRoute(routes, 'post', '/api/terminal/:sessionId/restart', {
        principal,
        params: { sessionId: createResponse.body.sessionId },
        body: { cwd: worktreePath, cols: 100, rows: 30 },
      });

      expect(restartResponse.statusCode).toBe(200);
      const restartedEnvironment = vi.mocked(nodePty.spawn).mock.calls.at(-1)[2].env;
      expect(restartedEnvironment.VITE_SUPABASE_URL).toBe('https://restarted.supabase.test');
      expect(restartedEnvironment.VITE_SUPABASE_ANON_KEY).toBe('anon-test-key');
      expect(resolveManagedProjectForDirectory).toHaveBeenCalledTimes(2);
      expect(resolveManagedProjectForDirectory).toHaveBeenNthCalledWith(1, worktreePath);
      expect(resolveManagedProjectForDirectory).toHaveBeenNthCalledWith(2, worktreePath);
    } finally {
      await runtime.shutdown();
      await Promise.all([
        fs.promises.rm(repositoryPath, { recursive: true, force: true }),
        fs.promises.rm(worktreePath, { recursive: true, force: true }),
      ]);
    }
  });

  it('does not load public environment values from a project missing from the developer assignments', async () => {
    const server = new EventEmitter();
    const repositoryPath = await fs.promises.mkdtemp(path.join(os.tmpdir(), 'devryan-terminal-other-project-'));
    const worktreePath = await fs.promises.mkdtemp(path.join(os.tmpdir(), 'devryan-terminal-other-worktree-'));
    await fs.promises.writeFile(path.join(repositoryPath, '.env'), 'VITE_OTHER_PROJECT=must-not-leak\n');
    const { runtime, routes } = createRuntime(server, {
      isExecutable: (candidate) => candidate === '/bin/sh',
      multiUserRuntime: {
        resolveManagedProjectForDirectory: async () => ({
          id: 'project-2',
          repository_path: repositoryPath,
        }),
      },
    });

    try {
      const response = await callRoute(routes, 'post', '/api/terminal/create', {
        principal: {
          id: 'developer',
          role: 'developer',
          scope: 'managed',
          assignments: [{ projectId: 'project-1', repositoryPath: '/different/project' }],
        },
        body: { cwd: worktreePath, cols: 80, rows: 24 },
      });

      expect(response.statusCode).toBe(200);
      const spawnedEnvironment = vi.mocked(nodePty.spawn).mock.calls.at(-1)[2].env;
      expect(spawnedEnvironment.VITE_OTHER_PROJECT).toBeUndefined();
    } finally {
      await runtime.shutdown();
      await Promise.all([
        fs.promises.rm(repositoryPath, { recursive: true, force: true }),
        fs.promises.rm(worktreePath, { recursive: true, force: true }),
      ]);
    }
  });

  it('keeps the local-admin environment unchanged and skips managed project resolution', async () => {
    const server = new EventEmitter();
    const environmentKey = 'VITE_DEVRYAN_LOCAL_ADMIN_TEST';
    const originalValue = process.env[environmentKey];
    process.env[environmentKey] = 'host-value';
    const resolveManagedProjectForDirectory = vi.fn();
    const { runtime, routes } = createRuntime(server, {
      isExecutable: (candidate) => candidate === '/bin/sh',
      multiUserRuntime: { resolveManagedProjectForDirectory },
    });

    try {
      const response = await callRoute(routes, 'post', '/api/terminal/create', {
        body: { cwd: process.cwd(), cols: 80, rows: 24 },
      });

      expect(response.statusCode).toBe(200);
      const spawnedEnvironment = vi.mocked(nodePty.spawn).mock.calls.at(-1)[2].env;
      expect(spawnedEnvironment[environmentKey]).toBe('host-value');
      expect(resolveManagedProjectForDirectory).not.toHaveBeenCalled();
    } finally {
      if (originalValue === undefined) delete process.env[environmentKey];
      else process.env[environmentKey] = originalValue;
      await runtime.shutdown();
    }
  });

  it('kills every PTY owned by a revoked principal without touching another owner', async () => {
    const server = new EventEmitter();
    const setTerminalOwnerTerminator = vi.fn();
    const onTerminalSessionClosed = vi.fn();
    const { runtime, routes } = createRuntime(server, {
      isExecutable: (candidate) => candidate === '/bin/sh',
      multiUserRuntime: { setTerminalOwnerTerminator },
      onTerminalSessionClosed,
    });
    const first = await callRoute(routes, 'post', '/api/terminal/create', {
      principal: { id: 'revoked-user', scope: 'managed' },
      body: { cwd: process.cwd(), cols: 80, rows: 24 },
    });
    const second = await callRoute(routes, 'post', '/api/terminal/create', {
      principal: { id: 'other-user', scope: 'managed' },
      body: { cwd: process.cwd(), cols: 80, rows: 24 },
    });

    expect(setTerminalOwnerTerminator).toHaveBeenCalledWith(runtime.terminateOwnerSessions);
    expect(runtime.getSessionDescriptor(first.body.sessionId)).toMatchObject({
      cwd: process.cwd(),
      ownerUserId: 'revoked-user',
    });
    expect(await runtime.terminateOwnerSessions('revoked-user')).toBe(1);
    expect(onTerminalSessionClosed).toHaveBeenCalledWith(expect.objectContaining({
      sessionId: first.body.sessionId,
      ownerUserId: 'revoked-user',
      reason: 'owner-revoked',
    }));
    expect((await callRoute(routes, 'post', '/api/terminal/:sessionId/touch', {
      principal: { id: 'revoked-user', scope: 'managed' },
      params: { sessionId: first.body.sessionId },
    })).statusCode).toBe(404);
    expect((await callRoute(routes, 'post', '/api/terminal/:sessionId/touch', {
      principal: { id: 'other-user', scope: 'managed' },
      params: { sessionId: second.body.sessionId },
    })).statusCode).toBe(200);

    await runtime.shutdown();
  });
});

describe('owned PTY process groups', () => {
  it('bounded escalation revalidates original PID, PGID and start identities and never signals new members', async () => {
    const signals = []; let release;
    const original = '10 1 10 runtime-start\n100 10 100 shell-start\n101 100 101 child-start\n102 100 102 old-child-start\n103 100 103 moved-child-start\n';
    const current = '10 1 10 runtime-start\n101 1 101 child-start\n102 1 102 reused-child-start\n103 1 203 moved-child-start\n201 1 101 foreign-start\n';
    const readProcessTable = vi.fn().mockReturnValueOnce(original).mockReturnValue(current);
    let settled = false;
    const cleanup = Promise.resolve(killTerminalProcess({ pid: 100, kill() {} }, 'term', {
      ownPid: 10, platform: 'linux', readProcessTable,
      signalProcess: (pid, signal) => signals.push([pid, signal]),
      waitForEscalation: () => new Promise(resolve => { release = resolve; }),
    })).then(() => { settled = true; });
    await Promise.resolve(); expect(settled).toBe(false);
    release(); await cleanup;
    expect(signals.filter(([, signal]) => signal === 'SIGKILL')).toEqual([[101, 'SIGKILL']]);
    expect(readProcessTable).toHaveBeenCalledTimes(2);
  });

  it('hard-kills captured owned individuals in a shared foreign-led group without signaling that group', async () => {
    const signals = [];
    await killTerminalProcess({ pid: 100, kill() {} }, 'kill', {
      ownPid: 10, platform: 'linux',
      readProcessTable: () => '10 1 10 runtime-start\n100 10 100 shell-start\n201 100 500 child-start\n500 1 500 sentinel-start\n',
      signalProcess: (pid, signal) => signals.push([pid, signal]),
    });
    expect(signals).toContainEqual([201, 'SIGKILL']);
    expect(signals).not.toContainEqual([-500, 'SIGKILL']);
    expect(signals).not.toContainEqual([500, 'SIGKILL']);
    expect(signals).not.toContainEqual([10, 'SIGKILL']);
  });

  it('never falls back to delayed signals when identity enumeration fails', async () => {
    const signals = [];
    const readProcessTable = vi.fn().mockReturnValueOnce('10 1 10 runtime-start\n100 10 100 shell-start\n101 100 101 child-start\n')
      .mockImplementation(() => { throw new Error('ps unavailable'); });
    await killTerminalProcess({ pid: 100, kill() {} }, 'term', {
      ownPid: 10, platform: 'linux', readProcessTable, waitForEscalation: async () => {},
      signalProcess: (pid, signal) => signals.push([pid, signal]),
    });
    expect(signals.filter(([, signal]) => signal === 'SIGKILL')).toEqual([]);
  });

  it('signals descendant-only groups before the shell and leaves unrelated groups alone', () => {
    const signals = [];
    const pty = { pid: 100, kill: (signal) => signals.push(['pty', signal]) };
    killTerminalProcess(pty, 'term', { ownPid: 10, platform: 'linux',
      readProcessTable: () => '10 1 10\n100 10 100\n101 100 101\n102 101 101\n200 1 200\n201 200 200\n',
      signalProcess: (pid, signal) => signals.push([pid, signal]) });
    expect(signals).toEqual([[-101, 'SIGTERM'], [-100, 'SIGTERM'], ['pty', undefined]]);
  });
  it('never signals group 1, its own runtime group, or a group with an unrelated member', () => {
    const signals = [];
    killTerminalProcess({ pid: 100, kill() {} }, 'kill', { ownPid: 10, platform: 'darwin',
      readProcessTable: () => '10 1 10\n100 10 100\n101 100 10\n102 100 1\n103 100 103\n200 1 103\n',
      signalProcess: (pid, signal) => signals.push([pid, signal]) });
    expect(signals).toEqual([[-100, 'SIGKILL']]);
  });
  it('keeps PTY cleanup available when process enumeration is unavailable', () => {
    const signals = [];
    killTerminalProcess({ pid: 100, kill: () => signals.push('pty') }, 'term', { ownPid: 10, platform: 'linux',
      readProcessTable: () => { throw new Error('ps unavailable'); }, signalProcess: (pid) => signals.push(pid) });
    expect(signals).toEqual([-100, 'pty']);
  });
  it('uses the PTY provider on Windows without POSIX process groups', () => {
    const signalProcess = vi.fn(), readProcessTable = vi.fn(), kill = vi.fn();
    killTerminalProcess({ pid: 100, kill }, 'kill', { platform: 'win32', signalProcess, readProcessTable });
    expect(kill).toHaveBeenCalledWith('SIGKILL');
    expect(signalProcess).not.toHaveBeenCalled();
    expect(readProcessTable).not.toHaveBeenCalled();
  });
});
