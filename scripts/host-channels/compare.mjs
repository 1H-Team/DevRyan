// The host-channel comparer (X5-0, H1): two recordings of the same target
// (tap.mjs), compared exactly after three rules, as the dual-run and backend
// comparers do (docs/TESTING.md, "Host-channel recordings"):
//   P  identifiers paired by position: within each pair of tapped processes, the
//      k-th distinct identifier of a class in one recording is paired with the
//      k-th of the same class in the other; both are written as `⟨class k⟩`.
//      Identifiers are numbered channel by channel (stdio, writer processes and
//      files, HTTP, bridge, events, then SQL), each in record order: across
//      channels the records of one process interleave as its concurrent readers
//      happen to run, within one they follow the product's own order. Classes:
//      UUIDs, OpenCode identifiers (`ses_…`, each prefix a class of its own), temporary folder names
//      (`…-XXXXXX`), loopback ports, values at token keys (the HTTP and bridge
//      tokens, a bearer), values at pid keys, hexadecimal values at instance
//      keys (a project identifier among them: the root commit of a workspace
//      the run creates), and SHA-256 digests at digest keys (a digest of
//      inputs that hold times or identifiers differs as they do). A pair the
//      records contradict is a difference of the `identifier-pairing` check.
//   W  times by window: a number at a time key that is a plausible epoch time is
//      written `⟨time⟩` when it lies between the process's first record and the
//      record that carries it, and kept otherwise; a duration (`durationMs`, a
//      `…Ms` key) is written `⟨duration⟩` when it is no longer than the process
//      has run. An ISO time string is treated like an epoch time. A time key is
//      also a snake_case one (`time_created`, `created_at`). A time at a time key
//      after the record, by at most a day, is written `⟨time +N min⟩` (an expiry
//      the run sets from its own clock, N its distance from the record rounded to
//      the minute). An HTTP date (`Thu, 17 Dec 2026 08:06:15 GMT`) is a time too.
// Before both rules, encoded values are opened (expand): a string holding a JSON
// object or array (a row's `data` column, a stored credential) is compared as
// that JSON, and base64 process output (the bridge's `stdout`) as its text.
//   R  repeated reads: consecutive records of one stream whose canonical form is
//      equal are counted once, with their number kept apart (`repeats`): how often
//      a poll ran depends on time, not on the contract. Consecutive reads of the
//      same request (an HTTP GET, an SQL read with the same parameters) are one
//      poll, compared by its last answer: what a poll saw while the state moved
//      depends on when it ran.
//   F  file contracts are compared by presence at start and exit; their bytes hold
//      times, pids and paths. HTTP headers are compared sorted by name, without
//      `content-length` (the body is compared).
// Records are compared per stream, in order: the stdio stream of each
// controller, each writer process, the HTTP requests and the bridge calls of a
// controller per session (a record names its session by a `sessionID`) and route
// or bridge method (with its operation or command line), each
// event stream per session, the SQL statements per database, session (the
// first session identifier among the parameters) and statement text, and the
// confined helper launches per command line. The interleaving of different
// statements, and of different helper commands, is not compared: the server's
// readers and its Git status probes run concurrently, so the order in which
// they reach the database or the launcher is the scheduler's, not the
// contract's. Everything else must be equal. The checks, each named in the differences it reports:
export const CHECKS = Object.freeze({
  processes: 'the same tapped processes, in start order, each by its script',
  'channel-armed': 'every channel armed in every process (a process whose tap did not arm a channel records nothing on it)',
  'tap-integrity': 'each process\'s end line counts exactly the records its file holds, per channel',
  streams: 'the same streams on each side (a stream only one side has is named; an SQL stream is an `sql-statements` difference)',
  'stream-length': 'each stream has the same number of records (after rule R)',
  'stream-order': 'each stream\'s records in the same order (a record found elsewhere in its stream is named as moved)',
  'identifier-pairing': 'identifiers paired by position agree at every site',
  'read-moment': 'explained, not failed: an HTTP GET read (a poll) whose answer, or whose being made at all, differs because it ran at another moment of the state it reads; its identifiers pair to other messages for the same reason',
  'sql-statements': 'the same SQL statements, with the same parameters and rows, per database, session and statement, in order',
  value: 'every other value equal',
});
import fs from 'node:fs';
import path from 'node:path';
import { deepDifference } from '../backend-conformance/compare.mjs';
import { CHANNELS } from './tap.mjs';

/** Reads every tap file of a recording folder, in the order the processes started. */
export function readRecording(dir) {
  const files = fs.readdirSync(dir).filter((name) => /^tap-\d+\.ndjson$/.test(name));
  const processes = files.map((name) => {
    const text = fs.readFileSync(path.join(dir, name), 'utf8');
    const records = [];
    const unreadable = [];
    for (const line of text.split('\n')) {
      if (!line) continue;
      try { records.push(JSON.parse(line)); } catch { unreadable.push(line.slice(0, 120)); }
    }
    return { file: name, records, unreadable };
  });
  processes.sort((a, b) => (a.records[0]?.w ?? 0) - (b.records[0]?.w ?? 0) || (a.records[0]?.pid ?? 0) - (b.records[0]?.pid ?? 0));
  return { dir, processes };
}

// ------------------------------------------------------------------ rule P
const CLASSES = Object.freeze([
  { name: 'uuid', pattern: /(?<![0-9a-fA-F])[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}(?![0-9a-fA-F])/g },
  { name: 'id', pattern: /\b[a-z]{2,8}(?:_[a-z]{2,12})?_[0-9A-Za-z]{20,40}\b/g },
  { name: 'digest', pattern: /(?<![0-9a-f])[0-9a-f]{64}(?![0-9a-f])/g },
  { name: 'hex', pattern: /(?<![0-9a-f])[0-9a-f]{32}(?![0-9a-f])/g },
  { name: 'suffix', pattern: /(?<=[a-z]-)[0-9a-f]{8}(?![0-9A-Za-z-])/g },
  { name: 'tmp', pattern: /(?<=\/)[A-Za-z][\w.]*(?:-[\w.]+)*-[A-Za-z0-9]{6}(?=\/|"|\\|$)/g },
  { name: 'port', pattern: /(?<=(?:127\.0\.0\.1|localhost|\[::1\]):)\d{2,5}\b/g },
]);
const kindOfMatch = (name, value) => (name === 'id' ? `id ${value.slice(0, value.lastIndexOf('_'))}` : name);
const TOKEN_KEY = /^(?:httpToken|token|bearer|accessToken|refreshToken|authorization|nonce)$/i;
const PID_KEY = /^(?:pid|childPid|ownerPid|parentPid|processPid|leaderPid)$/;
const INSTANCE_KEY = /^(?:instanceID|nativeInstanceID|controllerInstanceID|runID|callID|attemptID|leaseID|ownerID|intentID|grantID|epochID|token|projectID|project_id)$/;
const DIGEST_KEY = /(?:sha256|Sha256|SHA256|digest|Digest|fingerprint|Fingerprint)$/;
const SLUG_KEY = /^slug$/;
const TRACE_KEY = /^(?:traceID|spanID|parentSpanID|traceId|spanId|parentSpanId)$/;
/** Values at declared keys that become identifiers of their own class. */
function declaredValues(value, out, key = '') {
  if (Array.isArray(value)) {
    // A header pair list: ['authorization', 'Bearer …'].
    if (value.length === 2 && typeof value[0] === 'string' && typeof value[1] === 'string' && TOKEN_KEY.test(value[0])) out.push(['token', value[1].replace(/^Bearer\s+/i, '')]);
    for (const item of value) declaredValues(item, out, key);
    return out;
  }
  if (value && typeof value === 'object') {
    for (const [name, item] of Object.entries(value)) {
      if (typeof item === 'string' && item.length >= 16 && TOKEN_KEY.test(name)) out.push(['token', item.replace(/^Bearer\s+/i, '')]);
      else if (typeof item === 'number' && Number.isInteger(item) && item > 0 && PID_KEY.test(name)) out.push(['pid', String(item)]);
      else if (typeof item === 'string' && /^[0-9a-f-]{16,64}$/i.test(item) && INSTANCE_KEY.test(name)) out.push(['instance', item]);
      else if (typeof item === 'string' && /^[0-9a-f]{64}$/.test(item) && DIGEST_KEY.test(name)) out.push(['digest', item]);
      else if (typeof item === 'string' && /^[a-z]+(?:-[a-z]+)+$/.test(item) && SLUG_KEY.test(name)) out.push(['slug', item]);
      else if (typeof item === 'string' && /^[0-9a-f]{16,32}$/.test(item) && TRACE_KEY.test(name)) out.push(['trace', item]);
      else declaredValues(item, out, name);
    }
  }
  return out;
}
const payloadOf = (record) => { const { seq: _seq, t: _t, w: _w, ...rest } = record; return rest; };
const CHANNEL_ORDER = Object.freeze(['stdio', 'writer', 'http', 'bridge', 'events', 'sql']);
const channelRank = (record) => { const at = CHANNEL_ORDER.indexOf(record.kind === 'sql' ? 'sql' : record.channel ?? 'stdio'); return at === -1 ? CHANNEL_ORDER.length : at; };

/** The identifiers of one process, each class in order of first appearance, channel by channel (rule P): Map<class, string[]>. */
export function identifiersOf(input) {
  const records = input.map((record, index) => ({ record, index })).sort((a, b) => channelRank(a.record) - channelRank(b.record) || a.index - b.index).map(({ record }) => record);
  const order = new Map();
  const seen = new Set();
  const add = (kind, value) => {
    const key = `${kind}\u0000${value}`;
    if (seen.has(key)) return;
    seen.add(key);
    if (!order.has(kind)) order.set(kind, []);
    order.get(kind).push(value);
  };
  for (const record of records) {
    const payload = payloadOf(record);
    for (const [kind, value] of declaredValues(payload, [])) add(kind, value);
    const text = JSON.stringify(payload);
    // OpenCode identifiers are classed by their prefix (`id ses`, `id msg`, …): each kind is numbered on its own.
    for (const match of matchesOf(text)) add(match.kind, match.value);
  }
  // An OpenCode identifier encodes when it was made (12 hexadecimal digits of time and counter after the prefix): a class made
  // only of such identifiers is numbered in that order, which does not depend on how the readers that saw them interleaved.
  for (const [kind, values] of order) {
    if (kind.startsWith('id ') && values.every((value) => TIMED_ID.test(value))) values.sort((a, b) => { const x = a.slice(a.indexOf('_') + 1, a.indexOf('_') + 13); const y = b.slice(b.indexOf('_') + 1, b.indexOf('_') + 13); return x < y ? -1 : x > y ? 1 : a < b ? -1 : a > b ? 1 : 0; });
  }
  return order;
}
const TIMED_ID = /^[a-z]{2,8}_[0-9a-f]{12}[0-9A-Za-z]{14}$/;

// ------------------------------------------------------------------ expansion (before rules P and W)
const BASE64 = /^(?:[A-Za-z0-9+/]{4})+(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/;
const OUTPUT_KEY = /^(?:stdout|stderr|output|data)$/;
/**
 * A record with its encoded values opened, so the rules see what they hold: a string holding a JSON
 * object or array (a row's `data` column, an HTTP body, a stored credential) becomes `{ json }`, and
 * base64 process output (the bridge's `stdout`) that decodes to text becomes `{ base64 }` with that text,
 * a base64url JSON object (a page cursor, `eyJ…`) becomes `{ base64: { json } }`, and a percent-encoded
 * path (the `x-opencode-directory` header) becomes `{ uri }` with the path.
 */
export function expand(value, key = '') {
  if (typeof value === 'string') {
    if (/^\s*[[{]/.test(value)) { try { const json = JSON.parse(value); if (json && typeof json === 'object') return { json: expand(json) }; } catch { /* not JSON */ } }
    if (/%2F/i.test(value) && !/\s/.test(value)) { try { return { uri: decodeURIComponent(value) }; } catch { /* not percent-encoded */ } }
    if (/^eyJ[A-Za-z0-9_-]+={0,2}$/.test(value)) { try { const json = JSON.parse(Buffer.from(value, 'base64url').toString('utf8')); if (json && typeof json === 'object') return { base64: { json: expand(json) } }; } catch { /* not a JSON cursor */ } }
    if (OUTPUT_KEY.test(key) && value.length >= (key === 'data' ? 16 : 4) && BASE64.test(value)) {
      const text = Buffer.from(value, 'base64').toString('utf8');
      if (!text.includes('\uFFFD') && !/[\u0000-\u0008\u000E-\u001F]/.test(text)) return { base64: text };
    }
    return value;
  }
  if (Array.isArray(value)) return value.map((item) => expand(item, key));
  if (value && typeof value === 'object') return Object.fromEntries(Object.entries(value).map(([name, item]) => [name, expand(item, name)]));
  return value;
}
const expandProcess = (process) => ({ ...process, records: process.records.map((record) => (record.channel ? expand(record) : record)) });

/** Writes each identifier as `⟨class k⟩` (longest first, whole tokens only). */
export function createCanonicaliser(order) {
  const table = [];
  const numbers = new Map();
  for (const [kind, values] of order) values.forEach((value, index) => {
    const name = `⟨${kind} ${index + 1}⟩`;
    // Pids and ports are also numbers; a pid is replaced only as a number (at any key), never inside text.
    if (/^\d+$/.test(value) && Number(value) >= 100) numbers.set(Number(value), name);
    if (kind !== 'pid') table.push([value, name]);
    // A UUID also appears as a title the product derives from it (`Native Queue Cfa40195 2885 …`).
    if (kind === 'uuid') table.push([value.split('-').map((part) => part[0].toUpperCase() + part.slice(1)).join(' '), `⟨${kind} ${index + 1} title⟩`]);
  });
  table.sort(([a], [b]) => b.length - a.length);
  const byValue = new Map(table);
  const anyToken = table.length ? new RegExp(table.map(([value]) => value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('|'), 'g') : null;
  const TOKEN_CHAR = /[A-Za-z0-9]/;
  const text = (input) => {
    if (!anyToken || typeof input !== 'string') return input;
    return input.replace(anyToken, (match, offset, whole) => {
      const before = whole[offset - 1] ?? '';
      const after = whole[offset + match.length] ?? '';
      if ((TOKEN_CHAR.test(before) && TOKEN_CHAR.test(match[0])) || (TOKEN_CHAR.test(after) && TOKEN_CHAR.test(match[match.length - 1]))) return match;
      return byValue.get(match) ?? match;
    });
  };
  const value = (input) => {
    if (typeof input === 'string') return text(input);
    if (typeof input === 'number' && numbers.has(input)) return numbers.get(input);
    if (Array.isArray(input)) return input.map(value);
    if (input && typeof input === 'object') return Object.fromEntries(Object.entries(input).map(([key, item]) => [text(key), value(item)]));
    return input;
  };
  return { value, text, size: table.length };
}

// ------------------------------------------------------------------ rule W
const TIME_KEY = /^(?:time|at|created|updated|completed|started|ended|start|end|timestamp|expires|expiresAt|deadline|since|until|now|w|lastUsed|refreshedAt|mtime|mtimeMs|ctime|ctimeMs|birthtime|birthtimeMs|atime|atimeMs)$|(?:At|Time)$|^time_[a-z_]+$|^[a-z_]+_(?:at|time)$|^(?:entered|finished|exited|began|settled)$/;
const DURATION_KEY = /(?:Ms|Millis|Duration)$|^(?:duration|elapsed|elapsedMs|durationMs|latency|ttft)$/;
const SETTING_KEY = /(?:Interval|Timeout|Delay|Min|Max|Limit|Window|Ttl|Budget|Grace|Backoff)[A-Za-z]*Ms$/;
const EPOCH_LOW = 1_500_000_000_000;
const EPOCH_HIGH = 4_000_000_000_000;
const ISO = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z$/;
const DAY = 86_400_000;
const HTTP_DATE = /^(?:Mon|Tue|Wed|Thu|Fri|Sat|Sun), \d{2} (?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec) \d{4} \d{2}:\d{2}:\d{2} GMT$/;
export function windowTimes(input, { from, to, span }, key = '', inTime = false) {
  if (typeof input === 'number' && Number.isFinite(input)) {
    if ((inTime || TIME_KEY.test(key)) && input >= EPOCH_LOW && input <= EPOCH_HIGH) {
      if (input >= from - 1000 && input <= to + 1000) return '⟨time⟩';
      if (input > to && input <= to + DAY) return `⟨time +${Math.round((input - to) / 60_000)} min⟩`;
      return input;
    }
    // A configured interval, timeout or limit (`publicationWakeMinIntervalMs`) is a setting, not a measured duration.
    if (DURATION_KEY.test(key) && !SETTING_KEY.test(key) && input >= 0) return input <= span + 1000 ? '⟨duration⟩' : input;
    return input;
  }
  if (typeof input === 'string' && ISO.test(input)) { const at = Date.parse(input); return at >= from - 1000 && at <= to + 1000 ? '⟨time⟩' : input; }
  if (typeof input === 'string' && HTTP_DATE.test(input)) { const at = Date.parse(input); return at >= from - 1000 && at <= to + 1000 ? '⟨time⟩' : input; }
  if (Array.isArray(input)) return input.map((item) => windowTimes(item, { from, to, span }, key, inTime));
  // Every number in a `time` object is a time (OpenCode's `time: { created, busy, compacting, … }`).
  if (input && typeof input === 'object') return Object.fromEntries(Object.entries(input).map(([name, item]) => [name, windowTimes(item, { from, to, span }, name, key === 'time')]));
  return input;
}

// ------------------------------------------------------------------ streams
const SESSION_KEYS = new Set(['sessionID', 'sessionId', 'session_id', 'rootSessionID']);
/** The first session identifier a payload names (breadth first, a few levels deep), or null. */
export function sessionOf(value) {
  let level = [value];
  for (let depth = 0; depth < 5 && level.length; depth += 1) {
    const next = [];
    for (const item of level) {
      if (!item || typeof item !== 'object') continue;
      for (const [key, child] of Object.entries(item)) {
        if (SESSION_KEYS.has(key) && typeof child === 'string' && child) return child;
        if (child && typeof child === 'object') next.push(child);
      }
    }
    level = next;
  }
  return null;
}
/** The first session identifier among an SQL statement's parameters (canonical or raw), or null. */
const sqlSessionOf = (params) => (Array.isArray(params) ? params.flat(2).find((item) => typeof item === 'string' && /^(?:ses_[0-9A-Za-z]{20,40}|⟨id ses \d+⟩)$/.test(item)) ?? null : null);
const sessionInPath = (target) => /\/session\/([^/?]+)/.exec(String(target ?? ''))?.[1] ?? null;

/** The stream a canonical record belongs to (see the header); `controllerOf` maps HTTP, event and bridge lanes to their controller. */
export function streamOf(record) {
  switch (record.channel) {
    case 'stdio': return `stdio ${record.lane}${record.kind === 'command' ? ` ${record.session ?? '-'} ${record.action}` : ''}`;
    case 'writer':
      if (record.kind === 'sql') return `sql ${record.db} ${sqlSessionOf(record.params) ?? '-'} ${record.method} ${String(record.sql).replace(/\s+/g, ' ').trim()}`;
      if (record.kind === 'file') return `files ${record.bundle} ${record.phase}`;
      // A helper launch's stream is its command words (the arguments that are not paths): its paths are compared in the stream.
      if (record.kind === 'helper') return `helpers ${JSON.stringify(record.argv.filter((arg) => !String(arg).includes('/')))}`;
      return `writer ${record.lane}`;
    case 'http': return `http ${record.controller} ${record.session ?? '-'}${record.request ? ` ${record.request.method} ${record.request.path}` : ''}`;
    case 'events': return `events ${record.controller} ${record.session ?? '-'}`;
    case 'bridge': return `bridge ${record.controller} ${record.session ?? '-'} ${record.method}${typeof record.params?.operation === 'string' ? ` ${record.params.operation}` : ''}${Array.isArray(record.params?.args) ? ` ${JSON.stringify(record.params.args)}` : ''}`;
    default: return `other ${record.kind}`;
  }
}

/**
 * One process's records in canonical form, grouped into streams: Map<stream, entries>,
 * each entry `{ seq, kind, canonical (the JSON text), value, repeats }`.
 */
export function streamsOf(process, { canonical, windows = true, keepRaw = false } = {}) {
  const records = process.records.filter((record) => record.channel);
  const from = process.records[0]?.w ?? 0;
  // HTTP, event and bridge lanes are one request, stream or call each: they carry their controller lane and, once known, their session.
  const laneController = new Map();
  const laneSession = new Map();
  for (const record of records) {
    if (record.controller) laneController.set(record.lane, record.controller);
    if (['http', 'bridge', 'events'].includes(record.channel)) {
      const session = sessionOf(record.params) ?? sessionOf(record.line) ?? (record.kind === 'request' ? sessionInPath(record.path) ?? sessionOf(safeJson(record.body)) : null)
        ?? (record.kind === 'event' ? sessionOf(record.data) : null);
      if (session && !laneSession.has(record.lane) && record.channel !== 'events') laneSession.set(record.lane, session);
      if (record.channel === 'events' && record.kind === 'event') record.session = session;
    }
  }
  // An HTTP request and its answer are one exchange (rule R then counts repeated polls once); bodies that are JSON are compared as JSON.
  // A controller command (a stdin line with a protocol id) and its reply are one exchange too.
  const exchanges = [];
  const open = new Map();
  const commands = new Map();
  for (const record of records) {
    if (record.channel === 'stdio' && record.kind === 'in' && typeof record.line?.id === 'string' && record.line.action !== undefined) {
      const { action } = record.line;
      const exchange = { ...record, kind: 'command', action: typeof action === 'string' ? action : typeof action?.type === 'string' ? action.type : typeof action, session: sessionOf(record.line), command: record.line };
      delete exchange.line;
      commands.set(`${record.lane}\u0000${record.line.id}`, exchange);
      exchanges.push(exchange);
      continue;
    }
    if (record.channel === 'stdio' && record.kind === 'out' && typeof record.line?.id === 'string' && commands.has(`${record.lane}\u0000${record.line.id}`)) {
      const exchange = commands.get(`${record.lane}\u0000${record.line.id}`);
      commands.delete(`${record.lane}\u0000${record.line.id}`);
      exchange.w = record.w; exchange.t = record.t;
      exchange.reply = record.line;
      continue;
    }
    if (record.channel !== 'http') { exchanges.push(record); continue; }
    const body = safeJson(record.body);
    const part = { ...record, ...(body !== null && record.body !== '' ? { body } : {}) };
    // Header order is not part of the contract: headers are compared sorted by name.
    if (record.kind === 'request') { const exchange = { ...part, kind: 'exchange', request: { method: part.method, path: part.path, headers: sortedHeaders(part.headers), body: part.body } }; for (const key of ['method', 'path', 'headers', 'body']) delete exchange[key]; open.set(record.lane, exchange); exchanges.push(exchange); continue; }
    const exchange = open.get(record.lane);
    if (!exchange) { exchanges.push(part); continue; }
    open.delete(record.lane);
    exchange.w = record.w; exchange.t = record.t;
    // The answer's length is the body's, which is compared: it is not compared again.
    if (Array.isArray(part.headers)) part.headers = sortedHeaders(part.headers.filter(([name]) => name !== 'content-length'));
    if (record.kind === 'error') exchange.error = record.error; else exchange.response = { status: part.status, headers: part.headers, body: part.body };
  }
  const streams = new Map();
  for (const record of exchanges) {
    const shaped = { ...payloadOf(record) };
    // Rule F: a file contract is compared by presence; its bytes hold times, pids and paths, so its size and digest are not.
    if (record.kind === 'file') shaped.files = Object.fromEntries(Object.entries(record.files ?? {}).map(([name, state]) => [name, state.absent ? `absent (${state.absent})` : 'present']));
    if (record.channel !== 'events' && record.kind !== 'command') shaped.session = laneSession.get(record.lane) ?? null;
    if (['http', 'bridge'].includes(record.channel)) delete shaped.lane;
    if (record.channel === 'events' && record.kind === 'event') delete shaped.lane;
    shaped.controller = laneController.get(record.lane) ?? record.controller;
    const raw = windows ? windowTimes(shaped, { from, to: record.w, span: record.t }) : shaped;
    const value = canonical.value(raw);
    const stream = streamOf(value);
    if (!streams.has(stream)) streams.set(stream, []);
    const list = streams.get(stream);
    const text = JSON.stringify(value);
    const last = list.at(-1);
    if (last && last.canonical === text) { last.repeats += 1; continue; }
    // Rule R, polls: consecutive reads of one request (an HTTP GET, an SQL read with the same parameters) are one poll, compared by its last answer.
    const request = readRequestOf(value);
    if (last && request !== null && last.request === request) { last.canonical = text; last.value = value; if (keepRaw) last.raw = raw; last.repeats += 1; last.polled = true; continue; }
    list.push({ seq: record.seq, kind: record.kind, canonical: text, value, request, ...(keepRaw ? { raw } : {}), repeats: 1 });
  }
  return streams;
}
/** The request a read entry made (canonical JSON), or null when the entry is not a read. */
const readRequestOf = (value) => {
  if (value.kind === 'exchange' && value.request?.method === 'GET') return JSON.stringify([value.request.path, value.request.body]);
  if (value.kind === 'sql' && ['all', 'get', 'iterate'].includes(value.method)) return JSON.stringify([value.sql, value.params]);
  return null;
};
const sortedHeaders = (headers) => (Array.isArray(headers) ? [...headers].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)) : headers);
const safeJson = (text) => { if (text && typeof text === 'object') return Object.hasOwn(text, 'json') ? text.json : null; try { return JSON.parse(text); } catch { return null; } };

// ------------------------------------------------------------------ rule P: pairing by site
/** The declared class of a value at a key (as declaredValues), as [class, value], or null. */
function declaredOf(key, value) {
  if (typeof value === 'number') return Number.isInteger(value) && value > 0 && PID_KEY.test(key) ? ['pid', String(value)] : null;
  if (typeof value !== 'string') return null;
  if (value.length >= 16 && TOKEN_KEY.test(key)) return ['token', value.replace(/^Bearer\s+/i, '')];
  if (/^[0-9a-f-]{16,64}$/i.test(value) && INSTANCE_KEY.test(key)) return ['instance', value];
  if (/^[0-9a-f]{64}$/.test(value) && DIGEST_KEY.test(key)) return ['digest', value];
  if (/^[a-z]+(?:-[a-z]+)+$/.test(value) && SLUG_KEY.test(key)) return ['slug', value];
  if (/^[0-9a-f]{16,32}$/.test(value) && TRACE_KEY.test(key)) return ['trace', value];
  return null;
}
/** The class matches in a text, left to right; a match inside an earlier, longer one (a hex run inside an identifier) is dropped. */
export function matchesOf(text) {
  const all = CLASSES.flatMap(({ name, pattern }) => [...text.matchAll(pattern)].map((match) => ({ at: match.index, kind: kindOfMatch(name, match[0]), value: match[0] })))
    .sort((x, y) => x.at - y.at || y.value.length - x.value.length);
  const kept = [];
  for (const match of all) if (!kept.length || match.at >= kept.at(-1).at + kept.at(-1).value.length) kept.push(match);
  return kept;
}
const STREAM_RANK = (stream) => { const at = ['stdio', 'writer', 'files', 'helpers', 'events', 'bridge', 'http', 'sql'].indexOf(stream.slice(0, stream.indexOf(' ') === -1 ? stream.length : stream.indexOf(' '))); return at === -1 ? 8 : at; };

/**
 * Rule P, by site: two recordings' identifiers are paired where they stand at the same place of the same
 * record of the same stream (streams and records aligned by a first canonical pass, numbered as
 * identifiersOf does), visiting streams channel by channel (stdio first: a controller's own lines are
 * sequential) and records in order; the first site that pairs an identifier decides. Returns the two
 * numbering orders (paired identifiers first, in the order they were paired, then the rest as numbered
 * before), and the sites that contradict an earlier pair.
 */
export function pairBySite(streamsA, streamsB, initialA, initialB) {
  const forward = new Map();
  const backward = new Map();
  const pairs = new Map();
  const contradictions = [];
  const pair = (kind, va, vb, where) => {
    const known = forward.get(`${kind}\u0000${va}`);
    const knownBack = backward.get(`${kind}\u0000${vb}`);
    if (known === undefined && knownBack === undefined) {
      forward.set(`${kind}\u0000${va}`, vb);
      backward.set(`${kind}\u0000${vb}`, va);
      if (!pairs.has(kind)) pairs.set(kind, []);
      pairs.get(kind).push([va, vb]);
      return;
    }
    if (known !== vb || knownBack !== va) { if (contradictions.length < 200) contradictions.push({ kind, where, reference: va, candidate: vb, pairedWith: known ?? knownBack }); }
  };
  const walk = (x, y, key, where) => {
    const declaredX = declaredOf(key, x);
    const declaredY = declaredOf(key, y);
    if (declaredX && declaredY && declaredX[0] === declaredY[0]) { pair(declaredX[0], declaredX[1], declaredY[1], where); return; }
    if (typeof x === 'string' && typeof y === 'string') {
      if (x === y && !/[0-9]/.test(x)) return;
      const mx = matchesOf(x);
      const my = matchesOf(y);
      if (mx.length && mx.length === my.length && mx.every((match, at) => match.kind === my[at].kind)) mx.forEach((match, at) => pair(match.kind, match.value, my[at].value, where));
      return;
    }
    if (Array.isArray(x) && Array.isArray(y)) {
      if (x.length === 2 && y.length === 2 && typeof x[0] === 'string' && x[0] === y[0] && TOKEN_KEY.test(x[0]) && typeof x[1] === 'string' && typeof y[1] === 'string') { pair('token', x[1].replace(/^Bearer\s+/i, ''), y[1].replace(/^Bearer\s+/i, ''), where); return; }
      // Lists of different lengths are different states (a read that ran at another moment): nothing is paired inside them.
      if (x.length === y.length) for (let at = 0; at < x.length; at += 1) walk(x[at], y[at], key, where);
      return;
    }
    if (x && y && typeof x === 'object' && typeof y === 'object') for (const name of Object.keys(x)) if (Object.hasOwn(y, name)) walk(x[name], y[name], name, where);
  };
  const streams = [...streamsA.keys()].filter((stream) => streamsB.has(stream)).map((stream, at) => ({ stream, at })).sort((x, y) => STREAM_RANK(x.stream) - STREAM_RANK(y.stream) || x.at - y.at);
  for (const { stream } of streams) {
    const listA = streamsA.get(stream);
    const listB = streamsB.get(stream);
    for (let at = 0; at < Math.min(listA.length, listB.length); at += 1) walk(listA[at].raw, listB[at].raw, '', `${stream} #${at}`);
  }
  const orderA = new Map();
  const orderB = new Map();
  for (const kind of new Set([...initialA.keys(), ...initialB.keys(), ...pairs.keys()])) {
    const paired = pairs.get(kind) ?? [];
    const pairedA = new Set(paired.map(([va]) => va));
    const pairedB = new Set(paired.map(([, vb]) => vb));
    const listA = [...paired.map(([va]) => va), ...(initialA.get(kind) ?? []).filter((value) => !pairedA.has(value))];
    const listB = [...paired.map(([, vb]) => vb), ...(initialB.get(kind) ?? []).filter((value) => !pairedB.has(value))];
    if (listA.length) orderA.set(kind, listA);
    if (listB.length) orderB.set(kind, listB);
  }
  return { orderA, orderB, contradictions };
}

// ------------------------------------------------------------------ the comparison
const PAIRING_ROUNDS = 3;
const scriptOf = (process) => path.basename(String(process.records.find((record) => record.kind === 'tap')?.argv?.[0] ?? '(no header)'));
const checkOfStream = (stream) => (stream.startsWith('sql ') ? 'sql-statements' : 'value');
const CLASS_TOKEN = /⟨(uuid|id [a-z_]+|tmp|port|token|pid|instance|digest|hex|suffix|slug|trace) (\d+)⟩/g;

/** Integrity of one process's recording: problems that make it unjudgeable, and differences the tap itself shows. */
export function integrityOf(process, label) {
  const differences = [];
  const header = process.records.find((record) => record.kind === 'tap');
  const end = process.records.find((record) => record.kind === 'end');
  if (!header) differences.push({ process: label, check: 'tap-integrity', where: 'header', reference: 'a tap line', candidate: 'none' });
  const armed = new Set(header?.armed ?? []);
  for (const channel of CHANNELS) if (!armed.has(channel)) differences.push({ process: label, check: 'channel-armed', where: channel, reference: 'armed', candidate: 'not armed' });
  if (process.unreadable?.length) differences.push({ process: label, check: 'tap-integrity', where: 'lines', reference: 'every line JSON', candidate: `${process.unreadable.length} unreadable` });
  if (!end) differences.push({ process: label, check: 'tap-integrity', where: 'end', reference: 'an end line', candidate: 'none (the process did not exit normally)' });
  else {
    const held = Object.fromEntries(CHANNELS.map((channel) => [channel, 0]));
    for (const record of process.records) if (record.channel && Object.hasOwn(held, record.channel)) held[record.channel] += 1;
    for (const channel of CHANNELS) if ((end.counts?.[channel] ?? 0) !== held[channel]) differences.push({ process: label, check: 'tap-integrity', where: `count ${channel}`, reference: end.counts?.[channel] ?? 0, candidate: held[channel] });
  }
  return differences;
}

/**
 * Compares two recordings (readRecording). Returns `{ compared, differences, problems, pairs, repeats }`;
 * each difference `{ process, stream, index, check, where, reference, candidate }`.
 * `pairing` overrides how identifiers are paired (the planted-bug self-test plants a stale pairing through it).
 */
export function compareRecordings(reference, other, { pairing = (order) => order } = {}) {
  const differences = [];
  const problems = [];
  let compared = 0;
  const repeats = [];
  const count = Math.max(reference.processes.length, other.processes.length);
  for (let index = 0; index < count; index += 1) {
    let a = reference.processes[index];
    let b = other.processes[index];
    const label = `${index + 1}:${a ? scriptOf(a) : scriptOf(b)}`;
    if (!a || !b) { differences.push({ process: label, check: 'processes', where: 'process', reference: a ? scriptOf(a) : 'absent', candidate: b ? scriptOf(b) : 'absent' }); continue; }
    if (scriptOf(a) !== scriptOf(b)) { differences.push({ process: label, check: 'processes', where: 'script', reference: scriptOf(a), candidate: scriptOf(b) }); continue; }
    differences.push(...integrityOf(a, `${label} (reference)`), ...integrityOf(b, `${label} (other)`));
    a = expandProcess(a);
    b = expandProcess(b);
    // Streams are aligned by the pairing, and the pairing by the aligned streams: three rounds, from the numbering by first appearance.
    let site = { orderA: identifiersOf(a.records), orderB: identifiersOf(b.records), contradictions: [] };
    for (let round = 0; round < PAIRING_ROUNDS; round += 1) {
      site = pairBySite(streamsOf(a, { canonical: createCanonicaliser(site.orderA), keepRaw: true }), streamsOf(b, { canonical: createCanonicaliser(site.orderB), keepRaw: true }), site.orderA, site.orderB);
    }
    for (const contradiction of site.contradictions) differences.push({ process: label, check: / GET /.test(contradiction.where) && contradiction.where.startsWith('http ') ? 'read-moment' : 'identifier-pairing', where: `${contradiction.kind} at ${contradiction.where}`, reference: contradiction.reference, candidate: `${contradiction.candidate} (paired before with ${contradiction.pairedWith})` });
    const orderA = pairing(site.orderA, 'reference');
    const orderB = pairing(site.orderB, 'other');
    const streamsA = streamsOf(a, { canonical: createCanonicaliser(orderA) });
    const streamsB = streamsOf(b, { canonical: createCanonicaliser(orderB) });
    // A class with more identifiers on one side: explained when its extra identifiers appear only in HTTP GET reads (read-moment).
    const onlyInReads = (streams, kind, from) => {
      for (const [stream, list] of streams) {
        if (/ GET /.test(stream) && stream.startsWith('http ')) continue;
        for (const entry of list) for (const match of entry.canonical.matchAll(CLASS_TOKEN)) if (`${match[1]}` === kind && Number(match[2]) > from) return false;
      }
      return true;
    };
    for (const kind of new Set([...orderA.keys(), ...orderB.keys()])) {
      const countA = orderA.get(kind)?.length ?? 0;
      const countB = orderB.get(kind)?.length ?? 0;
      if (countA === countB) continue;
      const fewer = Math.min(countA, countB);
      const explained = onlyInReads(countA > countB ? streamsA : streamsB, kind, fewer);
      differences.push({ process: label, check: explained ? 'read-moment' : 'identifier-pairing', where: `class ${kind}`, reference: `${countA} distinct`, candidate: `${countB} distinct` });
    }
    for (const stream of new Set([...streamsA.keys(), ...streamsB.keys()])) {
      const listA = streamsA.get(stream) ?? [];
      const listB = streamsB.get(stream) ?? [];
      if (!streamsA.has(stream) || !streamsB.has(stream)) {
        differences.push({ process: label, stream, check: stream.startsWith('sql ') ? 'sql-statements' : / GET /.test(stream) && stream.startsWith('http ') ? 'read-moment' : 'streams', where: 'stream', reference: streamsA.has(stream) ? `${listA.length} records` : 'absent', candidate: streamsB.has(stream) ? `${listB.length} records` : 'absent' });
        continue;
      }
      for (const entry of listA) if (entry.repeats > 1) repeats.push({ process: label, stream, seq: entry.seq, kind: entry.kind, repeats: entry.repeats });
      if (listA.length !== listB.length) differences.push({ process: label, stream, check: stream.startsWith('sql ') ? 'sql-statements' : / GET /.test(stream) && stream.startsWith('http ') ? 'read-moment' : 'stream-length', where: 'records', reference: listA.length, candidate: listB.length });
      const length = Math.min(listA.length, listB.length);
      for (let at = 0; at < length; at += 1) {
        compared += 1;
        if (listA[at].canonical === listB[at].canonical) continue;
        const found = deepDifference(listA[at].value, listB[at].value);
        const moved = listB.findIndex((entry, position) => position !== at && entry.canonical === listA[at].canonical);
        const tokensA = [...String(found?.reference ?? '').matchAll(CLASS_TOKEN)].map((match) => match[0]);
        const tokensB = [...String(found?.candidate ?? '').matchAll(CLASS_TOKEN)].map((match) => match[0]);
        const check = listA[at].request !== null && stream.startsWith('http ') ? 'read-moment' : moved !== -1 ? 'stream-order' : tokensA.length && tokensB.length && tokensA.join() !== tokensB.join() ? 'identifier-pairing' : checkOfStream(stream);
        differences.push({ process: label, stream, index: at, check, where: found?.where ?? '$', reference: found?.reference ?? listA[at].canonical.slice(0, 160), candidate: found?.candidate ?? listB[at].canonical.slice(0, 160),
          ...(moved !== -1 ? { movedTo: moved } : {}), kind: listA[at].kind });
        if (differences.length > 2000) { problems.push('more than 2000 differences: comparison stopped'); return { compared, differences, problems, repeats }; }
      }
    }
  }
  return { compared, differences, problems, repeats };
}

/** Explained differences (named, counted and printed, not failed): the `read-moment` check. */
export const EXPLAINED_CHECKS = Object.freeze(['read-moment']);
export const isExplained = (difference) => EXPLAINED_CHECKS.includes(difference.check);
export const differenceLine = (difference) => `${difference.process}${difference.stream ? ` ${difference.stream}` : ''}${difference.index !== undefined ? ` #${difference.index}` : ''} [${difference.check}] ${difference.where}: reference ${typeof difference.reference === 'string' ? difference.reference : JSON.stringify(difference.reference)}, other ${typeof difference.candidate === 'string' ? difference.candidate : JSON.stringify(difference.candidate)}`;
