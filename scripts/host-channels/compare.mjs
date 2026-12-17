// The host-channel comparer (X5-0, H1): two recordings of the same target
// (tap.mjs), compared exactly after three rules, as the dual-run and backend
// comparers do (docs/TESTING.md, "Host-channel recordings"):
//   P  identifiers paired by position: within each pair of tapped processes, the
//      k-th distinct identifier of a class in one recording (in record order) is
//      paired with the k-th of the same class in the other; both are written as
//      `⟨class k⟩`. Classes: UUIDs, OpenCode identifiers (`ses_…`), temporary
//      folder names (`…-XXXXXX`), loopback ports, values at token keys (the HTTP
//      and bridge tokens, a bearer), values at pid keys, and hexadecimal values
//      at instance keys. A pair the records contradict is a difference of the
//      `identifier-pairing` check.
//   W  times by window: a number at a time key that is a plausible epoch time is
//      written `⟨time⟩` when it lies between the process's first record and the
//      record that carries it, and kept otherwise; a duration (`durationMs`, a
//      `…Ms` key) is written `⟨duration⟩` when it is no longer than the process
//      has run. An ISO time string is treated like an epoch time.
//   R  repeated reads: consecutive records of one stream whose canonical form is
//      equal are counted once, with their number kept apart (`repeats`): how often
//      a poll ran depends on time, not on the contract.
// Records are compared per stream, in order: the stdio stream of each
// controller, each writer process, the HTTP requests and the bridge calls of a
// controller per session (a record names its session by a `sessionID`), each
// event stream per session, and the SQL statements per database. Everything
// else must be equal. The checks, each named in the differences it reports:
export const CHECKS = Object.freeze({
  processes: 'the same tapped processes, in start order, each by its script',
  'channel-armed': 'every channel armed in every process (a process whose tap did not arm a channel records nothing on it)',
  'tap-integrity': 'each process\'s end line counts exactly the records its file holds, per channel',
  streams: 'the same streams on each side (a stream only one side has is named)',
  'stream-length': 'each stream has the same number of records (after rule R)',
  'stream-order': 'each stream\'s records in the same order (a record found elsewhere in its stream is named as moved)',
  'identifier-pairing': 'identifiers paired by position agree at every site',
  'sql-statements': 'the same SQL statements, with the same parameters and rows, per database, in order',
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
  { name: 'uuid', pattern: /\b[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\b/g },
  { name: 'id', pattern: /\b[a-z]{2,8}_[0-9A-Za-z]{20,40}\b/g },
  { name: 'tmp', pattern: /(?<=\/)[A-Za-z][\w.]*(?:-[\w.]+)*-[A-Za-z0-9]{6}(?=\/|"|\\|$)/g },
  { name: 'port', pattern: /(?<=(?:127\.0\.0\.1|localhost|\[::1\]):)\d{2,5}\b/g },
]);
const TOKEN_KEY = /^(?:httpToken|token|bearer|accessToken|refreshToken|authorization|nonce)$/i;
const PID_KEY = /^(?:pid|childPid|ownerPid|parentPid|processPid|leaderPid)$/;
const INSTANCE_KEY = /^(?:instanceID|nativeInstanceID|controllerInstanceID|runID|callID|attemptID|leaseID|ownerID|intentID|grantID|epochID|token)$/;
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
      else declaredValues(item, out, name);
    }
  }
  return out;
}
const payloadOf = (record) => { const { seq: _seq, t: _t, w: _w, ...rest } = record; return rest; };

/** The identifiers of one process, each class in order of first appearance: Map<class, string[]>. */
export function identifiersOf(records) {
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
    for (const { name, pattern } of CLASSES) for (const match of text.matchAll(pattern)) add(name, match[0]);
  }
  return order;
}

/** Writes each identifier as `⟨class k⟩` (longest first, whole tokens only). */
export function createCanonicaliser(order) {
  const table = [];
  const numbers = new Map();
  for (const [kind, values] of order) values.forEach((value, index) => {
    const name = `⟨${kind} ${index + 1}⟩`;
    // Pids and ports are also numbers; a pid is replaced only as a number (at any key), never inside text.
    if (/^\d+$/.test(value) && Number(value) >= 100) numbers.set(Number(value), name);
    if (kind !== 'pid') table.push([value, name]);
  });
  table.sort(([a], [b]) => b.length - a.length);
  const byValue = new Map(table);
  const anyToken = table.length ? new RegExp(table.map(([value]) => value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('|'), 'g') : null;
  const TOKEN_CHAR = /[A-Za-z0-9_]/;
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
const TIME_KEY = /^(?:time|at|created|updated|completed|started|ended|start|end|timestamp|expires|expiresAt|deadline|since|until|now|w|lastUsed|refreshedAt|mtime|mtimeMs|ctime|ctimeMs|birthtime|birthtimeMs|atime|atimeMs)$|(?:At|Time)$/;
const DURATION_KEY = /(?:Ms|Millis|Duration)$|^(?:duration|elapsed|elapsedMs|durationMs|latency|ttft)$/;
const EPOCH_LOW = 1_500_000_000_000;
const EPOCH_HIGH = 4_000_000_000_000;
const ISO = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z$/;
export function windowTimes(input, { from, to, span }, key = '') {
  if (typeof input === 'number' && Number.isFinite(input)) {
    if (TIME_KEY.test(key) && input >= EPOCH_LOW && input <= EPOCH_HIGH) return input >= from - 1000 && input <= to + 1000 ? '⟨time⟩' : input;
    if (DURATION_KEY.test(key) && input >= 0) return input <= span + 1000 ? '⟨duration⟩' : input;
    return input;
  }
  if (typeof input === 'string' && ISO.test(input)) { const at = Date.parse(input); return at >= from - 1000 && at <= to + 1000 ? '⟨time⟩' : input; }
  if (Array.isArray(input)) return input.map((item) => windowTimes(item, { from, to, span }, key));
  if (input && typeof input === 'object') return Object.fromEntries(Object.entries(input).map(([name, item]) => [name, windowTimes(item, { from, to, span }, name)]));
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
const sessionInPath = (target) => /\/session\/([^/?]+)/.exec(String(target ?? ''))?.[1] ?? null;

/** The stream a canonical record belongs to (see the header); `controllerOf` maps HTTP, event and bridge lanes to their controller. */
export function streamOf(record) {
  switch (record.channel) {
    case 'stdio': return `stdio ${record.lane}`;
    case 'writer':
      if (record.kind === 'sql') return `sql ${record.db}`;
      if (record.kind === 'file') return `files ${record.bundle} ${record.phase}`;
      if (record.kind === 'helper') return 'helpers';
      return `writer ${record.lane}`;
    case 'http': return `http ${record.controller} ${record.session ?? '-'}`;
    case 'events': return `events ${record.controller} ${record.session ?? '-'}`;
    case 'bridge': return `bridge ${record.controller} ${record.session ?? '-'}`;
    default: return `other ${record.kind}`;
  }
}

/**
 * One process's records in canonical form, grouped into streams: Map<stream, entries>,
 * each entry `{ seq, kind, canonical (the JSON text), value, repeats }`.
 */
export function streamsOf(process, { canonical, windows = true } = {}) {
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
  const exchanges = [];
  const open = new Map();
  for (const record of records) {
    if (record.channel !== 'http') { exchanges.push(record); continue; }
    const body = safeJson(record.body);
    const part = { ...record, ...(body !== null && record.body !== '' ? { body } : {}) };
    if (record.kind === 'request') { const exchange = { ...part, kind: 'exchange', request: { method: part.method, path: part.path, headers: part.headers, body: part.body } }; for (const key of ['method', 'path', 'headers', 'body']) delete exchange[key]; open.set(record.lane, exchange); exchanges.push(exchange); continue; }
    const exchange = open.get(record.lane);
    if (!exchange) { exchanges.push(part); continue; }
    open.delete(record.lane);
    exchange.w = record.w; exchange.t = record.t;
    if (record.kind === 'error') exchange.error = record.error; else exchange.response = { status: part.status, headers: part.headers, body: part.body };
  }
  const streams = new Map();
  for (const record of exchanges) {
    const shaped = { ...payloadOf(record) };
    if (record.channel !== 'events') shaped.session = laneSession.get(record.lane) ?? null;
    if (['http', 'bridge'].includes(record.channel)) delete shaped.lane;
    if (record.channel === 'events' && record.kind === 'event') delete shaped.lane;
    shaped.controller = laneController.get(record.lane) ?? record.controller;
    const value = canonical.value(windows ? windowTimes(shaped, { from, to: record.w, span: record.t }) : shaped);
    const stream = streamOf(value);
    if (!streams.has(stream)) streams.set(stream, []);
    const list = streams.get(stream);
    const text = JSON.stringify(value);
    const last = list.at(-1);
    if (last && last.canonical === text) { last.repeats += 1; continue; }
    list.push({ seq: record.seq, kind: record.kind, canonical: text, value, repeats: 1 });
  }
  return streams;
}
const safeJson = (text) => { try { return JSON.parse(text); } catch { return null; } };

// ------------------------------------------------------------------ the comparison
const scriptOf = (process) => path.basename(String(process.records.find((record) => record.kind === 'tap')?.argv?.[0] ?? '(no header)'));
const checkOfStream = (stream) => (stream.startsWith('sql ') ? 'sql-statements' : 'value');
const CLASS_TOKEN = /⟨(uuid|id|tmp|port|token|pid|instance) (\d+)⟩/g;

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
export function compareRecordings(reference, other, { pairing = identifiersOf } = {}) {
  const differences = [];
  const problems = [];
  let compared = 0;
  const repeats = [];
  const count = Math.max(reference.processes.length, other.processes.length);
  for (let index = 0; index < count; index += 1) {
    const a = reference.processes[index];
    const b = other.processes[index];
    const label = `${index + 1}:${a ? scriptOf(a) : scriptOf(b)}`;
    if (!a || !b) { differences.push({ process: label, check: 'processes', where: 'process', reference: a ? scriptOf(a) : 'absent', candidate: b ? scriptOf(b) : 'absent' }); continue; }
    if (scriptOf(a) !== scriptOf(b)) { differences.push({ process: label, check: 'processes', where: 'script', reference: scriptOf(a), candidate: scriptOf(b) }); continue; }
    differences.push(...integrityOf(a, `${label} (reference)`), ...integrityOf(b, `${label} (other)`));
    const orderA = pairing(a.records, 'reference');
    const orderB = pairing(b.records, 'other');
    for (const [kind, values] of orderA) if ((orderB.get(kind)?.length ?? 0) !== values.length) differences.push({ process: label, check: 'identifier-pairing', where: `class ${kind}`, reference: `${values.length} distinct`, candidate: `${orderB.get(kind)?.length ?? 0} distinct` });
    for (const [kind, values] of orderB) if (!orderA.has(kind)) differences.push({ process: label, check: 'identifier-pairing', where: `class ${kind}`, reference: '0 distinct', candidate: `${values.length} distinct` });
    const streamsA = streamsOf(a, { canonical: createCanonicaliser(orderA) });
    const streamsB = streamsOf(b, { canonical: createCanonicaliser(orderB) });
    for (const stream of new Set([...streamsA.keys(), ...streamsB.keys()])) {
      const listA = streamsA.get(stream) ?? [];
      const listB = streamsB.get(stream) ?? [];
      if (!streamsA.has(stream) || !streamsB.has(stream)) {
        differences.push({ process: label, stream, check: 'streams', where: 'stream', reference: streamsA.has(stream) ? `${listA.length} records` : 'absent', candidate: streamsB.has(stream) ? `${listB.length} records` : 'absent' });
        continue;
      }
      for (const entry of listA) if (entry.repeats > 1) repeats.push({ process: label, stream, seq: entry.seq, kind: entry.kind, repeats: entry.repeats });
      if (listA.length !== listB.length) differences.push({ process: label, stream, check: stream.startsWith('sql ') ? 'sql-statements' : 'stream-length', where: 'records', reference: listA.length, candidate: listB.length });
      const length = Math.min(listA.length, listB.length);
      for (let at = 0; at < length; at += 1) {
        compared += 1;
        if (listA[at].canonical === listB[at].canonical) continue;
        const found = deepDifference(listA[at].value, listB[at].value);
        const moved = listB.findIndex((entry, position) => position !== at && entry.canonical === listA[at].canonical);
        const tokensA = [...String(found?.reference ?? '').matchAll(CLASS_TOKEN)].map((match) => match[0]);
        const tokensB = [...String(found?.candidate ?? '').matchAll(CLASS_TOKEN)].map((match) => match[0]);
        const check = moved !== -1 ? 'stream-order' : tokensA.length && tokensB.length && tokensA.join() !== tokensB.join() ? 'identifier-pairing' : checkOfStream(stream);
        differences.push({ process: label, stream, index: at, check, where: found?.where ?? '$', reference: found?.reference ?? listA[at].canonical.slice(0, 160), candidate: found?.candidate ?? listB[at].canonical.slice(0, 160),
          ...(moved !== -1 ? { movedTo: moved } : {}), kind: listA[at].kind });
        if (differences.length > 2000) { problems.push('more than 2000 differences: comparison stopped'); return { compared, differences, problems, repeats }; }
      }
    }
  }
  return { compared, differences, problems, repeats };
}

export const differenceLine = (difference) => `${difference.process}${difference.stream ? ` ${difference.stream}` : ''}${difference.index !== undefined ? ` #${difference.index}` : ''} [${difference.check}] ${difference.where}: reference ${typeof difference.reference === 'string' ? difference.reference : JSON.stringify(difference.reference)}, other ${typeof difference.candidate === 'string' ? difference.candidate : JSON.stringify(difference.candidate)}`;
