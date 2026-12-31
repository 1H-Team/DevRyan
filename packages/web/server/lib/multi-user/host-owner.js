/** The enrolled local owner or a managed administrator behind `req`, else null. */
export const resolveHostOwner = async (runtime, req, res) => {
  const local = runtime.connection.authenticateLocalOwner(req);
  if (local) return local;
  const principal = await runtime.resolvePrincipal?.(req, res);
  return principal?.role === 'admin' && principal.scope === 'managed' && !principal.offlineGrace ? principal : null;
};

const COOKIE_LIMIT = 8 * 1024;

/**
 * Whether a call the app made over the shell channel is the host owner's.
 * `cookie` is the Cookie header the app sends with its API requests. The
 * channel proves the app, so without accounts it is the owner; with accounts
 * whoever is signed in there must be one.
 */
export const ownsHost = async (runtime, cookie) => {
  if (!runtime.connection) return runtime.enabled !== true;
  if (!runtime.connection.configured) return true;
  if (typeof cookie !== 'string' || cookie.length > COOKIE_LIMIT || /[\r\n\0]/.test(cookie)) return false;
  // The app is on this machine and nobody forwards for it: the request it would have made.
  const req = { method: 'GET', url: '/', headers: { cookie, host: '127.0.0.1' }, socket: { remoteAddress: '127.0.0.1' } };
  try { return await resolveHostOwner(runtime, req) !== null; } catch { return false; }
};
