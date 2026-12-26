import { spawn } from 'node:child_process';
import { EventEmitter, once } from 'node:events';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';

import { createServerStartupRuntime } from './server-startup-runtime.js';
import { createGracefulShutdownRuntime } from './shutdown-runtime.js';

describe('server startup runtime', () => {
  let server;

  afterEach(async () => {
    if (server?.listening) {
      await new Promise((resolve) => server.close(resolve));
    }
    server = null;
    vi.restoreAllMocks();
  });

  it('ends the process on one signal when the native settlement is refused once', async () => {
    vi.spyOn(console, 'log').mockImplementation(() => undefined);
    vi.spyOn(console, 'error').mockImplementation(() => undefined);
    const order = [], process = Object.assign(new EventEmitter(), { env: {}, exit: (code) => order.push(`exit ${code}`) });
    let shuttingDown = false, refusals = 1, signalsAttached = false;
    const { gracefulShutdown } = createGracefulShutdownRuntime({
      process, shutdownTimeoutMs: 1000, getExitOnShutdown: () => true,
      getIsShuttingDown: () => shuttingDown, setIsShuttingDown: (value) => { shuttingDown = value; }, syncToHmrState: vi.fn(),
      closeNativeRuntime: async () => { order.push('native'); if (refusals-- > 0) throw new Error('settlement refused'); },
      getHarnessRuntime: () => ({ beginDrain() {}, drain: async () => { order.push('stores'); } }),
      openCodeWatcherRuntime: { stop() {} }, sessionRuntime: { dispose() {} }, scheduledTasksRuntime: { stop() {} },
      getHealthCheckInterval: () => null, getTerminalRuntime: () => null, getMessageStreamRuntime: () => null, setOpenCodeProcess() {},
      getCursorSdkRuntime: () => null, getSessionTitleRuntime: () => null, shouldSkipOpenCodeStop: () => true, getServer: () => null,
      getUiAuthController: () => null, getActiveTunnelController: () => null, tunnelAuthController: { clearActiveTunnel() {} },
    });
    createServerStartupRuntime({ process, gracefulShutdown, syncToHmrState: vi.fn(),
      getSignalsAttached: () => signalsAttached, setSignalsAttached: (value) => { signalsAttached = value; } })
      .attachProcessHandlers({ attachSignals: true });
    process.emit('SIGTERM');
    await vi.waitFor(() => expect(order).toEqual(['native', 'native', 'stores', 'exit 0']));
  });

  it('awaits cold OpenCode bootstrap before launching the startup tunnel', async () => {
    const order = [];
    let runtimeReady = false;
    const issueBootstrapToken = vi.fn(() => ({ token: 'bootstrap-token' }));
    const onTunnelReady = vi.fn();
    server = http.createServer((_req, res) => res.end('ok'));
    vi.spyOn(console, 'log').mockImplementation(() => undefined);

    const runtime = createServerStartupRuntime({
      process: { env: {}, on: vi.fn(), send: vi.fn() },
      crypto: { randomUUID: vi.fn(() => 'tunnel-id') },
      server,
      normalizeTunnelBootstrapTtlMs: (value) => value,
      readSettingsFromDiskMigrated: vi.fn(async () => ({ tunnelBootstrapTtlMs: 60_000 })),
      tunnelAuthController: {
        setActiveTunnel: vi.fn(),
        issueBootstrapToken,
      },
      bootstrapOpenCodeAtStartup: async () => {
        order.push('bootstrap-start');
        await Promise.resolve();
        runtimeReady = true;
        order.push('bootstrap-ready');
      },
      getRuntimeReady: () => runtimeReady,
      startTunnelWithNormalizedRequest: vi.fn(async () => {
        order.push('tunnel-start');
        return {
          publicUrl: 'https://app.example.com',
          mode: 'managed-remote',
        };
      }),
      gracefulShutdown: vi.fn(),
      getSignalsAttached: vi.fn(() => false),
      setSignalsAttached: vi.fn(),
      syncToHmrState: vi.fn(),
      TUNNEL_MODE_QUICK: 'quick',
      TUNNEL_MODE_MANAGED_LOCAL: 'managed-local',
      TUNNEL_MODE_MANAGED_REMOTE: 'managed-remote',
    });

    // The server listens only on the edge's private socket.
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'dre-'));
    await expect(runtime.startListeningAndMaybeTunnel({ port: 0, bindHost: '127.0.0.1' })).rejects.toMatchObject({ code: 'edge_required' });
    expect(server.listening).toBe(false);
    await runtime.startListeningAndMaybeTunnel({
      port: 0,
      bindHost: '127.0.0.1',
      edge: { dir, publicPort: 3000 },
      startupTunnelRequest: {
        provider: 'cloudflare',
        mode: 'managed-remote',
        intent: 'managed',
        hostname: 'app.example.com',
        token: 'connector-token',
        originPort: 3000,
      },
      onTunnelReady,
    });

    expect(order).toEqual(['bootstrap-start', 'bootstrap-ready', 'tunnel-start']);
    expect(issueBootstrapToken).not.toHaveBeenCalled();
    expect(onTunnelReady).toHaveBeenCalledWith('https://app.example.com', null);
    await new Promise((resolve) => server.close(resolve));
    fs.rmSync(path.join(dir, 'c.sock'), { force: true });
    fs.rmdirSync(dir);
  });

  it('behind the edge listens on the private socket, reports ready before bootstrap and takes the public port', async () => {
    const order = [];
    const listened = [];
    const server = new EventEmitter();
    server.listen = (...args) => {
      listened.push(args.slice(0, -1));
      setImmediate(args.at(-1));
    };
    server.address = () => { throw new Error('the private socket has no port'); };
    const processLike = new EventEmitter();
    processLike.env = {};
    processLike.send = message => order.push(['send', message.port]);
    const runtime = createServerStartupRuntime({
      process: processLike,
      crypto: { randomUUID: () => 'id' },
      server,
      normalizeTunnelBootstrapTtlMs: value => value,
      readSettingsFromDiskMigrated: async () => ({}),
      tunnelAuthController: {},
      startTunnelWithNormalizedRequest: async () => ({}),
      gracefulShutdown: async () => {},
      getSignalsAttached: () => false,
      setSignalsAttached: () => {},
      syncToHmrState: () => {},
      TUNNEL_MODE_QUICK: 'quick',
      TUNNEL_MODE_MANAGED_LOCAL: 'managed-local',
      TUNNEL_MODE_MANAGED_REMOTE: 'managed-remote',
      bootstrapOpenCodeAtStartup: async () => { order.push(['bootstrap']); },
    });
    const log = vi.spyOn(console, 'log').mockImplementation(() => {});
    try {
      const result = await runtime.startListeningAndMaybeTunnel({
        port: 0,
        bindHost: '0.0.0.0',
        edge: { dir: '/tmp/dre-0123abcd', publicPort: 4100, ready: () => order.push(['ready']) },
      });
      expect(result.activePort).toBe(4100);
    } finally {
      log.mockRestore();
    }
    expect(listened).toEqual([['/tmp/dre-0123abcd/c.sock']]);
    expect(order).toEqual([['ready'], ['send', 4100], ['bootstrap']]);
  });

  it('announces itself only once the edge is open, and starts nothing behind an edge that did not open', async () => {
    const log = vi.spyOn(console, 'log').mockImplementation(() => {});
    try {
      const refusal = Object.assign(new Error('refused'), { code: 'edge_open_refused' });
      for (const opened of [true, false]) {
        const order = [];
        const server = new EventEmitter();
        server.listen = (_socket, listening) => { setImmediate(listening); };
        const runtime = createServerStartupRuntime({
          process: { env: {}, send: () => order.push('send') },
          server,
          bootstrapOpenCodeAtStartup: async () => { order.push('bootstrap'); },
        });
        const ready = async () => {
          order.push('go');
          await new Promise(setImmediate);
          order.push('answered');
          if (!opened) throw refusal;
        };
        log.mockClear();
        const starting = runtime.startListeningAndMaybeTunnel({ bindHost: '127.0.0.1', edge: { dir: '/tmp/dre-0123abcd', publicPort: 4100, ready } });
        if (opened) await starting;
        else await expect(starting).rejects.toBe(refusal);
        expect(order).toEqual(opened ? ['go', 'answered', 'send', 'bootstrap'] : ['go', 'answered']);
        expect(log).toHaveBeenCalledTimes(opened ? 3 : 0);
      }
    } finally {
      log.mockRestore();
    }
  });

  it('attaches signal and error listeners once per process across host constructions', () => {
    const on = vi.fn();
    const processLike = { env: {}, on, send: vi.fn() };
    let signalsAttached = false;
    const construct = () => createServerStartupRuntime({
      process: processLike,
      gracefulShutdown: vi.fn(),
      getSignalsAttached: () => signalsAttached,
      setSignalsAttached: (value) => { signalsAttached = value; },
      syncToHmrState: vi.fn(),
    });
    construct().attachProcessHandlers({ attachSignals: true });
    construct().attachProcessHandlers({ attachSignals: true });
    expect(on.mock.calls.map(([event]) => event)).toEqual(['SIGTERM', 'SIGINT', 'SIGQUIT', 'unhandledRejection', 'uncaughtException']);
  });

  it('ends in order on a signal though nobody reads its log any more', async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'server-startup-log-'));
    const ended = path.join(dir, 'ended');
    const source = `
      import fs from 'node:fs';
      import { createServerStartupRuntime } from ${JSON.stringify(new URL('./server-startup-runtime.js', import.meta.url).href)};
      let stopping = false;
      createServerStartupRuntime({
        process, getSignalsAttached: () => false, setSignalsAttached() {}, syncToHmrState() {},
        gracefulShutdown: async () => {
          if (stopping) return;
          stopping = true;
          for (const step of ['one', 'two', 'three']) {
            console.log(step);
            console.error(step);
            await new Promise((resolve) => setTimeout(resolve, 50));
          }
          fs.writeFileSync(${JSON.stringify(ended)}, '');
          process.exit(0);
        },
      }).attachProcessHandlers({ attachSignals: true });
      setInterval(() => {}, 60_000);
      console.log('ready');`;
    const child = spawn(process.execPath, ['--input-type=module', '-e', source], { stdio: ['ignore', 'pipe', 'pipe'] });
    const exited = once(child, 'exit');
    const limit = setTimeout(() => child.kill('SIGKILL'), 5_000);
    try {
      await once(child.stdout, 'data');
      child.stdout.destroy();
      child.stderr.destroy();
      child.kill('SIGTERM');
      expect(await exited).toEqual([0, null]);
      expect(fs.existsSync(ended)).toBe(true);
    } finally {
      clearTimeout(limit);
      child.kill('SIGKILL');
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
