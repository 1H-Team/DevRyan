// Scripted stubs (BH10): a harness stub that answers what a scenario says, request by request,
// instead of the plain stubs' 204 (observe.mjs). A group that opts in (its scenario has a
// `scripted(values)` script) gets one scripted stub per name the script names; every arm of the
// scenario gets its own server with the same script, so both arms are answered identically.
//
// A script: `{ <stub name>: [entry, ...] }`, each entry
//   { step: <step id>, method, path, query: [[name, value], ...] | null, times: n (default 1),
//     phase: <plain id> | undefined, reason (with a phase),
//     answer: { status, headers: [[name, value], ...], body: <Buffer | string | JSON value | function> } }
// A query value that is a function (BH16) is called with the arm's roots and matches what it returns: a request that
// names a path of the arm (a directory under its HOME); what each arm asked is still compared (rule S maps the roots).
// A body that is a function (BH15) is called with the arm's roots ({ home, dataRoot }) and answers what it returns:
// an answer that names a path of the arm (a workspace under its HOME), which rule S maps back on everything the arm
// says. Only the answer differs by arm; what each arm asked is compared as for any other entry.
// A request is answered by the first entry of the current step (the driver says which step runs)
// with the same method, path and query (query pairs as a multiset; `null` is no query at all) that
// has uses left. A request no entry matches is answered 599 with a harness text and recorded
// `unscripted`: the driver turns it into the problem `stub-unscripted`, never a silent answer. An
// entry left with uses at the end of its step is the problem `stub-unused`.
//
// Every request is recorded in arrival order: the stub, the step, the entry that answered it, the
// method, path, query, headers and body bytes. Requests an arm makes concurrently (Promise.all)
// arrive in an order the scheduler chooses; the script says so with a `phase` and a reason. The
// comparer's order (rule `scripted`, compare.mjs): arrival order, except that each maximal run of
// requests whose entries share one phase is ordered by entry, then by the use within the entry
// (canonicalOrder). Nothing else is reordered, nothing is dropped.
//
// The stub answers with `Connection: close`, so no pooled socket outlives the exchange (the JS
// candidate's quiescence counts sockets).
import http from 'node:http';

const PLAIN_ID = /^[a-z0-9][a-z0-9._-]*$/;
const TOKEN = /^[!#$%&'*+.^_`|~0-9A-Za-z-]+$/;
export const UNSCRIPTED_STATUS = 599;
/** Request headers that are the HTTP client's transport, not the caller's: never compared. */
export const SCRIPTED_TRANSPORT_HEADERS = Object.freeze(new Set(['host', 'connection', 'keep-alive', 'content-length', 'transfer-encoding', 'user-agent', 'accept-encoding', 'accept-language', 'sec-fetch-mode']));
/** Step kinds a scripted scenario may not use: their requests cannot be told apart per member, or run again. */
export const SCRIPTED_REFUSED_KINDS = Object.freeze(['concurrent', 'staged', 'kill-after']);
/**
 * BH16: a staged step whose schedule is sequential sends each member whole only after the member before it was read to
 * its end, so at most one member is in flight: its stub requests arrive member by member, nothing runs again, and a
 * scripted scenario may use it (the PWA manifest's cache, hit the moment the read that filled it was answered).
 */
export function sequentialSchedule(entry) {
  if (entry?.kind !== 'staged' || !Array.isArray(entry.schedule)) return false;
  let inFlight = null;
  const done = new Set();
  for (const [verb, member, part] of entry.schedule) {
    if (verb === 'send') {
      if (part !== 'all' || done.has(member) || (inFlight !== null && inFlight !== member)) return false;
      inFlight = member;
    } else if (verb === 'await') {
      if (member !== inFlight) return false;
      done.add(member);
      inFlight = null;
    } else return false;
  }
  return inFlight === null && (entry.members ?? []).every((member) => done.has(member.member));
}
const refused = (entry) => SCRIPTED_REFUSED_KINDS.includes(entry.kind) && !sequentialSchedule(entry);
/** Whether a step is one that can make the group call out: an exchange the group answers, or a sequential staged step. */
const callsOut = (entry) => (entry.kind === 'exchange' && !entry.request.edge) || sequentialSchedule(entry);

/** The bytes an entry answers. */
export const answerBytes = (body) => (Buffer.isBuffer(body) ? body : typeof body === 'string' ? Buffer.from(body, 'utf8') : body === undefined ? Buffer.alloc(0) : Buffer.from(JSON.stringify(body), 'utf8'));
const sortedPairs = (pairs) => [...pairs].map(([name, value]) => [String(name), String(value)]).sort(([a, x], [b, y]) => (a < b ? -1 : a > b ? 1 : x < y ? -1 : x > y ? 1 : 0));
/** A request URL's query as pairs (null when it has no `?` at all). */
export const queryOf = (url) => { const at = url.indexOf('?'); return at < 0 ? null : [...new URLSearchParams(url.slice(at + 1))]; };
/** A script entry's query for one arm: each value that is a function of the arm's roots called with them (BH16). */
export const queryFor = (query, roots = {}) => (query === null ? null : query.map(([name, value]) => [name, typeof value === 'function' ? value(roots) : value]));
const sameQuery = (want, got) => (want === null || got === null ? want === got : JSON.stringify(sortedPairs(want)) === JSON.stringify(sortedPairs(got)));

/** Problems of a script against the scenario's steps (empty when it is well formed). */
export function scriptProblems(script, steps) {
  const problems = [];
  if (!script || typeof script !== 'object' || Array.isArray(script)) return ['scripted() must return { <stub name>: [entry, ...] }'];
  const byId = new Map(steps.map((entry) => [entry.id, entry]));
  for (const entry of steps) if (refused(entry)) problems.push(`step ${entry.id}: a scripted scenario cannot use a ${entry.kind} step (its stub requests cannot be told apart per member or would run again)${entry.kind === 'staged' ? '; a staged step is allowed when its schedule is sequential (each member sent whole after the one before it was awaited)' : ''}`);
  for (const [name, entries] of Object.entries(script)) {
    if (!/^[a-z0-9][a-z0-9-]*$/.test(name) || name === 'outbound') problems.push(`stub ${JSON.stringify(name)}: a scripted stub has a plain name other than outbound`);
    if (!Array.isArray(entries)) { problems.push(`stub ${name}: its script is a list`); continue; }
    entries.forEach((item, index) => {
      const where = `stub ${name} entry ${index}`;
      if (!byId.has(item?.step)) problems.push(`${where}: step ${JSON.stringify(item?.step)} names no step`);
      else if (!callsOut(byId.get(item.step))) problems.push(`${where}: step ${item.step} is not an exchange the group answers (only such a step, or a sequential staged step, can make the group call out)`);
      if (!TOKEN.test(item?.method ?? '')) problems.push(`${where}: method is not a token`);
      if (typeof item?.path !== 'string' || !item.path.startsWith('/') || /[\s?#]/.test(item.path)) problems.push(`${where}: path starts with / and holds no whitespace, ? or #`);
      if (item?.query !== null && !(Array.isArray(item?.query) && item.query.every((pair) => Array.isArray(pair) && pair.length === 2 && typeof pair[0] === 'string' && (typeof pair[1] === 'string' || typeof pair[1] === 'function')))) problems.push(`${where}: query is null or [[name, value], ...] (a value a text, or a function of the arm's roots)`);
      if (item?.times !== undefined && !(Number.isInteger(item.times) && item.times >= 1)) problems.push(`${where}: times is a positive integer`);
      if (item?.phase !== undefined && (!PLAIN_ID.test(item.phase) || typeof item.reason !== 'string' || item.reason.length < 8)) problems.push(`${where}: a phase is a plain id with a reason (why its requests may arrive in any order)`);
      const answer = item?.answer;
      if (!answer || !Number.isInteger(answer.status) || answer.status < 100 || answer.status > 598) problems.push(`${where}: answer.status is an HTTP status (599 is the harness's)`);
      if (answer && answer.headers !== undefined && !(Array.isArray(answer.headers) && answer.headers.every((pair) => Array.isArray(pair) && pair.length === 2 && TOKEN.test(pair[0]) && !/[\r\n]/.test(String(pair[1])) && !['connection', 'content-length', 'transfer-encoding'].includes(String(pair[0]).toLowerCase())))) problems.push(`${where}: answer.headers are [name, value] pairs (Connection and Content-Length are the stub's)`);
    });
  }
  return problems;
}

/**
 * One scripted stub server for one arm. `entries`: its script (validated). Returns `{ url, port,
 * setStep(id), take(), unused(stepId), close() }`: `take()` returns the requests received since the
 * last take, in arrival order.
 */
export async function startScriptedStub({ name, entries, roots = {} }) {
  const uses = entries.map(() => 0);
  const received = [];
  let taken = 0;
  let step = null;
  const server = http.createServer((req, res) => {
    const chunks = [];
    req.on('data', (chunk) => chunks.push(chunk));
    req.on('end', () => {
      const url = req.url ?? '/';
      const at = url.indexOf('?');
      const pathOnly = at < 0 ? url : url.slice(0, at);
      const query = queryOf(url);
      const index = entries.findIndex((item, i) => item.step === step && item.method === req.method && item.path === pathOnly && sameQuery(queryFor(item.query, roots), query) && uses[i] < (item.times ?? 1));
      const record = { kind: 'scripted', stub: name, step, entry: index < 0 ? null : index, use: index < 0 ? null : uses[index], phase: index < 0 ? null : entries[index].phase ?? null,
        method: req.method, path: pathOnly, query, headers: req.rawHeaders, body: Buffer.concat(chunks).toString('base64'), unscripted: index < 0 };
      received.push(record);
      if (index < 0) {
        const text = `harness: stub ${name} has no script entry for ${req.method} ${url} in step ${step ?? '(none)'}`;
        res.writeHead(UNSCRIPTED_STATUS, { 'Content-Type': 'text/plain; charset=utf-8', 'Content-Length': Buffer.byteLength(text), Connection: 'close' });
        res.end(text);
        return;
      }
      uses[index] += 1;
      const answer = entries[index].answer;
      const bytes = answerBytes(typeof answer.body === 'function' ? answer.body(roots) : answer.body);
      const headers = [...(answer.headers ?? []), ['Content-Length', String(bytes.length)], ['Connection', 'close']];
      record.status = answer.status;
      res.writeHead(answer.status, headers.flat());
      res.end(bytes);
    });
  });
  await new Promise((resolve, reject) => { server.once('error', reject); server.listen(0, '127.0.0.1', resolve); });
  const port = server.address().port;
  return {
    name, port, url: `http://127.0.0.1:${port}`,
    setStep(id) { step = id; },
    take() { const fresh = received.slice(taken); taken = received.length; return fresh; },
    /** The entries of step `id` with uses left: `[{ index, method, path, left }]`. */
    unused(id) { return entries.flatMap((item, index) => (item.step === id && uses[index] < (item.times ?? 1) ? [{ index, method: item.method, path: item.path, left: (item.times ?? 1) - uses[index] }] : [])); },
    async close() { await new Promise((resolve) => { server.closeAllConnections?.(); server.close(() => resolve()); }); },
  };
}

/**
 * Rule `scripted`'s order: arrival order, each maximal run of requests whose entries share a phase
 * ordered by (entry, use). Requests of different stubs are kept apart (each stub its own sequence).
 */
export function canonicalOrder(records) {
  const byStub = new Map();
  for (const record of records) { if (!byStub.has(record.stub)) byStub.set(record.stub, []); byStub.get(record.stub).push(record); }
  const out = [];
  for (const stub of [...byStub.keys()].sort()) {
    const list = byStub.get(stub);
    for (let index = 0; index < list.length;) {
      const phase = list[index].phase;
      let end = index + 1;
      if (phase) while (end < list.length && list[end].phase === phase) end += 1;
      const run = list.slice(index, end);
      if (phase) run.sort((a, b) => a.entry - b.entry || a.use - b.use);
      out.push(...run);
      index = end;
    }
  }
  return out;
}

/** What rule `scripted` compares of one request: its place in the script, method, path, query, the caller's headers (lower-cased, sorted), body bytes. */
export function scriptedView(record) {
  const headers = [];
  for (let index = 0; index + 1 < (record.headers ?? []).length; index += 2) {
    const name = String(record.headers[index]).toLowerCase();
    if (!SCRIPTED_TRANSPORT_HEADERS.has(name)) headers.push([name, String(record.headers[index + 1])]);
  }
  return { stub: record.stub, entry: record.entry, method: record.method, path: record.path, query: record.query === null ? null : sortedPairs(record.query), headers: sortedPairs(headers), body: record.body ?? '' };
}
