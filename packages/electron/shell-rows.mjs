// Electron's answers on the shell channel (design 35 §1.5; the channel is
// @devryan/web/server/lib/edge/shell-channel.js). Each row the edge starts is
// answered by the very callback startLocalServer passes the server
// in-process today, so when X4d moves a row's owner into the edge nothing on
// Electron's side changes. Until then the server keeps calling these
// callbacks in-process and the edge calls none of them.

/**
 * The channel's `handlers` and `notifications` from the server's start
 * options (`callbacks`, keyed by today's names). `notifyLeaseClosed(params)`
 * carries createBrowserLease's `onClosed` callback back to the edge as the
 * `browserLease.closed` notification, since a function cannot cross the
 * socket.
 */
export const createShellRows = (callbacks, { notifyLeaseClosed }) => {
  const callback = (name) => {
    const fn = callbacks[name];
    if (typeof fn !== 'function') throw Object.assign(new Error(`the shell row's callback ${name} is missing`), { code: 'shell_callback_missing' });
    return fn;
  };
  const object = (params) => (params && typeof params === 'object' && !Array.isArray(params) ? params : {});
  return {
    handlers: {
      checkpoint: async () => { await callback('onRuntimeBundleCheckpoint')(); return null; },
      restartHost: async () => (await callback('onRestartHost')()) ?? null,
      'browserCdp.bridgeStatus': async () => (await callback('getBrowserCdpBridgeStatus')()) ?? null,
      'browserLease.snapshot': (params) => callback('getBrowserLeaseObservationSnapshot')(object(params)),
      'browserLease.create': (params) => {
        const request = object(params);
        return callback('createBrowserLease')({
          ...request,
          onClosed: (detail) => notifyLeaseClosed({ leaseId: typeof request.leaseId === 'string' ? request.leaseId : null, detail: detail ?? null }),
        });
      },
      'browserLease.touch': (params) => callback('touchBrowserLease')(object(params)),
      'browserLease.release': (params) => callback('releaseBrowserLease')(object(params)),
      'browser.managedEnvironment': () => callback('getManagedBrowserEnvironment')(),
      'app.metrics': () => callback('getAppMetrics')(),
      'browserLease.observe': (params, { signal }) => callback('openBrowserLeaseObservationStream')({ ...object(params), signal }),
    },
    notifications: {
      'desktop.notification': (payload) => callback('onDesktopNotification')(payload),
      'openCode.startupStatus': (text) => callback('onOpenCodeStartupStatus')(typeof text === 'string' ? text : ''),
    },
  };
};
