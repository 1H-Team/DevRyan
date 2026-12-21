// Headers that a reverse proxy, CDN or tunnel attaches on the way to the origin.

// Single-value headers some proxies set without any `x-forwarded-*` header.
const RELAY_HEADERS = new Set([
  'forwarded', 'via', 'x-real-ip', 'true-client-ip', 'x-client-ip', 'fly-client-ip', 'x-cluster-client-ip',
]);

// Fails closed: a request carrying any forwarding header is never direct, so
// callers must not grant it the trust they extend to a genuinely local client.
export const hasForwardingHeaders = (req) => Object.keys(req?.headers || {}).some((name) => {
  const header = name.toLowerCase();
  return RELAY_HEADERS.has(header) || header.startsWith('x-forwarded-') || header.startsWith('cf-');
});
