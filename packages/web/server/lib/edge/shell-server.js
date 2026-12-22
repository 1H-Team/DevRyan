// A server whose app does not host it: the callbacks an app passes
// `startWebUiServer` in-process and the calls it makes on the handle, as rows
// of the shell channel (shell-link.js carries them; SHELL_ROWS names each).
// The application is started with the same options and sees no difference. A
// link that is lost is made again; only the calls that were open on it fail.
import { createAgentBrowserSetup } from '../agent-browser/setup.js';
import { createSshRemotes } from '../ssh-remotes/remotes.js';
import { hostDataRoot } from './previous-server.js';
import { keepShellLink } from './shell-link.js';

/** How often the diagnostics are pushed to the app (shell.rs PUSH_INTERVAL). */
const DIAGNOSTICS_INTERVAL_MS = 1_000;

const NO_HANDLER = Object.freeze(['shell_no_handler']);
/** The app has no handler, or cannot be reached: the link or its channel has ended. */
const NO_APP = Object.freeze([...NO_HANDLER, 'shell_peer_gone', 'shell_closed', 'shell_protocol']);

/** The value of `call`, or undefined when it failed with one of `codes`: what a server without an app gets. */
const optional = async (call, codes) => {
  try { return await call; } catch (error) {
    if (codes.includes(error?.code)) return undefined;
    throw error;
  }
};

/** The start options that carry the server's callbacks to the app; `leaseClosed` takes its `browserLease.closed`. */
export function createShellCallbacks(getLink, { browserCdpDiscoveryToken }, { port, createBrowserSetup = createAgentBrowserSetup, log = console } = {}) {
  // A function cannot cross the socket: each lease's onClosed waits here under its id.
  const onClosed = new Map();
  const call = (method, params) => getLink().call(method, params);
  const browserSetup = createBrowserSetup({ dataRoot: hostDataRoot(), port, discoveryToken: browserCdpDiscoveryToken, log,
    // An app that has a browser says how its bridge is; the answer itself is the leases' concern.
    hasBrowser: async () => { try { await call('browserCdp.bridgeStatus'); return true; } catch { return false; } } });
  return {
    leaseClosed: (params) => {
      const closed = onClosed.get(params?.leaseId);
      onClosed.delete(params?.leaseId);
      closed?.(params.detail ?? undefined);
    },
    options: {
      onRuntimeBundleCheckpoint: async () => { await optional(call('checkpoint'), NO_HANDLER); },
      onRestartHost: () => call('restartHost'),
      onDesktopNotification: (payload) => { getLink().notify('desktop.notification', payload); },
      onOpenCodeStartupStatus: (text) => { getLink().notify('openCode.startupStatus', text); },
      getIsWindowFocused: () => getLink().lastPushed('window.focused') === true,
      getBrowserCdpBridgeStatus: () => call('browserCdp.bridgeStatus'),
      getBrowserCdpDiscoveryToken: () => browserCdpDiscoveryToken,
      getBrowserLeaseObservationSnapshot: (request) => call('browserLease.snapshot', request),
      openBrowserLeaseObservationStream: ({ signal, ...request }) => getLink().stream('browserLease.observe', request, { signal }),
      createBrowserLease: async ({ onClosed: closed, ...request }) => {
        onClosed.set(request.leaseId, closed);
        try { return await call('browserLease.create', request); } catch (error) {
          onClosed.delete(request.leaseId);
          throw error;
        }
      },
      touchBrowserLease: (request) => call('browserLease.touch', request),
      releaseBrowserLease: async (request) => {
        const released = await call('browserLease.release', request);
        onClosed.delete(request?.leaseId);
        return released;
      },
      // Prepared here, not by the app: `browser.managedEnvironment` is only Electron's own.
      getManagedBrowserEnvironment: () => browserSetup.getManagedEnvironment(),
      getAppMetrics: async () => (await optional(call('app.metrics'), NO_APP)) ?? null,
      // The app asks for it once its window is up (`openCode.resumeDeferredStartup`), as Electron does.
      deferOpenCodeStartup: true,
    },
  };
}

/** The app's calls, answered by the handle; one that comes during the start waits for it. `callEdge` calls the edge's own rows. */
export function createShellHandlers(started, { onStopped, callEdge }) {
  const discard = async (work) => { await work; return null; };
  const sshRemotes = started.then((handle) => createSshRemotes({ ...handle.sshRemotes, edge: callEdge }));
  sshRemotes.catch(() => {});
  const sshHandlers = Object.fromEntries(['list', 'save', 'import', 'connect', 'disconnect', 'logs'].map((name) => `sshRemotes.${name}`)
    .map((name) => [name, async (params) => (await sshRemotes)[name](params)]));
  // One stop at a time: the application answers a second one at once, before the first has finished.
  let stopping = null;
  const stop = () => {
    stopping ??= (async () => { await (await started).stop({ exitProcess: false }); })();
    stopping.catch(() => { stopping = null; });
    return stopping;
  };
  return {
    ...sshHandlers,
    'runtimeBundle.inspect': async (params) => (await started).runtimeBundle.inspect(params ?? undefined),
    'runtimeBundle.resume': async (params) => (await started).runtimeBundle.resume(params ?? undefined),
    issueLocalOwnerSession: async () => (await started).issueLocalOwnerSession(),
    'quitRisk.status': async () => (await started).getQuitRiskStatus(),
    'openCode.restart': async () => discard((await started).restartOpenCode()),
    'openCode.resumeDeferredStartup': async () => discard((await started).resumeDeferredOpenCodeStartup()),
    'openCode.isReady': async () => (await started).isReady() === true,
    // A refused stop is the call's error and the server goes on, so the app can ask again.
    'server.stop': async () => {
      await stop();
      onStopped();
      return null;
    },
  };
}

/**
 * Starts the server with `start(options)` for the app behind the edge's shell
 * channel and returns the handle. After a granted `server.stop` the answer is
 * handed to the edge, then the process exits with 0.
 */
export async function startUnderShell(start, options, shell, { connect = keepShellLink, exit = (code) => process.exit(code), log = console, createBrowserSetup } = {}) {
  let link = null;
  const callbacks = createShellCallbacks(() => link, shell, { port: options.edge.publicPort, createBrowserSetup, log });
  let settle;
  const started = new Promise((resolve, reject) => { settle = { resolve, reject }; });
  // A failed start is the caller's to report; a waiting call hears it too.
  started.catch(() => {});
  let diagnostics;
  link = await connect({
    dir: options.edge.dir,
    key: options.edge.key,
    log,
    notifications: { 'browserLease.closed': callbacks.leaseClosed },
    handlers: createShellHandlers(started, {
      callEdge: (method, params) => link.call(method, params),
      onStopped: () => {
        clearInterval(diagnostics);
        // After the answer, which is written once this handler has returned.
        setImmediate(() => { void link.close().then(() => exit(0)); });
      },
    }),
  });
  try {
    const handle = await start({ ...options, ...callbacks.options });
    const push = () => link.push('diagnostics', {
      sessionChangeRead: handle.getSessionChangeReadDiagnostics?.() ?? null,
      hostStall: handle.getHostStallDiagnostics?.() ?? null,
    });
    push();
    diagnostics = setInterval(push, DIAGNOSTICS_INTERVAL_MS);
    diagnostics.unref();
    settle.resolve(handle);
    return handle;
  } catch (error) {
    settle.reject(error);
    throw error;
  }
}
