// The scenarios of the plans group (BH10): the three routes of packages/web/server/lib/plans/routes.js
// (POST and PUT /api/session/:sessionID/plan-revisions/:sourceMessageID, and GET of the same path), as
// the server registers them through the feature routes, with the identity reader composed as the server
// composes it and the OpenCode host and the native runtime scripted (plans-composition.mjs,
// scripted-stub.mjs).
//
// Every request past the session ID check reads the plan's canonical identity from OpenCode: the
// session, then at once the location, the project, the source message, the session again and its
// message page (one phase: the reader asks them together), then the privileged session and message
// page (the native plan sequence), each OpenCode request preceded by the native owner's web operation
// wrapper; the registered projects, the continuation receipts and the primary record from the native
// runtime; and, when the source is the conversation's current tail, the native settlement check. A
// read is one such block of script entries per use (identityRead); a write reads the identity before
// its lock and twice under it (once before and once after its temporary file), a GET once.
//
// Principal classes: as for the other groups. Managed principals need the Supabase-backed runtime the
// reference does not run (waived principal-unavailable); a remote request is refused by the edge.
import crypto from 'node:crypto';
import zlib from 'node:zlib';
import { PRINCIPALS, defineScenario, jsonBody, rawBody, step } from '../scenario.mjs';

const principals = Object.fromEntries(['local-admin', 'managed-admin', 'managed-developer', 'remote-unauthenticated'].map((name) => [name, PRINCIPALS[name]]));
const JSON_TYPE = [['Content-Type', 'application/json']];
const MANAGED_WAIVER = { outcome: 'inconclusive', checks: ['principal-unavailable'], reason: 'managed principals need the Supabase-backed runtime, which the reference group host does not run (design §6, pilot scope; inventory B12); for them the multi-user runtime owns the session (ownsSession, resolveOwnedSessionPlanContext)' };
const EDGE_WAIVER = { outcome: 'inconclusive', checks: ['edge-exchange'], reason: 'an edge exchange: the edge answers it before the group (design §2.1); it is compared reference against reference only, and no candidate is sent it' };

export const SESSION = 'ses_plan1';
export const SOURCE = 'msg_a1';
export const CREATED = 1_700_000_000_000;
/** The project directory the client names: absolute, never created (the reader resolves a missing directory as it is). */
export const DIRECTORY = '/devryan-harness/plans-project';
const PROJECT = 'prj_plans';
const PLAN = '# Plan\n- one\n';
const EDITED = '# Plan\n- one\n- two\n';
const versionOf = (text) => crypto.createHash('sha256').update(Buffer.from(text, 'utf8')).digest('hex');
const OK = (data) => ({ status: 200, headers: JSON_TYPE, body: { data } });
const VALUE = (value) => ({ status: 200, headers: JSON_TYPE, body: value === undefined ? {} : { value } });
const REFUSED = (status, message, fields) => ({ status, headers: JSON_TYPE, body: { error: { message, fields } } });

/** The OpenCode 2 records of a conversation: a plan-mode user turn, the assistant's plan, and (`tail`) a later user turn. */
function conversation({ tail = false } = {}) {
  const user = { id: 'msg_u1', type: 'user', text: 'Make a plan', time: { created: 1000 } };
  const assistant = { id: SOURCE, type: 'assistant', agent: 'plan', model: { providerID: 'harness', id: 'model' }, content: [{ type: 'text', text: `<!-- plan -->\n${PLAN}` }], finish: 'stop', time: { created: 1001, completed: 1002 } };
  const later = { id: 'msg_u2', type: 'user', text: 'Thanks', time: { created: 1003 } };
  const rows = [user, assistant, ...(tail ? [later] : [])];
  const session = { id: SESSION, projectID: PROJECT, location: { directory: DIRECTORY }, title: 'Plans', time: { created: CREATED, updated: CREATED + 1 }, agent: 'plan', model: { providerID: 'harness', id: 'model' } };
  return { rows, session, assistant };
}

/**
 * The script of one canonical identity read in `step` (`block` names its phase): what OpenCode and the native
 * runtime answer. `current`: the source is the tail (the settlement check runs). `fail` cuts the read short:
 * `{ at: 'session', answer }` (OpenCode's first session read), `{ at: 'web-operation', answer }` (the native
 * wrapper before it), `{ at: 'settled', answer }` (the settlement check).
 */
export function identityRead(stepId, block, { tail = false, fail = null } = {}) {
  const { rows, session, assistant } = conversation({ tail });
  const page = { data: [...rows].reverse() };
  const phase = { phase: `read-${block}`, reason: 'the reader asks the project (location and project list) and the source message (the message, its session, its page) at once' };
  const opencode = [];
  const native = [];
  const o = (method, path, query, answer, extra = {}) => opencode.push({ step: stepId, method, path, query, answer, ...extra });
  const n = (name, answer, extra = {}) => native.push({ step: stepId, method: 'POST', path: `/${name}`, query: null, answer, ...extra });
  if (fail?.at === 'web-operation') { n('withNativeWebOperation', fail.answer); return { opencode, native }; }
  n('withNativeWebOperation', VALUE());
  if (fail?.at === 'session') { o('GET', `/api/session/${SESSION}`, null, fail.answer); return { opencode, native }; }
  o('GET', `/api/session/${SESSION}`, null, OK(session));
  n('withNativeWebOperation', VALUE(), { times: 5, ...phase });
  o('GET', '/api/location', null, OK({ directory: DIRECTORY, project: { id: PROJECT, canonical: DIRECTORY } }), phase);
  o('GET', '/api/project', null, OK([{ id: PROJECT, canonical: DIRECTORY, time: { created: 1, updated: 1 }, sandboxes: [] }]), phase);
  o('GET', `/api/session/${SESSION}/message/${SOURCE}`, null, OK(assistant), phase);
  o('GET', `/api/session/${SESSION}`, null, OK(session), phase);
  o('GET', `/api/session/${SESSION}/message`, [['order', 'desc'], ['limit', '200']], { status: 200, headers: JSON_TYPE, body: page }, phase);
  n('getRegisteredProjects', VALUE([]));
  n('withNativeWebOperation', VALUE(), { times: 2 });
  o('GET', `/api/session/${SESSION}`, null, OK(session));
  o('GET', `/api/session/${SESSION}/message`, [['order', 'desc'], ['limit', '200']], { status: 200, headers: JSON_TYPE, body: page });
  n('nativeStreamContinuationReceipts', VALUE([]));
  n('readPrimaryRecord', VALUE(null));
  if (!tail) n('verifyPlanSourceSettled', fail?.at === 'settled' ? fail.answer : VALUE());
  return { opencode, native };
}
/** Several reads' scripts as one script. */
const scriptOf = (reads) => ({ opencode: reads.flatMap((read) => read.opencode), native: reads.flatMap((read) => read.native) });

const query = ({ directory = DIRECTORY, created = CREATED, slug = SESSION } = {}) => `?${new URLSearchParams({ directory, sessionCreated: String(created), sessionSlug: slug })}`;
const target = (session = SESSION, source = SOURCE) => `/api/session/${session}/plan-revisions/${source}`;
const get = (extra = {}, principal = 'local-admin') => ({ method: 'GET', target: `${target()}${query(extra)}`, principal });
const write = (method, body, principal = 'local-admin', headers = JSON_TYPE) => ({ method, target: target(), headers, body: jsonBody(body), principal });
const identity = { directory: DIRECTORY, sessionCreated: CREATED, sessionSlug: SESSION };

/** Every route on the current source: missing, create, read, create again, edit, conflict, each refusal. */
export const READS_AND_WRITES = defineScenario({
  id: 'plans.reads-and-writes', group: 'plans',
  description: 'the plan of a current source: read before it exists, created from the source, read, created again (the saved one kept), edited, a stale edit, the validation and identity refusals, OpenCode and native refusals (503), managed principals and edge-answered requests',
  principals,
  fixture: () => {},
  steps: (v) => {
    v.text('directory', DIRECTORY);
    v.text('plan', PLAN);
    v.text('edited', EDITED);
    return [
      step.exchange('get-missing', get()),
      step.exchange('post-create', write('POST', { ...identity, trigger: 'completion' })),
      step.exchange('get-created', get()),
      step.exchange('post-again', write('POST', { ...identity, trigger: 'retry' })),
      step.exchange('put-edit', write('PUT', { ...identity, markdown: EDITED, expectedVersion: versionOf(PLAN), trigger: 'edit' })),
      step.exchange('put-stale', write('PUT', { ...identity, markdown: `${EDITED}- three\n`, expectedVersion: versionOf(PLAN), trigger: 'edit' })),
      step.exchange('put-no-version', write('PUT', { ...identity, markdown: EDITED })),
      step.exchange('put-bad-version', write('PUT', { ...identity, markdown: EDITED, expectedVersion: 'not-a-version' })),
      step.exchange('put-blank', write('PUT', { ...identity, markdown: '  \n', expectedVersion: versionOf(EDITED) })),
      step.exchange('put-too-large', write('PUT', { ...identity, markdown: 'x'.repeat(256 * 1024 + 1), expectedVersion: versionOf(EDITED) })),
      step.exchange('put-identity-mismatch', write('PUT', { ...identity, sessionCreated: CREATED + 1, markdown: EDITED, expectedVersion: versionOf(EDITED) })),
      step.exchange('get-bad-session', { method: 'GET', target: `${target('bad.session')}${query()}`, principal: 'local-admin' }),
      step.exchange('post-bad-session', { ...write('POST', identity), target: target('bad.session') }),
      step.exchange('get-relative-directory', get({ directory: 'relative/project' })),
      step.exchange('get-opencode-500', get()),
      step.exchange('post-opencode-500', write('POST', identity)),
      step.exchange('put-opencode-500', write('PUT', { ...identity, markdown: EDITED, expectedVersion: versionOf(EDITED) })),
      step.exchange('get-native-refused', get()),
      step.exchange('get-unsettled', get()),
      // The source moved on between the read before the lock and the one under it (a later user turn): refused 404.
      step.exchange('put-source-moved', write('PUT', { ...identity, markdown: `${EDITED}- moved\n`, expectedVersion: versionOf(EDITED) })),
      // A settlement refusal with no code and no message: the route answers its fallback text.
      step.exchange('get-unsettled-plain', get()),
      step.exchange('put-markdown-number', write('PUT', { ...identity, markdown: 5, expectedVersion: versionOf(EDITED) })),
      step.exchange('get-final', get()),
      step.exchange('get-managed-admin', get({}, 'managed-admin')),
      step.exchange('put-managed-developer', write('PUT', { ...identity, markdown: EDITED, expectedVersion: versionOf(EDITED) }, 'managed-developer')),
      step.exchange('post-managed-admin', write('POST', identity, 'managed-admin')),
      step.exchange('get-remote', { ...get({}, 'remote-unauthenticated'), edge: true }),
      step.exchange('put-remote', { ...write('PUT', { ...identity, markdown: EDITED, expectedVersion: versionOf(EDITED) }, 'remote-unauthenticated'), edge: true }),
      step.exchange('post-remote', { ...write('POST', identity, 'remote-unauthenticated'), edge: true }),
      step.exchange('put-malformed-json', { method: 'PUT', target: target(), headers: JSON_TYPE, body: rawBody('{"markdown":'), principal: 'local-admin', edge: true }),
    ];
  },
  scripted: () => scriptOf([
    identityRead('get-missing', 1),
    ...[1, 2, 3].map((block) => identityRead('post-create', block)),
    identityRead('get-created', 1),
    ...[1, 2].map((block) => identityRead('post-again', block)),
    ...[1, 2, 3].map((block) => identityRead('put-edit', block)),
    ...[1, 2].map((block) => identityRead('put-stale', block)),
    identityRead('put-no-version', 1),
    identityRead('put-bad-version', 1),
    identityRead('put-blank', 1),
    identityRead('put-too-large', 1),
    identityRead('put-identity-mismatch', 1),
    identityRead('get-opencode-500', 1, { fail: { at: 'session', answer: { status: 500, headers: JSON_TYPE, body: { name: 'UnknownError', data: { message: 'harness: the host failed' } } } } }),
    identityRead('post-opencode-500', 1, { fail: { at: 'session', answer: { status: 500, headers: JSON_TYPE, body: { name: 'UnknownError', data: { message: 'harness: the host failed' } } } } }),
    identityRead('put-opencode-500', 1, { fail: { at: 'session', answer: { status: 500, headers: JSON_TYPE, body: { name: 'UnknownError', data: { message: 'harness: the host failed' } } } } }),
    identityRead('get-native-refused', 1, { fail: { at: 'web-operation', answer: REFUSED(503, 'native_controller_replacing', { code: 'native_controller_replacing', statusCode: 503 }) } }),
    identityRead('get-unsettled', 1, { fail: { at: 'settled', answer: REFUSED(503, 'plan_source_unsettled', { code: 'plan_source_unsettled', statusCode: 503, reason: 'waited_out' }) } }),
    identityRead('put-source-moved', 1),
    identityRead('put-source-moved', 2, { tail: true }),
    identityRead('get-unsettled-plain', 1, { fail: { at: 'settled', answer: REFUSED(503, '', { statusCode: 503 }) } }),
    identityRead('put-markdown-number', 1),
    identityRead('get-final', 1),
  ]),
  waivers: Object.fromEntries([
    ...['get-managed-admin', 'put-managed-developer', 'post-managed-admin'].map((id) => [id, MANAGED_WAIVER]),
    ...['get-remote', 'put-remote', 'post-remote', 'put-malformed-json'].map((id) => [id, EDGE_WAIVER]),
  ]),
});

/** A selected source (the conversation moved on): no settlement check; a create refused as stale; nothing saved, read and edited, also after a restart. */
export const SELECTED_SOURCE = defineScenario({
  id: 'plans.selected-source', group: 'plans',
  description: 'a source a later user turn follows: a create refused as stale, a read and an edit of a plan never saved (without the settlement check), and a read after a restart',
  principals,
  fixture: () => {},
  steps: () => [
    step.exchange('post-stale-source', write('POST', identity)),
    step.exchange('get-missing', get()),
    step.exchange('put-missing', write('PUT', { ...identity, markdown: EDITED, expectedVersion: versionOf(PLAN) })),
    step.restart('restart'),
    step.exchange('get-after-restart', get()),
  ],
  scripted: () => scriptOf([
    identityRead('post-stale-source', 1, { tail: true }),
    identityRead('get-missing', 1, { tail: true }),
    identityRead('put-missing', 1, { tail: true }),
    identityRead('get-after-restart', 1, { tail: true }),
  ]),
});

const TAIL_WAIVER = { outcome: 'inconclusive', checks: ['tail-exchange'], reason: 'a tail exchange: a method or spelling no route of the group takes, answered by what the server composes after the group (the group host\'s stand-in); compared reference against reference only, and no candidate is sent it' };

/**
 * The request forms of the census (coverage-census.mjs FORMS) on each route: routing spellings, conditional
 * headers and body encodings. Each form step reaches the identity reader at most once: a GET reads, a PUT
 * without expectedVersion is refused 428 after its first read, a POST whose sessionCreated is not the session's
 * is refused 409 after its first read; a body the handler cannot take a directory from is refused 400 before
 * any read. Nothing is saved.
 */
function formSteps() {
    const steps = [];
    const reads = [];
    const PUT_BODY = { ...identity, markdown: EDITED };
    const POST_BODY = { ...identity, sessionCreated: CREATED + 1 };
    const bodyOf = { GET: { a: 1 }, PUT: PUT_BODY, POST: POST_BODY };
    const q = query();
    const add = (id, spec, { read = 0, edge = false, tail = false } = {}) => { steps.push(step.exchange(id, { ...spec, ...(edge ? { edge: true } : {}), ...(tail ? { tail: true } : {}) })); if (read) reads.push(id); };
    const raw = (method, target, bytes, headers = JSON_TYPE) => ({ method, target, headers, body: rawBody(bytes), principal: 'local-admin' });
    for (const method of ['GET', 'PUT', 'POST']) {
      const name = method.toLowerCase();
      const path = (sessionPart = SESSION, rest = `/plan-revisions/${SOURCE}`, prefix = '/api/session/') => `${prefix}${sessionPart}${rest}${method === 'GET' ? q : ''}`;
      const json = (target, value = bodyOf[method], headers = JSON_TYPE) => raw(method, target, Buffer.from(JSON.stringify(value)), headers);
      const text = (value) => JSON.stringify(value);
      const plain = method === 'GET' ? { method, target: path(), principal: 'local-admin' } : json(path());
      add(`${name}-trailing-slash`, { ...plain, target: path(SESSION, `/plan-revisions/${SOURCE}/`) }, { read: 1 });
      add(`${name}-letter-case`, json(path(SESSION, `/PLAN-REVISIONS/${SOURCE}`, '/API/SESSION/')), { read: 1 });
      add(`${name}-param-percent-encoded`, { ...plain, target: path('ses%5Fplan1') }, { read: 1 });
      add(`${name}-param-percent-slash`, { ...plain, target: path('ses%2Fplan1') });
      add(`${name}-param-percent-malformed`, { ...plain, target: path('ses%ZZplan1') }, { edge: true });
      add(`${name}-literal-encoded`, { ...plain, target: path(SESSION, `/plan-revisions/${SOURCE}`, '/api/s%65ssion/') }, { tail: true });
      add(`${name}-empty-segment`, { ...plain, target: `/${path()}` }, { tail: true });
      add(`${name}-malformed-json`, raw(method, path(), '{"directory":'), { edge: true });
      if (method === 'GET') {
        // HEAD runs the GET handler, which reads the identity from the body for every method but GET: refused 400 before any read.
        add('head', { method: 'HEAD', target: path(), principal: 'local-admin' });
        add('get-conditional-stale', { ...plain, headers: [['If-None-Match', 'W/"harness-stale"']] }, { read: 1 });
        add('get-conditional-no-cache', { ...plain, headers: [['If-None-Match', 'W/"harness-stale"'], ['Cache-Control', 'no-cache']] }, { read: 1 });
        add('get-if-modified-since', { ...plain, headers: [['If-Modified-Since', 'Thu, 01 Jan 2026 00:00:00 GMT']] }, { read: 1 });
        add('get-accept-gzip', { ...plain, headers: [['Accept-Encoding', 'gzip']] }, { read: 1 });
      } else add(`${name}-conditional-on-write`, json(path(), bodyOf[method], [...JSON_TYPE, ['If-None-Match', 'W/"harness-stale"']]), { read: 1 });
      // A GET reads its directory from the query, so any body leaves it one read; a write without the identity in its body is refused before any read.
      const readsBody = method === 'GET' ? 1 : 0;
      add(`${name}-json-array`, raw(method, path(), text([1, 2])), { read: readsBody });
      add(`${name}-json-primitive`, raw(method, path(), '"text"'), { edge: true });
      if (method === 'GET') add('get-json-wrong-type-field', json(path(), { a: 1 }), { read: 1 });
      add(`${name}-json-duplicate-key`, raw(method, path(), method === 'GET' ? '{"a":0,"a":1}' : `{"directory":"/elsewhere",${text(bodyOf[method]).slice(1)}`), { read: 1 });
      add(`${name}-json-lone-surrogate`, raw(method, path(), `${text(bodyOf[method]).slice(0, -1)},"trigger":"\\ud800"}`), { read: 1 });
      add(`${name}-json-big-integer`, raw(method, path(), text(bodyOf[method]).replace(/"sessionCreated":\d+/, '"sessionCreated":17000000000000000000').replace(/^\{"a":1\}$/, '{"a":17000000000000000000}')), { read: 1 });
      add(`${name}-json-not-utf8`, raw(method, path(), Buffer.concat([Buffer.from(`${text(bodyOf[method]).slice(0, -1)},"trigger":"`), Buffer.from([0xff, 0xfe]), Buffer.from('"}')])), { read: 1 });
      add(`${name}-json-bom`, raw(method, path(), Buffer.concat([Buffer.from([0xef, 0xbb, 0xbf]), Buffer.from(text(bodyOf[method]))])), { read: 1 });
      add(`${name}-json-empty`, raw(method, path(), ''), { read: readsBody });
      add(`${name}-json-charset-utf8`, json(path(), bodyOf[method], [['Content-Type', 'application/json; charset=utf-8']]), { read: 1 });
      add(`${name}-json-charset-other`, json(path(), bodyOf[method], [['Content-Type', 'application/json; charset=latin1']]), { edge: true });
      add(`${name}-json-plus-type`, json(path(), bodyOf[method], [['Content-Type', 'application/merge-patch+json']]), { read: readsBody });
      add(`${name}-not-json-type`, json(path(), bodyOf[method], [['Content-Type', 'text/plain']]), { read: readsBody });
      add(`${name}-no-content-type`, json(path(), bodyOf[method], []), { read: readsBody });
      add(`${name}-urlencoded`, raw(method, path(), new URLSearchParams(Object.entries(bodyOf[method]).map(([key, value]) => [key, String(value)])).toString(), [['Content-Type', 'application/x-www-form-urlencoded']]), { read: readsBody });
      for (const [encoding, pack] of [['gzip', zlib.gzipSync], ['deflate', zlib.deflateSync], ['br', zlib.brotliCompressSync]]) add(`${name}-encoding-${encoding}`, raw(method, path(), pack(Buffer.from(text(bodyOf[method]))), [...JSON_TYPE, ['Content-Encoding', encoding]]), { read: 1 });
      add(`${name}-encoding-unsupported`, raw(method, path(), Buffer.from(text(bodyOf[method])), [...JSON_TYPE, ['Content-Encoding', 'x-harness']]), { edge: true });
    }
    add('options', { method: 'OPTIONS', target: `${target()}${q}`, principal: 'local-admin' }, { tail: true });
    add('patch', { ...write('PATCH', PUT_BODY) }, { tail: true });
    add('delete', { method: 'DELETE', target: `${target()}${q}`, principal: 'local-admin' }, { tail: true });
    return { steps, reads, open: steps.filter((entry) => entry.request.edge).map((entry) => [entry.id, entry.request.tail ? TAIL_WAIVER : EDGE_WAIVER]) };
}
const FORMS = formSteps();
export const REQUEST_FORMS = defineScenario({
  id: 'plans.request-forms', group: 'plans',
  description: 'every request form of the census on GET, PUT and POST: spellings, percent escapes, conditional headers, body types, charsets and encodings, refused or read once',
  principals,
  fixture: () => {},
  steps: () => formSteps().steps,
  scripted: () => scriptOf(FORMS.reads.map((id) => identityRead(id, 1))),
  waivers: Object.fromEntries(FORMS.open),
});

/** Where the plan of the scenarios' source is saved, under the data root (revisions.js resolveSessionPlanRevision for DIRECTORY). */
const PLANS_DIR = 'projects/path_L2RldnJ5YW4taGFybmVzcy9wbGFucy1wcm9qZWN0/plans';
const PLAN_FILE = `${PLANS_DIR}/${CREATED}-${SESSION}-${SOURCE}.md`;

/**
 * States of the data root the storage refuses (each made by the harness between exchanges): an unreadable plan, a
 * folder, a link or an oversized file where the plan is, the plans folder a link, a file where the projects folder is.
 */
export const FILE_STATES = defineScenario({
  id: 'plans.file-states', group: 'plans',
  description: 'the saved plan unreadable, a folder, a link, over 256 KiB; the plans folder a link; a file in place of the projects folder: each read or write refused',
  principals,
  fixture: () => {},
  steps: () => [
    step.exchange('post-create', write('POST', identity)),
    // Rewritten unreadable (a chmod alone keeps the file's mtime from the earlier step, outside this step's window).
    step.external('delete-saved', { op: 'delete', path: PLAN_FILE }),
    step.external('unreadable-plan', { op: 'write', path: PLAN_FILE, data: Buffer.from(PLAN), mode: 0o000 }),
    step.exchange('get-unreadable', get()),
    step.external('delete-plan', { op: 'delete', path: PLAN_FILE }),
    step.external('folder-at-plan', { op: 'mkdir', path: PLAN_FILE }),
    step.exchange('get-folder-at-plan', get()),
    step.exchange('put-folder-at-plan', write('PUT', { ...identity, markdown: EDITED, expectedVersion: versionOf(PLAN) })),
    step.external('delete-folder', { op: 'delete', path: PLAN_FILE }),
    step.external('link-at-plan', { op: 'symlink', path: PLAN_FILE, target: 'elsewhere.md' }),
    step.exchange('get-link-at-plan', get()),
    step.external('delete-link', { op: 'delete', path: PLAN_FILE }),
    step.external('oversized-plan', { op: 'write', path: PLAN_FILE, data: Buffer.alloc(256 * 1024 + 1, 0x78) }),
    step.exchange('get-oversized', get()),
    step.external('delete-plans', { op: 'delete', path: PLANS_DIR }),
    step.external('mkdir-elsewhere', { op: 'mkdir', path: 'elsewhere' }),
    step.external('link-plans', { op: 'symlink', path: PLANS_DIR, target: '../../elsewhere' }),
    step.exchange('get-plans-link', get()),
    step.exchange('put-plans-link', write('PUT', { ...identity, markdown: EDITED, expectedVersion: versionOf(PLAN) })),
    step.external('delete-projects', { op: 'delete', path: 'projects' }),
    step.external('file-at-projects', { op: 'write', path: 'projects', data: Buffer.from('not a folder\n') }),
    step.exchange('get-projects-file', get()),
    step.exchange('post-projects-file', write('POST', identity)),
  ],
  scripted: () => scriptOf([
    ...[1, 2, 3].map((block) => identityRead('post-create', block)),
    ...[1, 2].map((block) => identityRead('put-folder-at-plan', block)),
    ...['get-unreadable', 'get-folder-at-plan', 'get-link-at-plan', 'get-oversized', 'get-plans-link', 'put-plans-link', 'get-projects-file', 'post-projects-file'].map((id) => identityRead(id, 1)),
  ]),
});

export const SCENARIOS = Object.freeze([READS_AND_WRITES, SELECTED_SOURCE, REQUEST_FORMS, FILE_STATES]);

/** The census waivers (coverage-census.mjs): items of the group no scenario can exercise, each with why. */
const waive = (reason, ids) => Object.fromEntries(ids.map((id) => [id, { reason }]));
export const CENSUS_WAIVERS = Object.freeze({
  ...Object.fromEntries(['GET', 'POST', 'PUT'].flatMap((method) => ['managed-admin', 'managed-developer'].map((principalClass) => [`principal ${principalClass} ${method} /api/session/:sessionID/plan-revisions/:sourceMessageID`, { reason: MANAGED_WAIVER.reason }]))),
  "form letter-case-body-unparsed POST /api/session/:sessionID/plan-revisions/:sourceMessageID": { reason: "unreachable for this route: the session mount application.js installs on /api/session/:sessionID (its own express.json, matched case-insensitively) parses the body for every spelling of the path, so no spelling leaves it unparsed" },
  "form letter-case-body-unparsed PUT /api/session/:sessionID/plan-revisions/:sourceMessageID": { reason: "unreachable for this route: the session mount application.js installs on /api/session/:sessionID (its own express.json, matched case-insensitively) parses the body for every spelling of the path, so no spelling leaves it unparsed" },
  "form letter-case-body-unparsed GET /api/session/:sessionID/plan-revisions/:sourceMessageID": { reason: "unreachable for this route: the session mount application.js installs on /api/session/:sessionID (its own express.json, matched case-insensitively) parses the body for every spelling of the path, so no spelling leaves it unparsed" },
  "form body-over-limit POST /api/session/:sessionID/plan-revisions/:sourceMessageID": { reason: "not sent: the limit on this path is 50 MiB; a body over it on three arms at once holds about a gigabyte of recordings in the harness process on a 16 GiB machine shared with Rust builds (BH10 memory budget); PUT reaches 413 through the plan's own 256 KiB limit" },
  "form conditional-fresh GET /api/session/:sessionID/plan-revisions/:sourceMessageID": { reason: "not sendable on every arm: the answer carries the plan's absolute path under the arm's own data root, so its ETag differs per arm and no one If-None-Match is fresh on all of them" },
  ...waive("the defaults of publishEvent and recordDiagnostic: the server always passes both (feature-routes-runtime.js), so the default functions never run", ["routes.js:registerSessionPlanRoutes>anonymous@21:function anonymous@21", "routes.js:registerSessionPlanRoutes>anonymous@22:function anonymous@22"]),
  ...waive("unreachable: the route pattern makes :sessionID a non-empty path segment, so req.params.sessionID is never empty", ["routes.js:registerSessionPlanRoutes>authorizeSession:reached '' (operand 2 of || chain req.params.sessionID || '')"]),
  ...waive("reachable only for a managed principal: authorizeSession returns { directory: null } for every other principal, so the owned-context branch, its ownership checks and the comparisons of two owned contexts never run or never differ; managed principals need the Supabase-backed runtime the reference does not run (waived principal-unavailable on every route)", ["routes.js:registerSessionPlanRoutes>authorizeSession:else if (req.principal?.scope !== 'managed') (no else)", "routes.js:registerSessionPlanRoutes>authorizeSession:true req.method === 'GET' ? req.query?.directory", "routes.js:registerSessionPlanRoutes>authorizeSession:false req.method === 'GET' : req.body?.directory", "routes.js:registerSessionPlanRoutes>authorizeSession:true typeof resolveOwnedSessionPlanContext === 'function' ? await resolveOwnedSessionPlan\u2026~40d5ac47", "routes.js:registerSessionPlanRoutes>authorizeSession:false typeof resolveOwnedSessionPlanContext === 'function' : null", "routes.js:registerSessionPlanRoutes>authorizeSession:then if (!context || typeof ownsSession !== 'function' || !await ownsSession(r\u2026~8001d0a8)", "routes.js:registerSessionPlanRoutes>authorizeSession:decides typeof ownsSession !== 'function' (operand 2 of || chain !context || typeof ownsSession !== 'function' || \u2026~8001d0a8)", "routes.js:registerSessionPlanRoutes>authorizeSession:reached !await ownsSession(req.principal, sessionID) (operand 3 of || chain !context || typeof ownsSession !== 'function' || \u2026~8001d0a8)", "routes.js:registerSessionPlanRoutes>authorizeSession:throw planError(404, 'plan_owner_unavailable', 'Session not found')", "routes.js:registerSessionPlanRoutes>resolveFromRequest:decides sessionContext?.directory (operand 1 of || chain sessionContext?.directory || submitted?.directory)", "routes.js:registerSessionPlanRoutes>publish:decides sessionContext?.directory (operand 1 of || chain sessionContext?.directory || req.body.directory)", "routes.js:registerSessionPlanRoutes>publish:decides sessionContext?.directory (operand 1 of || chain sessionContext?.directory || req.body.directory)#2", "routes.js:registerSessionPlanRoutes>POST|PUT /api/session/:sessionID/plan-revisions/:sourceMessageID handler>authorize>authorizeSession(req).catch(callback):function authorizeSession(req).catch(callback)", "routes.js:registerSessionPlanRoutes>POST|PUT /api/session/:sessionID/plan-revisions/:sourceMessageID handler>authorize>authorizeSession(req).catch(callback):then if (error.code === 'plan_owner_unavailable')", "routes.js:registerSessionPlanRoutes>POST|PUT /api/session/:sessionID/plan-revisions/:sourceMessageID handler>authorize>authorizeSession(req).catch(callback):else if (error.code === 'plan_owner_unavailable') (no else)", "routes.js:registerSessionPlanRoutes>POST|PUT /api/session/:sessionID/plan-revisions/:sourceMessageID handler>authorize>authorizeSession(req).catch(callback):throw planError(404, 'plan_owner_changed', 'Session not found')", "routes.js:registerSessionPlanRoutes>POST|PUT /api/session/:sessionID/plan-revisions/:sourceMessageID handler>authorize>authorizeSession(req).catch(callback):throw error", "routes.js:registerSessionPlanRoutes>POST|PUT /api/session/:sessionID/plan-revisions/:sourceMessageID handler>authorize:decides current.directory !== sessionContext.directory (operand 1 of || chain current.directory !== sessionContext.directory ||\u2026~1aba403e)", "routes.js:registerSessionPlanRoutes>POST|PUT /api/session/:sessionID/plan-revisions/:sourceMessageID handler>authorize:decides current.projectId !== sessionContext.projectId (operand 2 of || chain current.directory !== sessionContext.directory ||\u2026~1aba403e)", "routes.js:registerSessionPlanRoutes>POST|PUT /api/session/:sessionID/plan-revisions/:sourceMessageID handler>authorize:decides current.branchName !== sessionContext.branchName (operand 3 of || chain current.directory !== sessionContext.directory ||\u2026~1aba403e)", "routes.js:registerSessionPlanRoutes>GET /api/session/:sessionID/plan-revisions/:sourceMessageID handler:then if (current.directory !== sessionContext.directory || current.projectId !\u2026~aa652ae6)", "routes.js:registerSessionPlanRoutes>GET /api/session/:sessionID/plan-revisions/:sourceMessageID handler:decides current.directory !== sessionContext.directory (operand 1 of || chain current.directory !== sessionContext.directory ||\u2026~aa652ae6)", "routes.js:registerSessionPlanRoutes>GET /api/session/:sessionID/plan-revisions/:sourceMessageID handler:decides current.projectId !== sessionContext.projectId (operand 2 of || chain current.directory !== sessionContext.directory ||\u2026~aa652ae6)", "routes.js:registerSessionPlanRoutes>GET /api/session/:sessionID/plan-revisions/:sourceMessageID handler:throw planError(404, 'plan_owner_changed', 'Session not found')"]),
  ...waive("unreachable: the server always passes readCanonicalPlanIdentity (application.js, the task-context host), so plan_identity_unavailable is never thrown", ["routes.js:registerSessionPlanRoutes>resolveFromRequest:then if (typeof readCanonicalPlanIdentity !== 'function')", "routes.js:registerSessionPlanRoutes>resolveFromRequest:throw planError(503, 'plan_identity_unavailable')"]),
  ...waive("unreachable: the observers (harnessRuntime.record in the server, the hub here) do not throw", ["routes.js:registerSessionPlanRoutes>diagnostic:catch catch ()", "revisions.js:writePlanRevision>mark:catch catch ()"]),
  ...waive("unreachable for a local principal: the plan path is a function of the data root, the submitted directory and the session's creation time and slug, which every read checks equal to the submitted identity (plan_identity_mismatch) before the comparison", ["routes.js:registerSessionPlanRoutes>POST|PUT /api/session/:sessionID/plan-revisions/:sourceMessageID handler>authorize:decides refreshed.revision.path !== revision.path (operand 4 of || chain current.directory !== sessionContext.directory ||\u2026~1aba403e)"]),
  ...waive("unreachable: on POST the canonical content is always a non-empty string (validateCanonicalPlanSource refuses an empty plan), so ?? never reaches the body's markdown", ["routes.js:registerSessionPlanRoutes>POST|PUT /api/session/:sessionID/plan-revisions/:sourceMessageID handler:reached req.body?.markdown (operand 2 of ?? chain canonical.content ?? req.body?.markdown)"]),
  ...waive("unreachable: publishEvent (emitSyntheticOpenCodeEvent in the server, the hub here) does not throw", ["routes.js:registerSessionPlanRoutes>POST|PUT /api/session/:sessionID/plan-revisions/:sourceMessageID handler:catch catch ()"]),
  ...waive("reachable only when the saved plan disappears between the locked write that found it and the read after the lock (a race with another process the harness cannot place deterministically)", ["routes.js:registerSessionPlanRoutes>POST|PUT /api/session/:sessionID/plan-revisions/:sourceMessageID handler:catch catch ()#2", "routes.js:registerSessionPlanRoutes>POST|PUT /api/session/:sessionID/plan-revisions/:sourceMessageID handler:false content !== undefined : {}"]),
  ...waive("unreachable: validateCanonicalPlanSource always returns a sourceIdentity, so the reader's identity always has one", ["routes.js:registerSessionPlanRoutes>POST|PUT /api/session/:sessionID/plan-revisions/:sourceMessageID handler:false canonical.sourceIdentity : {}", "routes.js:registerSessionPlanRoutes>GET /api/session/:sessionID/plan-revisions/:sourceMessageID handler:false canonical.sourceIdentity : {}"]),
  ...waive("reachable only with an empty value or the root directory: the data root is the server's own absolute directory and the canonical reader admits only an absolute directory that is the session's (or a registered project's) and a non-empty slug; a session located at / is not scripted here", ["revisions.js:normalizePath:reached '' (operand 2 of || chain value || '')", "revisions.js:normalizePath:reached (String(value || '').trim().startsWith('/') ? '/'\u2026~fc84a915 (operand 2 of || chain normalized || (String(value || '').trim().startsW\u2026~10eee0d7)", "revisions.js:normalizePath:true String(value || '').trim().startsWith('/') ? '/'", "revisions.js:normalizePath:false String(value || '').trim().startsWith('/') : ''", "revisions.js:normalizePath:decides value (operand 1 of || chain value || '')#2", "revisions.js:normalizePath:reached '' (operand 2 of || chain value || '')#2", "revisions.js:sanitizePlanPathSegment:reached '' (operand 2 of || chain value || '')"]),
  ...waive("unreachable through the routes: the canonical reader refuses first what these checks refuse (a relative directory, a creation time that is not a positive safe integer, an identifier outside [A-Za-z0-9_-], a session ID the privileged sequence refuses), and a project ID from an absolute path is never empty", ["revisions.js:routeError:function routeError", "revisions.js:resolveSessionPlanRevision:reached '' (operand 2 of || chain sourceMessageID || '')", "revisions.js:resolveSessionPlanRevision:then if (!normalizedDataDirectory || !path.isAbsolute(normalizedDataDirectory))", "revisions.js:resolveSessionPlanRevision:decides !normalizedDataDirectory (operand 1 of || chain !normalizedDataDirectory || !path.isAbsolute(norm\u2026~10282426)", "revisions.js:resolveSessionPlanRevision:throw routeError(500, 'Plan storage is unavailable')", "revisions.js:resolveSessionPlanRevision:then if (!normalizedDirectory || !path.isAbsolute(normalizedDirectory))", "revisions.js:resolveSessionPlanRevision:decides !normalizedDirectory (operand 1 of || chain !normalizedDirectory || !path.isAbsolute(normaliz\u2026~18f9cd2d)", "revisions.js:resolveSessionPlanRevision:throw routeError(400, 'Plan directory must be an absolute path')", "revisions.js:resolveSessionPlanRevision:then if (!Number.isFinite(created) || created <= 0 || Math.trunc(created) !== \u2026~5a8a2d48)", "revisions.js:resolveSessionPlanRevision:decides !Number.isFinite(created) (operand 1 of || chain !Number.isFinite(created) || created <= 0 || Math\u2026~5a8a2d48)", "revisions.js:resolveSessionPlanRevision:decides created <= 0 (operand 2 of || chain !Number.isFinite(created) || created <= 0 || Math\u2026~5a8a2d48)", "revisions.js:resolveSessionPlanRevision:throw routeError(400, 'Plan session creation time is invalid')", "revisions.js:resolveSessionPlanRevision:then if (!slug)", "revisions.js:resolveSessionPlanRevision:throw routeError(400, 'Plan session slug is invalid')", "revisions.js:resolveSessionPlanRevision:then if (!SESSION_ID_PATTERN.test(sourceID))", "revisions.js:resolveSessionPlanRevision:throw routeError(400, 'Plan source message ID is invalid')", "revisions.js:resolveSessionPlanRevision:then if (!projectID)", "revisions.js:resolveSessionPlanRevision:throw routeError(400, 'Plan project identity is invalid')"]),
  ...waive("unreachable: the plans folder is built as <data root>/projects/<id>/plans with a sanitised id, so it never leaves the data root by its name; a link out of it is the third operand, exercised", ["revisions.js:assertDirectory:decides relative.startsWith('..') (operand 1 of || chain relative.startsWith('..') || pathModule.isAbsolut\u2026~83449c11)", "revisions.js:assertDirectory:decides pathModule.isAbsolute(relative) (operand 2 of || chain relative.startsWith('..') || pathModule.isAbsolut\u2026~83449c11)"]),
  ...waive("reachable only through a race: lstat has already refused a link at the plan's path, so its real path equals its own unless it changes between the two calls", ["revisions.js:readPlanRevision:then if (await fsApi.realpath(revision.path) !== pathModule.join(directory, pa\u2026~d96bb35d)", "revisions.js:readPlanRevision:throw planError(409, 'plan_path_unsafe', 'Plan revision escapes its project\u2026~aeb67920"]),
  ...waive("reachable only through a race: lstat and the opened file's stat have already checked the type and the size", ["revisions.js:readPlanRevision:decides !opened.isFile() (operand 1 of || chain !opened.isFile() || opened.size > MAX_PLAN_BYTES)", "revisions.js:readPlanRevision:then if (bytes.length > MAX_PLAN_BYTES)", "revisions.js:readPlanRevision:throw planError(413, 'plan_text_too_large')"]),
  ...waive("the defaults of authorize and observe: the route always passes both", ["revisions.js:writePlanRevision>anonymous@114:function anonymous@114", "revisions.js:writePlanRevision>anonymous@114:function anonymous@114#2"]),
  ...waive("unreachable: closing an opened file handle does not fail on a local file system the harness can set up", ["revisions.js:writePlanRevision>withCrossProcessFileLock(callback)>handle?.close().catch(callback):function handle?.close().catch(callback)"]),
});

/** The errors a write call can meet in a state of the data root (census `error` items). */
export const CENSUS_ERRORS = Object.freeze([]);
