import { isEncryptedSocket } from './edge-facts.js';
import { requestUiSessionCookieName } from '../ui-auth/session-cookie.js';

const rejectWebSocketUpgrade = (socket, statusCode, reason) => {
  if (!socket || socket.destroyed) {
    return;
  }

  const message = typeof reason === 'string' && reason.trim().length > 0 ? reason.trim() : 'Bad Request';
  const body = Buffer.from(message, 'utf8');
  const statusText = {
    400: 'Bad Request',
    401: 'Unauthorized',
    403: 'Forbidden',
    404: 'Not Found',
    500: 'Internal Server Error',
  }[statusCode] || 'Bad Request';

  try {
    socket.write(
      `HTTP/1.1 ${statusCode} ${statusText}\r\n` +
      'Connection: close\r\n' +
      'Content-Type: text/plain; charset=utf-8\r\n' +
      `Content-Length: ${body.length}\r\n\r\n`
    );
    socket.write(body);
  } catch {
  }

  try {
    socket.destroy();
  } catch {
  }
};

// Pages of another site may open the app (a link in a mail, a tunnel or invitation
// link), which is a GET of a page. They may not call it, and neither may a page of
// another port of this machine: the browser sends it our cookies. Below a preview's own
// path the previewed app decides, as it does without DevRyan; the target's id and
// cookie protect that path (../preview/proxy-runtime.js).
const PREVIEW_PATH = /^\/api\/preview\/proxy\/[a-f0-9]{16,64}(?:\/|$)/i;
const CALL_PATH = /^\/(?:api|auth)(?:\/|$)/i;
// The link `devryan` prints to enrol the owner. The page only holds a button; its own
// POST wants the link's token and our `Origin` (../multi-user/local-owner-bootstrap.js).
const OWNER_LINK = '/auth/local-owner-bootstrap';
// The page an agent opens in the person's browser to ask its questions.
const INTERVIEW_PATH = /^\/api\/devryan\/interviews\//i;

/**
 * Whether a page of another site or port made the browser send this request, or may
 * have, and it is more than opening a page of the app. `none` is a typed address, or one
 * that another program or a browser feature opened; nothing in DevRyan needs that for
 * `/api` or `/auth` but the two pages above. Only browsers that send `Sec-Fetch-Site`
 * say so; a request without it (the CLI, a server, an older browser) is not
 * refused here. A foreign `Origin` or `Host` is refused after this, by
 * ../tunnels/access-control.js.
 */
export const isCrossSiteCall = ({ method, headers }, pathname) => {
  const said = (name) => String(headers[name] ?? '').trim().toLowerCase();
  const site = said('sec-fetch-site');
  if (!['cross-site', 'same-site', 'none'].includes(site) || PREVIEW_PATH.test(pathname)) return false;
  // Fetched before anybody opens it. A page can ask for that, and the browser then says `none`, as for a typed address.
  const ahead = [said('sec-purpose'), said('purpose')].some((purpose) => purpose.includes('prefetch'));
  const navigates = said('sec-fetch-mode') === 'navigate';
  const opensPage = method === 'GET' && !ahead && navigates && said('sec-fetch-dest') === 'document';
  if (pathname === OWNER_LINK && opensPage) return false;
  if (site === 'none') return (ahead || navigates) && CALL_PATH.test(pathname) && !(opensPage && INTERVIEW_PATH.test(pathname));
  return !['GET', 'HEAD'].includes(method) || CALL_PATH.test(pathname);
};

/** Refuses such requests before every route, sign-in included. Register it first. */
export const registerCrossSiteBoundary = (app, server) => {
  app.use((req, res, next) => (isCrossSiteCall(req, req.path)
    ? res.status(403).json({ code: 'cross_site_request', error: 'DevRyan does not answer requests from another website' })
    : next()));
  server.prependListener('upgrade', (req, socket) => {
    const [pathname] = String(req.url).split('?');
    if (isCrossSiteCall(req, pathname)) rejectWebSocketUpgrade(socket, 403, 'Invalid origin');
  });
};

/**
 * For every HTML page of the app that the server sends: only the app may show it in a frame.
 * A page with a policy of its own sets that after this, `frame-ancestors` included.
 */
export const allowOwnFramesOnly = (res) => {
  res.setHeader('Content-Security-Policy', "frame-ancestors 'self'");
  // For engines without `frame-ancestors`.
  res.setHeader('X-Frame-Options', 'SAMEORIGIN');
};

export const createRequestSecurityRuntime = (deps) => {
  const { readSettingsFromDiskMigrated } = deps;

  const getUiSessionTokenFromRequest = (req) => {
    const cookieHeader = req?.headers?.cookie;
    if (!cookieHeader || typeof cookieHeader !== 'string') {
      return null;
    }
    const segments = cookieHeader.split(';');
    for (const segment of segments) {
      const [rawName, ...rest] = segment.split('=');
      const name = rawName?.trim();
      if (!name) continue;
      if (name !== requestUiSessionCookieName(req)) continue;
      const value = rest.join('=').trim();
      try {
        return decodeURIComponent(value || '');
      } catch {
        return value || null;
      }
    }
    return null;
  };

  const getRequestOriginCandidates = async (req) => {
    const origins = new Set();
    const forwardedProto = typeof req.headers['x-forwarded-proto'] === 'string'
      ? req.headers['x-forwarded-proto'].split(',')[0].trim().toLowerCase()
      : '';
    const protocol = forwardedProto || (isEncryptedSocket(req) ? 'https' : 'http');

    const forwardedHost = typeof req.headers['x-forwarded-host'] === 'string'
      ? req.headers['x-forwarded-host'].split(',')[0].trim()
      : '';
    const host = forwardedHost || (typeof req.headers.host === 'string' ? req.headers.host.trim() : '');

    if (host) {
      origins.add(`${protocol}://${host}`);
      const [hostname, port] = host.split(':');
      const normalizedHost = typeof hostname === 'string' ? hostname.toLowerCase() : '';
      const portSuffix = typeof port === 'string' && port.length > 0 ? `:${port}` : '';
      if (normalizedHost === 'localhost') {
        origins.add(`${protocol}://127.0.0.1${portSuffix}`);
        origins.add(`${protocol}://[::1]${portSuffix}`);
      } else if (normalizedHost === '127.0.0.1' || normalizedHost === '[::1]') {
        origins.add(`${protocol}://localhost${portSuffix}`);
      }
    }

    try {
      const settings = await readSettingsFromDiskMigrated();
      if (typeof settings?.publicOrigin === 'string' && settings.publicOrigin.trim().length > 0) {
        origins.add(new URL(settings.publicOrigin.trim()).origin);
      }
    } catch {
    }

    return origins;
  };

  const isRequestOriginAllowed = async (req) => {
    const originHeader = typeof req.headers.origin === 'string' ? req.headers.origin.trim() : '';
    if (!originHeader) {
      return false;
    }

    let normalizedOrigin = '';
    try {
      normalizedOrigin = new URL(originHeader).origin;
    } catch {
      return false;
    }

    const allowedOrigins = await getRequestOriginCandidates(req);
    return allowedOrigins.has(normalizedOrigin);
  };

  return {
    getUiSessionTokenFromRequest,
    rejectWebSocketUpgrade,
    isRequestOriginAllowed,
  };
};
