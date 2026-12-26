import { afterEach, describe, expect, it, vi } from 'vitest';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { createServer } from 'node:http';
import net from 'node:net';
import crypto from 'node:crypto';
import express from 'express';
import { createProxyMiddleware, responseInterceptor } from 'http-proxy-middleware';

import { createMessageStreamWsRuntime } from '../event-stream/runtime.js';
import { createPreviewProxyRuntime } from '../preview/proxy-runtime.js';
import { createGracefulShutdownRuntime } from './shutdown-runtime.js';

const createRuntime = (server, overrides = {}) => createGracefulShutdownRuntime({
  process: { exit: vi.fn() },
  shutdownTimeoutMs: 1000,
  getExitOnShutdown: () => false,
  getIsShuttingDown: () => false,
  setIsShuttingDown: vi.fn(),
  syncToHmrState: vi.fn(),
  openCodeWatcherRuntime: { stop: vi.fn() },
  sessionRuntime: { dispose: vi.fn() },
  scheduledTasksRuntime: { stop: vi.fn() },
  getHealthCheckInterval: () => null,
  clearHealthCheckInterval: vi.fn(),
  getTerminalRuntime: () => null,
  setTerminalRuntime: vi.fn(),
  getMessageStreamRuntime: () => null,
  setMessageStreamRuntime: vi.fn(),
  getCursorSdkRuntime: () => null,
  getSessionTitleRuntime: () => null,
  shouldSkipOpenCodeStop: () => true,
  getOpenCodePort: () => null,
  getOpenCodeProcess: () => null,
  setOpenCodeProcess: vi.fn(),
  killProcessOnPort: vi.fn(),
  waitForPortRelease: vi.fn(async () => true),
  getServer: () => server,
  getUiAuthController: () => null,
  setUiAuthController: vi.fn(),
  getActiveTunnelController: () => null,
  setActiveTunnelController: vi.fn(),
  tunnelAuthController: { clearActiveTunnel: vi.fn() },
  ...overrides,
});

describe('graceful shutdown runtime', () => {
  it('keeps store owners alive after refused native settlement and permits a shutdown retry', async () => {
    let shuttingDown = false, settled = false;
    const order = [];
    const runtime = createRuntime(null, {
      getIsShuttingDown: () => shuttingDown, setIsShuttingDown: value => { shuttingDown = value; },
      getHarnessRuntime: () => ({ beginDrain: () => order.push('admission'), drain: async () => order.push('stores') }),
      closeNativeRuntime: async () => { order.push('native'); if (!settled) throw new Error('settlement pending'); },
      closeFeatureRoutes: async () => { order.push('usage-connection'); },
      openCodeWatcherRuntime: { stop: () => order.push('watcher') },
      globalMessageStreamHub: { stop: () => order.push('shared-hub') },
      // The host lifecycle may restart only after a shutdown completed, never after a refusal.
      onShutdownComplete: () => order.push('complete'),
    });
    await expect(runtime.gracefulShutdown({ exitProcess: false })).rejects.toThrow('settlement pending');
    expect(order).toEqual(['admission', 'native', 'native']); expect(shuttingDown).toBe(false);
    settled = true;
    await runtime.gracefulShutdown({ exitProcess: false });
    expect(order).toEqual(['admission', 'native', 'native', 'admission', 'native', 'usage-connection', 'watcher', 'shared-hub', 'stores', 'complete']);
  });

  it('closes the stores in the same shutdown when the native settlement is refused once', async () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined);
    const order = [];
    let refusals = 1;
    const runtime = createRuntime(null, {
      getHarnessRuntime: () => ({ beginDrain() {}, drain: async () => order.push('stores') }),
      closeNativeRuntime: async () => { order.push('native'); if (refusals-- > 0) throw new SyntaxError('text from the controller'); },
      onShutdownComplete: () => order.push('complete'),
    });
    await runtime.gracefulShutdown({ exitProcess: false });
    expect(order).toEqual(['native', 'native', 'stores', 'complete']);
    // Named by its code or class: the message can quote the controller's output.
    expect(JSON.stringify(warn.mock.calls)).not.toContain('text from the controller');
  });

  const upgrade = (port, path, cookie = '') => {
    const socket = net.connect(port, '127.0.0.1');
    socket.on('error', () => {});
    socket.write([`GET ${path} HTTP/1.1`, `Host: 127.0.0.1:${port}`, ...(cookie ? [`Cookie: ${cookie}`] : []), 'Connection: Upgrade',
      'Upgrade: websocket', 'Sec-WebSocket-Version: 13', 'Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==', '', ''].join('\r\n'));
    return socket;
  };
  const answer = (socket) => Promise.race([once(socket, 'data').then(([data]) => String(data)), once(socket, 'close').then(() => 'cut')]);
  const switching = 'HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n';

  it("ends a preview page's open WebSocket, but only once the native settlement is done", async () => {
    vi.spyOn(console, 'log').mockImplementation(() => undefined);
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined);
    const devServer = createServer(), app = express(), server = createServer(app), devSockets = [];
    devServer.on('upgrade', (_request, socket) => { devSockets.push(socket); socket.on('error', () => {}); socket.write(switching); });
    let client;
    try {
      for (const each of [devServer, server]) { each.listen(0, '127.0.0.1'); await once(each, 'listening'); }
      const previewProxyRuntime = createPreviewProxyRuntime({ crypto, URL, createProxyMiddleware, responseInterceptor });
      previewProxyRuntime.attach(app, { server, express, isRequestOriginAllowed: async () => true,
        rejectWebSocketUpgrade: (socket) => socket.destroy(), classifyRequestScope: () => 'local' });
      const port = server.address().port;
      const response = await fetch(`http://127.0.0.1:${port}/api/preview/targets`, { method: 'POST', headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ url: `http://127.0.0.1:${devServer.address().port}/` }) });
      const target = await response.json(), cookie = response.headers.get('set-cookie').split(';')[0];
      client = upgrade(port, `${target.proxyBasePath}/hmr`, cookie);
      expect(await answer(client)).toContain('101');

      let refuse = true;
      const runtime = createRuntime(server, { getPreviewProxyRuntime: () => previewProxyRuntime,
        closeNativeRuntime: async () => { if (refuse) throw new Error('refused'); } });
      await expect(runtime.gracefulShutdown({ exitProcess: false })).rejects.toThrow('refused');
      // The server goes on, and so does the page.
      devSockets[0].write('still here');
      expect(await answer(client)).toBe('still here');

      refuse = false;
      await runtime.gracefulShutdown({ exitProcess: false });
      expect(warn).not.toHaveBeenCalledWith('Server close timeout reached, forcing shutdown');
    } finally {
      client?.destroy();
      for (const socket of devSockets) socket.destroy();
      server.close(); devServer.close();
    }
  }, 10_000);

  it('answers later upgrades as before when the shutdown was refused and the server goes on', async () => {
    vi.spyOn(console, 'log').mockImplementation(() => undefined);
    vi.spyOn(console, 'warn').mockImplementation(() => undefined);
    const server = createServer();
    server.on('upgrade', (_request, socket) => { socket.on('error', () => {}); socket.on('data', (data) => socket.write(data)); socket.write(switching); });
    server.listen(0, '127.0.0.1'); await once(server, 'listening');
    let client;
    try {
      const runtime = createRuntime(server, { closeNativeRuntime: async () => { throw new Error('refused'); } });
      await expect(runtime.gracefulShutdown({ exitProcess: false })).rejects.toThrow('refused');
      client = upgrade(server.address().port, '/api/global/event/ws');
      expect(await answer(client)).toContain('101');
      // A cut socket can still deliver its first answer, so ask once more.
      client.write('still here');
      expect(await answer(client)).toBe('still here');
      expect(server.listening).toBe(true);
    } finally { client?.destroy(); server.close(); }
  });

  it('naturally exits after stopping the real shared hub reconnect timer', async () => {
    const moduleUrl = relative => JSON.stringify(new URL(relative, import.meta.url).href);
    const script = `
      import {createGlobalMessageStreamHub} from ${moduleUrl('../event-stream/global-hub.js')};
      import {createProjectedStreamClient} from ${moduleUrl('../event-stream/test-projected-stream.js')};
      import {createGracefulShutdownRuntime} from ${moduleUrl('./shutdown-runtime.js')};
      let unavailable;
      const firstUnavailable = new Promise(resolve => { unavailable = resolve; });
      const hub = createGlobalMessageStreamHub({openCodeClient:createProjectedStreamClient(),
        fetchImpl:async () => new Response(null,{status:503})});
      hub.subscribeStatus(status => { if(status.type==='initial-error') unavailable(); });
      hub.start();
      await firstUnavailable;
      await new Promise(resolve => setImmediate(resolve));
      let shuttingDown = false;
      const runtime = createGracefulShutdownRuntime({process,shutdownTimeoutMs:1000,getExitOnShutdown:()=>false,
        getIsShuttingDown:()=>shuttingDown,setIsShuttingDown:value=>{shuttingDown=value;},syncToHmrState:()=>{},
        openCodeWatcherRuntime:{stop(){}},globalMessageStreamHub:hub,sessionRuntime:{dispose(){}},scheduledTasksRuntime:{stop(){}},
        getHealthCheckInterval:()=>null,getTerminalRuntime:()=>null,getMessageStreamRuntime:()=>null,
        getCursorSdkRuntime:()=>null,getSessionTitleRuntime:()=>null,shouldSkipOpenCodeStop:()=>true,getServer:()=>null,
        getUiAuthController:()=>null,getActiveTunnelController:()=>null,tunnelAuthController:{clearActiveTunnel(){}},
      });
      await runtime.gracefulShutdown({exitProcess:false});
      console.log('shared-hub-shutdown-returned');
    `;
    const child = spawn(process.execPath, ['--input-type=module', '--eval', script], { stdio: ['ignore', 'pipe', 'pipe'] });
    const closed = once(child, 'close');
    let stdout = '', stderr = '', timedOut = false;
    child.stdout.setEncoding('utf8'); child.stderr.setEncoding('utf8');
    child.stdout.on('data', value => { stdout += value; });
    child.stderr.on('data', value => { stderr += value; });
    const timer = setTimeout(() => { timedOut = true; child.kill('SIGKILL'); }, 3000);
    let code, signal;
    try { [code, signal] = await closed; } finally { clearTimeout(timer); }
    expect(stdout).toContain('shared-hub-shutdown-returned');
    expect(stderr).toBe('');
    expect(timedOut).toBe(false);
    expect({ code, signal }).toEqual({ code: 0, signal: null });
  });

  it('settles native ownership before store teardown and never kills a later occupant of its released port', async () => {
    const order = [], killProcessOnPort = vi.fn(), close = vi.fn();
    const runtime = createRuntime(null, {
      getHarnessRuntime: () => ({ beginDrain: () => order.push('admission'), drain: async () => order.push('stores') }),
      closeNativeRuntime: async () => { order.push('native-exit-and-recovery'); },
      getManagedOrchestrationRuntime: () => ({ shutdown: async () => order.push('scheduler') }),
      shouldSkipOpenCodeStop: () => false, getOpenCodePort: () => 12345, getOpenCodeProcess: () => ({ close }), killProcessOnPort,
    });
    await runtime.gracefulShutdown({ exitProcess: false });
    expect(order).toEqual(['admission','native-exit-and-recovery','stores','scheduler']);
    expect(close).not.toHaveBeenCalled(); expect(killProcessOnPort).not.toHaveBeenCalled();
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it('clears the server close timeout when the server closes first', async () => {
    vi.useFakeTimers();
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});
    const server = {
      close: vi.fn((callback) => {
        callback();
      }),
    };

    const runtime = createRuntime(server);
    await runtime.gracefulShutdown({ exitProcess: false });

    vi.advanceTimersByTime(1000);

    expect(warnSpy).not.toHaveBeenCalledWith('Server close timeout reached, forcing shutdown');
    expect(vi.getTimerCount()).toBe(0);
  });

  it('ends live streams after a one-second grace so the server closes within the desktop update bound', async () => {
    vi.useFakeTimers();
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});
    let closed;
    const server = {
      close: vi.fn((callback) => { closed = callback; }),
      closeIdleConnections: vi.fn(),
      closeAllConnections: vi.fn(() => closed()),
    };
    const runtime = createRuntime(server);
    const shutdown = runtime.gracefulShutdown({ exitProcess: false });
    await vi.advanceTimersByTimeAsync(999);
    expect(server.closeIdleConnections).toHaveBeenCalledTimes(1);
    expect(server.closeAllConnections).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);
    await shutdown;
    expect(server.closeAllConnections).toHaveBeenCalledTimes(1);
    expect(warnSpy).not.toHaveBeenCalledWith('Server close timeout reached, forcing shutdown');
    expect(vi.getTimerCount()).toBe(0);
  });

  it('ends a WebSocket upgrade that arrives after the stream runtime closed, so it cannot hold the server open', async () => {
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});
    const server = createServer();
    // The host keeps such listeners (access checks) for its whole life, so Node never ends an unanswered upgrade itself.
    server.on('upgrade', () => {});
    server.listen(0, '127.0.0.1');
    await once(server, 'listening');
    const messageStreamRuntime = createMessageStreamWsRuntime({ server, wsClients: new Set(),
      globalEventHub: { subscribeEvent: () => () => {}, subscribeStatus: () => () => {} } });
    let late, lateClosed;
    const runtime = createRuntime(server, {
      shutdownTimeoutMs: 3000,
      getMessageStreamRuntime: () => messageStreamRuntime,
      // The renderer lost its stream and reconnects while the harness still drains.
      getHarnessRuntime: () => ({ beginDrain: () => {}, drain: async () => {
        late = net.connect(server.address().port, '127.0.0.1');
        late.on('error', () => {});
        late.resume();
        lateClosed = once(late, 'close');
        const arrived = once(server, 'upgrade');
        late.write('GET /api/global/event/ws HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n'
          + 'Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n');
        await arrived;
      } }),
    });
    try {
      await runtime.gracefulShutdown({ exitProcess: false });
      expect(warnSpy).not.toHaveBeenCalledWith('Server close timeout reached, forcing shutdown');
      expect(server.listening).toBe(false);
      await lateClosed;
    } finally { late?.destroy(); server.close(); }
  });

  it('stops the active tunnel even when auth disposal fails', async () => {
    let controller = { stop: vi.fn(async () => {}) };
    const tunnelAuthController = { suspendActiveTunnel: vi.fn(), clearActiveTunnel: vi.fn() };
    const runtime = createRuntime(null, {
      getUiAuthController: () => ({ dispose: vi.fn(async () => { throw new Error('auth store unavailable'); }) }),
      getActiveTunnelController: () => controller,
      setActiveTunnelController: (value) => { controller = value; },
      tunnelAuthController,
    });
    const stop = controller.stop;
    await expect(runtime.gracefulShutdown({ exitProcess: false })).rejects.toThrow('auth store unavailable');
    expect(stop).toHaveBeenCalledOnce(); expect(controller).toBeNull();
    expect(tunnelAuthController.suspendActiveTunnel).toHaveBeenCalledOnce();
  });

  it('disposes the Cursor SDK runtime during graceful shutdown', async () => {
    const cursorSdkRuntime = { dispose: vi.fn(async () => {}) };
    const runtime = createRuntime(null, {
      getCursorSdkRuntime: () => cursorSdkRuntime,
    });

    await runtime.gracefulShutdown({ exitProcess: false });

    expect(cursorSdkRuntime.dispose).toHaveBeenCalledTimes(1);
  });

  it('drains preparation after Cursor and continues other shutdown paths if it rejects', async () => {
    const order = [];
    const runtime = createRuntime({ close: (done) => { order.push('http'); done(); } }, {
      getCursorSdkRuntime: () => ({ dispose: async () => { order.push('cursor'); } }),
      getSessionExecutionHost: () => ({ drain: async () => { order.push('preparation'); throw new Error('failed keeper'); } }),
      getSessionTitleRuntime: () => ({ dispose: async () => { order.push('titles'); } }),
    });
    await runtime.gracefulShutdown({ exitProcess: false });
    expect(order).toEqual(['cursor', 'preparation', 'titles', 'http']);
  });

  it('closes the construction\'s session ledger after the harness and execution hosts drained, even when a drain fails', async () => {
    const order = [];
    const runtime = createRuntime({ close: (done) => { order.push('http'); done(); } }, {
      getHarnessRuntime: () => ({ drain: async () => { order.push('changes'); } }),
      getSessionExecutionHost: () => ({ drain: async () => { order.push('preparation'); throw new Error('failed keeper'); } }),
      closeSessionLedger: async () => { order.push('ledger'); },
      getSessionTitleRuntime: () => ({ dispose: async () => { order.push('titles'); } }),
    });
    await runtime.gracefulShutdown({ exitProcess: false });
    expect(order).toEqual(['changes', 'preparation', 'ledger', 'titles', 'http']);
  });

  it('flushes the durable session title outbox during graceful shutdown', async () => {
    const sessionTitleRuntime = { dispose: vi.fn(async () => {}) };
    const runtime = createRuntime(null, {
      getSessionTitleRuntime: () => sessionTitleRuntime,
    });

    await runtime.gracefulShutdown({ exitProcess: false });

    expect(sessionTitleRuntime.dispose).toHaveBeenCalledTimes(1);
  });

  it('stops the managed orchestration owner before provider runtime teardown', async () => {
    const order = [];
    const managedOrchestrationRuntime = {
      shutdown: vi.fn(async () => { order.push('managed'); }),
    };
    const cursorSdkRuntime = {
      dispose: vi.fn(async () => { order.push('cursor'); }),
    };
    const runtime = createRuntime(null, {
      getManagedOrchestrationRuntime: () => managedOrchestrationRuntime,
      getCursorSdkRuntime: () => cursorSdkRuntime,
    });

    await runtime.gracefulShutdown({ exitProcess: false });

    expect(managedOrchestrationRuntime.shutdown).toHaveBeenCalledTimes(1);
    expect(order).toEqual(['managed', 'cursor']);
  });

  it('stops browser, provider and OpenCode before HTTP teardown', async () => {
    const order = [];
    const server = {
      close: vi.fn((callback) => {
        order.push('server');
        callback();
      }),
    };
    const runtime = createRuntime(server, {
      getBrowserLeaseRuntime: () => ({ closeAll: vi.fn(async () => { order.push('browser'); }) }),
      getManagedOrchestrationRuntime: () => ({ shutdown: vi.fn(async () => { order.push('managed'); }) }),
      getCursorSdkRuntime: () => ({ dispose: vi.fn(async () => { order.push('cursor'); }) }),
      shouldSkipOpenCodeStop: () => false,
      getOpenCodePort: () => 64251,
      getOpenCodeProcess: () => ({ close: vi.fn(async () => { order.push('opencode'); }) }),
    });

    await runtime.gracefulShutdown({ exitProcess: false });

    expect(order).toEqual(['browser', 'managed', 'cursor', 'opencode', 'server']);
  });

  it('closes browser leases before managed runtime teardown', async () => {
    const order = [];
    const browserLeaseRuntime = {
      closeAll: vi.fn(async () => { order.push('browser'); }),
    };
    const managedOrchestrationRuntime = {
      shutdown: vi.fn(async () => { order.push('managed'); }),
    };
    const runtime = createRuntime(null, {
      getBrowserLeaseRuntime: () => browserLeaseRuntime,
      getManagedOrchestrationRuntime: () => managedOrchestrationRuntime,
    });

    await runtime.gracefulShutdown({ exitProcess: false });

    expect(browserLeaseRuntime.closeAll).toHaveBeenCalledWith('shutdown');
    expect(order).toEqual(['browser', 'managed']);
  });

  it('does not let a hung OpenCode close block server cleanup or process exit', async () => {
    vi.useFakeTimers();
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});
    const exit = vi.fn();
    const close = vi.fn(() => new Promise(() => {}));
    const server = {
      close: vi.fn((callback) => callback()),
    };
    const runtime = createRuntime(server, {
      process: { exit },
      shouldSkipOpenCodeStop: () => false,
      getOpenCodePort: () => 64251,
      getOpenCodeProcess: () => ({ close }),
    });
    let settled = false;

    void runtime.gracefulShutdown({ exitProcess: true }).then(() => {
      settled = true;
    });
    vi.advanceTimersByTime(1000);
    for (let index = 0; index < 8 && !settled; index += 1) await Promise.resolve();

    expect(settled).toBe(true);
    expect(close).toHaveBeenCalledTimes(1);
    expect(server.close).toHaveBeenCalledTimes(1);
    expect(exit).toHaveBeenCalledWith(0);
    expect(warnSpy).toHaveBeenCalledWith('OpenCode close timeout reached, continuing shutdown');
  });
});
