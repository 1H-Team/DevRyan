import { localPort } from '../security/edge-facts.js';

export const LEGACY_UI_SESSION_COOKIE = 'oc_ui_session';

export function uiSessionCookieName(port) {
  if (!Number.isInteger(port) || port < 1 || port > 65535) throw new TypeError('The UI session requires the actual listening port');
  return `${LEGACY_UI_SESSION_COOKIE}_${port}`;
}

// The port the client connected to (the accepted socket's, or behind the edge its
// verified facts), never HTTP Host/forwarded headers.
export function requestUiSessionCookieName(req) {
  const port = localPort(req);
  return Number.isInteger(port) && port > 0 && port <= 65535 ? uiSessionCookieName(port) : null;
}
