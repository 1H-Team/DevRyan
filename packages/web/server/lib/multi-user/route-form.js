// The access gate (runtime.js) decides by the text of the path, and Express
// answers by matching it. Both must mean the same route. The app matches routes
// exactly (`case sensitive routing` and `strict routing` in application.js), and
// for a limited person the gate also refuses every path that is not written in
// its one plain form, and every route family it does not know.

/**
 * The first path word below `/api` of every route a limited person's request
 * may be decided on. Adding a family here is a decision about access: classify
 * its routes in route-policy-coverage.test.js, which also checks this list.
 */
export const ROUTE_FAMILIES = new Set([
  'admin', 'agent', 'analytics', 'auth', 'behavior', 'browser', 'bug-reports', 'client-errors', 'command',
  'config', 'credential', 'debug', 'devryan', 'diagnostics', 'error-logs', 'event', 'evidence',
  'experimental', 'file', 'find', 'fs', 'git', 'github', 'global', 'lsp', 'magic-prompts', 'mcp',
  'notifications', 'opencode', 'opencode-v2', 'orchestration', 'page-state', 'path', 'permission', 'preview',
  'processes', 'project', 'projects', 'provider', 'push', 'question', 'quota', 'runtime', 'session',
  'session-activity', 'session-folders', 'sessions', 'skill', 'startup', 'stt', 'terminal', 'text', 'tts',
  'vcs', 'zen',
]);

/** Families whose second path word is always a fixed word of the route, never a value. */
export const TWO_WORD_FAMILIES = new Set(['browser', 'config', 'devryan', 'fs', 'git', 'github', 'preview']);

const ROUTE_WORD = /^[a-z][a-z0-9-]*$/;
// Letters, digits and `-._~` never need encoding; a client that encodes one names the route in another way.
const NEEDLESSLY_ENCODED = /%(?:2[de]|3[0-9]|4[1-9a-f]|5[0-9af]|6[1-9a-f]|7[0-9ae])/i;
const DOT_SEGMENT = /^(?:\.|%2e){1,2}$/i;

const isPlainPath = (apiPath) => {
  if (!apiPath.startsWith('/') || /[\\#\s]/.test(apiPath)) return false;
  const words = apiPath.slice(1).split('/');
  if (words.some((word) => DOT_SEGMENT.test(word))) return false;
  if (!ROUTE_WORD.test(words[0])) return false;
  if (words.length > 1 && TWO_WORD_FAMILIES.has(words[0]) && !ROUTE_WORD.test(words[1])) return false;
  // What follows a preview's id is the previewed app's own path.
  const own = words[0] === 'preview' && words[1] === 'proxy' ? words.slice(0, 3) : words;
  return own.every((word) => word !== '' && !NEEDLESSLY_ENCODED.test(word));
};

/** The path below `/api` as it was sent, `null` for a request outside `/api`. */
const sentApiPath = (req) => {
  // Mounted handlers see a shortened `url`; `originalUrl` keeps the sent text.
  const target = typeof req.originalUrl === 'string' ? req.originalUrl : null;
  if (target === null && typeof req.path === 'string') return req.path;
  const [sent] = String(target ?? req.url ?? '/').split('?', 1);
  if (!sent.startsWith('/')) return '';
  if (!/^\/api(?:\/|$)/i.test(sent)) return null;
  return sent.startsWith('/api/') ? sent.slice('/api'.length) : '';
};

/**
 * Why the gate may not decide on this request for a limited person: `'spelling'`,
 * `'family'`, or `null` when it may.
 */
export const routeFormRefusal = (req) => {
  const apiPath = sentApiPath(req);
  if (apiPath === null) return null;
  if (!isPlainPath(apiPath)) return 'spelling';
  return ROUTE_FAMILIES.has(apiPath.slice(1).split('/', 1)[0]) ? null : 'family';
};
