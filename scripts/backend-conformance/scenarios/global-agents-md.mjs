// The scenarios of the global AGENTS.md group (BH12): the two routes of
// packages/web/server/lib/opencode/global-agents-md-routes.js, registered inside registerOpenCodeRoutes
// (groups.mjs, agents-md-composition.mjs). GET answers the file's text (UTF-8 decoded, replacement characters
// for bytes that are not UTF-8, a byte-order mark kept), or an empty text when it is missing; PUT takes
// `req.body?.content` (anything but a string is ''), keeps it when it has a non-whitespace character (adding a
// final newline), refuses more than 1 MiB of UTF-8, writes it in place (creating the folder) or removes the
// file for an empty text, only when it differs from what the file holds, and marks a configuration change on
// the server's apply coordinator (changed or not), whose status the answer carries: its revision counts the
// changes since the process started (in memory), changedAt is the time of the last one (rule W).
//
// The file is <HOME>/.config/opencode/AGENTS.md: the arm's HOME (`home:` paths in the external steps).
// Principal classes: as for the other groups (scenarios/magic-prompts.mjs).
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import zlib from 'node:zlib';
import { PRINCIPALS, defineScenario, jsonBody, rawBody, step } from '../scenario.mjs';

const principals = Object.fromEntries(['local-admin', 'managed-admin', 'managed-developer', 'remote-unauthenticated'].map((name) => [name, PRINCIPALS[name]]));
const JSON_TYPE = [['Content-Type', 'application/json']];
const BASE = '/api/behavior/agents-md';
const FOLDER = 'home:.config/opencode';
const FILE = `${FOLDER}/AGENTS.md`;
const MIB = 1024 * 1024;
const MANAGED_WAIVER = { outcome: 'inconclusive', checks: ['principal-unavailable'], reason: 'managed principals need the Supabase-backed runtime, which the reference group host does not run (design §6, pilot scope; inventory B12); for them the multi-user runtime answers this path' };
const EDGE_WAIVER = { outcome: 'inconclusive', checks: ['edge-exchange'], reason: 'an edge exchange: the edge answers it before the group (design §2.1); it is compared reference against reference only, and no candidate is sent it' };
const TAIL_WAIVER = { outcome: 'inconclusive', checks: ['tail-exchange'], reason: 'a tail exchange: a method or spelling no route of the group takes, answered by what the server composes after the group (the group host\'s stand-in); compared reference against reference only, and no candidate is sent it' };

const get = (principal = 'local-admin', extra = {}) => ({ method: 'GET', target: BASE, principal, ...extra });
const put = (body, principal = 'local-admin', headers = JSON_TYPE, target = BASE) => ({ method: 'PUT', target, headers, body, principal });
const typed = (contentType, bytes, extra = [], target = BASE) => put(rawBody(bytes), 'local-admin', [...(contentType ? [['Content-Type', contentType]] : []), ...extra], target);
/** The file's path under the HOME the fixture is given. */
const homeFile = (home) => path.join(home, '.config', 'opencode', 'AGENTS.md');
const seed = (home, bytes) => { fs.mkdirSync(path.dirname(homeFile(home)), { recursive: true }); fs.writeFileSync(homeFile(home), bytes); };

/** Both routes for each principal class, the content matrix, the 1 MiB limit, and the edge-answered cases. */
export const READS_AND_WRITES = defineScenario({
  id: 'global-agents-md.reads-and-writes', group: 'global-agents-md',
  description: 'both routes for each principal class, what a save keeps, writes or removes, the change marks and the status, the limit, and the edge-answered cases',
  principals,
  fixture: () => {},
  steps: (v) => {
    const first = v.text('text.first', 'Be brief.');
    const edited = v.text('text.edited', 'Be briefer.\nAlways answer in English.');
    return [
      step.exchange('get-missing', get()),
      step.exchange('put-empty-first', put(jsonBody({ content: v.text('text.empty', '') }))),
      step.exchange('put-first', put(jsonBody({ content: first }))),
      step.exchange('get-after-put', get()),
      step.exchange('put-same', put(jsonBody({ content: v.text('text.first-newline', 'Be brief.\n') }))),
      step.exchange('put-same-without-newline', put(jsonBody({ content: first }))),
      step.exchange('put-edit', put(jsonBody({ content: edited }))),
      step.exchange('put-crlf', put(jsonBody({ content: v.text('text.crlf', 'Line one.\r\n') }))),
      step.exchange('put-leading-space', put(jsonBody({ content: v.text('text.leading', '  \tindented\t  ') }))),
      step.exchange('put-whitespace', put(jsonBody({ content: v.text('text.whitespace', ' \n\t\r ') }))),
      step.exchange('get-after-clear', get()),
      step.exchange('put-empty-again', put(jsonBody({ content: '' }))),
      step.exchange('put-unicode-spaces', put(jsonBody({ content: v.text('text.unicode-spaces', '　 ﻿   ') }))),
      step.exchange('put-no-content', put(jsonBody({ other: v.text('text.other', 'not content') }))),
      step.exchange('put-number', put(jsonBody({ content: 12 }))),
      step.exchange('put-null', put(jsonBody({ content: null }))),
      step.exchange('put-object', put(jsonBody({ content: { text: v.text('text.nested', 'nested') } }))),
      step.exchange('put-array-body', put(jsonBody([v.text('text.array', 'an array')]))),
      step.exchange('put-unicode', put(jsonBody({ content: v.text('text.unicode', 'Réponds en français 😀') }))),
      step.exchange('get-unicode', get()),
      // A lone surrogate: saved as U+FFFD, answered as sent; the next identical save differs from the file again.
      step.exchange('put-lone-surrogate', put(rawBody(`{"content":"${v.text('text.lone-surrogate-escape', '\\ud800')}"}`))),
      step.exchange('put-lone-surrogate-again', put(rawBody(`{"content":"\\ud800"}`))),
      step.exchange('get-lone-surrogate', get()),
      step.exchange('put-replacement-character', put(jsonBody({ content: v.text('text.replacement', '�') }))),
      // JSON bodies up to the edge's 1 MiB: the largest one passes and its content is saved.
      step.exchange('put-json-at-limit', put(rawBody(`{"content":"${v.text('text.at-limit', 'a'.repeat(MIB - 14))}"}`))),
      step.exchange('put-malformed-json', { ...put(rawBody('{"content":')), edge: true }),
      step.exchange('get-remote', { ...get('remote-unauthenticated'), edge: true }),
      step.exchange('put-remote', { ...put(jsonBody({ content: first })), principal: 'remote-unauthenticated', edge: true }),
      step.exchange('get-managed-admin', get('managed-admin')),
      step.exchange('put-managed-admin', put(jsonBody({ content: v.text('text.managed', 'managed edit') }), 'managed-admin')),
      step.exchange('get-managed-developer', get('managed-developer')),
      step.exchange('put-managed-developer', put(jsonBody({ content: v.text('text.managed', 'managed edit') }), 'managed-developer')),
      step.exchange('get-after', get()),
    ];
  },
  waivers: Object.fromEntries([
    ...['get-managed-admin', 'put-managed-admin', 'get-managed-developer', 'put-managed-developer'].map((id) => [id, MANAGED_WAIVER]),
    ...['put-malformed-json', 'get-remote', 'put-remote'].map((id) => [id, EDGE_WAIVER]),
  ]),
});

/**
 * The runtime's own 1 MiB limit, counted in UTF-8 bytes after the final newline is added: reachable through a body
 * the edge's Content-Length check does not see (a compressed URL-encoded form, whose parser allows 50 MB).
 */
export const LIMIT = defineScenario({
  id: 'global-agents-md.limit', group: 'global-agents-md',
  description: 'the 1 MiB content limit, at it and one byte over, in ASCII and in two-byte characters, through compressed forms',
  principals,
  fixture: () => {},
  steps: (v) => {
    const form = (text) => typed('application/x-www-form-urlencoded', zlib.gzipSync(Buffer.from(`content=${text}`)), [['Content-Encoding', 'gzip']]);
    return [
      step.exchange('put-form-at-limit', form(v.text('text.form-at-limit', 'c'.repeat(MIB - 1)))),
      step.exchange('get-at-limit', get()),
      step.exchange('put-form-over-limit', form(v.text('text.form-over-limit', 'd'.repeat(MIB)))),
      // é is two bytes: 524 287 of them and the newline are 1 048 575 bytes; one more is over.
      step.exchange('put-form-two-byte-at-limit', form(encodeURIComponent(v.text('text.two-byte-at-limit', 'é'.repeat((MIB - 2) / 2))))),
      step.exchange('put-form-two-byte-over', form(encodeURIComponent(v.text('text.two-byte-over', 'è'.repeat(MIB / 2))))),
      step.exchange('get-after', get()),
    ];
  },
});

/** The state across restarts (the change marks are the process's, the file the machine's), and external edits. */
export const RESTARTS = defineScenario({
  id: 'global-agents-md.restarts', group: 'global-agents-md',
  description: 'a restart between saves (the coordinator starts again, the file stays), external edits and removals',
  principals,
  fixture: () => {},
  steps: (v) => [
    step.exchange('put-before', put(jsonBody({ content: v.text('text.before', 'before the restart') }))),
    step.exchange('put-second', put(jsonBody({ content: v.text('text.second', 'second save') }))),
    step.restart('restart'),
    step.exchange('get-after-restart', get()),
    step.exchange('put-same-after-restart', put(jsonBody({ content: v.text('text.second', 'second save') }))),
    step.exchange('put-after-restart', put(jsonBody({ content: v.text('text.after', 'after the restart') }))),
    step.external('external-edit', { op: 'write', path: FILE, data: Buffer.from(v.text('text.external', 'written by someone else\n')) }),
    step.exchange('get-after-external', get()),
    step.exchange('put-external-text', put(jsonBody({ content: v.text('text.external', 'written by someone else\n') }))),
    step.external('external-delete', { op: 'delete', path: FILE }),
    step.exchange('get-after-delete', get()),
    step.exchange('put-clear-missing', put(jsonBody({ content: '' }))),
    step.external('external-delete-folders', { op: 'delete', path: 'home:.config' }),
    step.exchange('put-recreates-folders', put(jsonBody({ content: v.text('text.recreated', 'folders made again') }))),
    step.restart('restart-again'),
    step.exchange('put-clear', put(jsonBody({ content: '   ' }))),
    step.exchange('get-after', get()),
  ],
});

/** What the file and its folders can be: bytes that are not UTF-8, a BOM, unreadable, a folder, a link, read-only. */
export const FILE_STATES = defineScenario({
  id: 'global-agents-md.file-states', group: 'global-agents-md',
  description: 'the file\'s bytes as read, an unreadable or unwritable file, a folder or a link at its path, a file in place of its folder, a read-only folder',
  principals,
  fixture: (_root, v, { home }) => { seed(home, Buffer.concat([Buffer.from([0xef, 0xbb, 0xbf]), Buffer.from(v.text('text.seeded', 'seeded')), Buffer.from([0xff, 0xc3, 0x28, 0x0a])])); },
  steps: (v) => [
    step.exchange('get-bom-and-invalid', get()),
    step.exchange('put-as-read', put(jsonBody({ content: v.text('text.as-read', '﻿seeded��(\n') }))),
    step.exchange('put-plain', put(jsonBody({ content: v.text('text.plain', 'plain') }))),
    // Modes set by rewriting the file (a chmod alone changes no mtime, and the comparer checks a changed file's mtime).
    step.external('unreadable', { op: 'write', path: FILE, data: Buffer.from(v.text('text.plain-file', 'plain\n')), mode: 0o000 }),
    step.exchange('get-unreadable', get()),
    step.exchange('put-unreadable', put(jsonBody({ content: v.text('text.over-unreadable', 'over an unreadable file') }))),
    step.external('delete-unreadable', { op: 'delete', path: FILE }),
    step.external('read-only-file', { op: 'write', path: FILE, data: Buffer.from(v.text('text.plain-file', 'plain\n')), mode: 0o444 }),
    step.exchange('get-read-only', get()),
    step.exchange('put-read-only-same', put(jsonBody({ content: v.text('text.plain', 'plain') }))),
    step.exchange('put-read-only', put(jsonBody({ content: v.text('text.over-read-only', 'over a read-only file') }))),
    step.external('read-only-folder', { op: 'chmod', path: FOLDER, mode: 0o555 }),
    step.exchange('put-clear-read-only-folder', put(jsonBody({ content: '' }))),
    step.external('writable-folder', { op: 'chmod', path: FOLDER, mode: 0o755 }),
    step.external('delete-file', { op: 'delete', path: FILE }),
    step.external('read-only-folder-again', { op: 'chmod', path: FOLDER, mode: 0o555 }),
    step.exchange('put-new-in-read-only-folder', put(jsonBody({ content: v.text('text.new-read-only', 'a new file in a read-only folder') }))),
    step.external('writable-folder-again', { op: 'chmod', path: FOLDER, mode: 0o755 }),
    step.external('folder-at-file', { op: 'mkdir', path: FILE }),
    step.exchange('get-folder-at-file', get()),
    step.exchange('put-folder-at-file', put(jsonBody({ content: v.text('text.over-folder', 'over a folder') }))),
    step.exchange('put-clear-folder-at-file', put(jsonBody({ content: '' }))),
    step.external('delete-folder', { op: 'delete', path: FILE }),
    step.external('target-file', { op: 'write', path: 'home:elsewhere.md', data: Buffer.from(v.text('text.target', 'the link\'s target\n')) }),
    step.external('link-at-file', { op: 'symlink', path: FILE, target: '../../elsewhere.md' }),
    step.exchange('get-link', get()),
    step.exchange('put-through-link', put(jsonBody({ content: v.text('text.through-link', 'written through the link') }))),
    step.exchange('put-clear-link', put(jsonBody({ content: '' }))),
    step.external('dangling-link', { op: 'symlink', path: FILE, target: '../../missing.md' }),
    step.exchange('get-dangling', get()),
    step.exchange('put-through-dangling', put(jsonBody({ content: v.text('text.through-dangling', 'creates the link\'s target') }))),
    step.external('delete-link', { op: 'delete', path: FILE }),
    step.external('delete-opencode', { op: 'delete', path: FOLDER }),
    step.external('file-at-folder', { op: 'write', path: FOLDER, data: Buffer.from('not a folder\n') }),
    step.exchange('get-file-at-folder', get()),
    step.exchange('put-file-at-folder', put(jsonBody({ content: v.text('text.over-file-folder', 'under a file') }))),
    step.exchange('put-clear-file-at-folder', put(jsonBody({ content: '' }))),
  ],
});

/**
 * What Express and the shared body parser give the group: the GET route's routing and conditional forms and HEAD;
 * the PUT route's routing forms (the shared parser chooses by the path as written: `/api/Behavior/agents-md` is left
 * unparsed, `/API/BEHAVIOR/AGENTS-MD` is parsed with the 50 MB limit), charsets, a BOM, an `application/*+json` type,
 * compressed bodies, forms, and the methods and spellings the tail answers.
 */
export const REQUEST_FORMS = defineScenario({
  id: 'global-agents-md.request-forms', group: 'global-agents-md',
  description: 'routing, conditional and body forms of both routes, compressed bodies, forms, and what the tail answers',
  principals,
  fixture: (_root, v, { home }) => { seed(home, Buffer.from(v.text('text.seeded', 'seeded\n'))); },
  steps: (v) => {
    const seededAnswer = JSON.stringify({ content: 'seeded\n', exists: true, editable: true });
    const etag = v.token('etag.seeded', `W/"${Buffer.byteLength(seededAnswer).toString(16)}-${crypto.createHash('sha1').update(seededAnswer, 'utf8').digest('base64').slice(0, 27)}"`);
    const body = (label) => JSON.stringify({ content: v.text(`text.${label}`, `saved by ${label}`) });
    const utf16 = Buffer.concat([Buffer.from([0xff, 0xfe]), Buffer.from(body('utf16'), 'utf16le')]);
    const chunked = (chunks, last) => Buffer.from(`${chunks.map(([data, extension]) => `${Buffer.byteLength(data).toString(16)}${extension}\r\n${data}\r\n`).join('')}0${last}\r\n\r\n`);
    return [
      // GET.
      step.exchange('get-etag', get()),
      step.exchange('get-if-none-match', get('local-admin', { headers: [['If-None-Match', etag]] })),
      step.exchange('get-if-none-match-other', get('local-admin', { headers: [['If-None-Match', v.token('etag.other', 'W/"1c-0000000000000000000000000000"')]] })),
      step.exchange('get-if-none-match-no-cache', get('local-admin', { headers: [['If-None-Match', etag], ['Cache-Control', 'no-cache']] })),
      step.exchange('get-if-modified-since', get('local-admin', { headers: [['If-Modified-Since', v.token('date.modified-since', 'Tue, 01 Jan 2030 00:00:00 GMT')]] })),
      step.exchange('get-accept-gzip', get('local-admin', { headers: [['Accept-Encoding', 'gzip']] })),
      step.exchange('head', { ...get(), method: 'HEAD' }),
      step.exchange('get-trailing-slash', { ...get(), target: `${BASE}/` }),
      step.exchange('get-other-case', { ...get(), target: '/API/Behavior/Agents-MD' }),
      step.exchange('get-query', { ...get(), target: `${BASE}?x=1` }),
      step.exchange('get-text-body', { ...get(), headers: [['Content-Type', 'text/plain']], body: rawBody('ignored') }),
      step.exchange('get-malformed-body', { ...get(), headers: JSON_TYPE, body: rawBody('{"content":'), edge: true }),
      // PUT: routing forms.
      step.exchange('put-trailing-slash', typed('application/json', body('trailing'), [], `${BASE}/`)),
      step.exchange('put-other-case-unparsed', typed('application/json', body('case-unparsed'), [], '/api/Behavior/agents-md')),
      step.exchange('put-other-case-parsed', typed('application/json', body('case-parsed'), [], '/API/BEHAVIOR/AGENTS-MD')),
      step.exchange('put-query', typed('application/json', body('query'), [], `${BASE}?x=1`)),
      step.exchange('put-if-none-match', typed('application/json', body('conditional'), [['If-None-Match', '*']])),
      // PUT: charsets, types, encodings and JSON values.
      step.exchange('put-charset-utf8', typed('application/json; charset=utf-8', body('utf8'))),
      step.exchange('put-charset-latin1', { ...typed('application/json; charset=latin1', body('latin1')), edge: true }),
      step.exchange('put-utf16', typed('application/json; charset=utf-16', utf16)),
      step.exchange('put-bom', typed('application/json', Buffer.concat([Buffer.from([0xef, 0xbb, 0xbf]), Buffer.from(body('bom'))]))),
      step.exchange('put-plus-json', typed('application/vnd.behavior+json', body('plus-json'))),
      step.exchange('put-gzip', typed('application/json', zlib.gzipSync(Buffer.from(body('gzip'))), [['Content-Encoding', 'gzip']])),
      step.exchange('put-deflate', typed('application/json', zlib.deflateSync(Buffer.from(body('deflate'))), [['Content-Encoding', 'deflate']])),
      step.exchange('put-brotli', typed('application/json', zlib.brotliCompressSync(Buffer.from(body('brotli'))), [['Content-Encoding', 'br']])),
      step.exchange('put-unknown-encoding', { ...typed('application/json', body('compress'), [['Content-Encoding', 'compress']]), edge: true }),
      step.exchange('put-gzip-over-limit', { ...typed('application/json', zlib.gzipSync(Buffer.from(`{"content":"${'z'.repeat(MIB)}"}`)), [['Content-Encoding', 'gzip']]), edge: true }),
      step.exchange('put-duplicate-keys', typed('application/json', `{"content":"${v.text('text.dup-first', 'first')}","content":"${v.text('text.dup-second', 'second')}"}`)),
      step.exchange('put-big-integer', typed('application/json', `{"content":"${v.text('text.big', 'with a number')}","n":9007199254740993}`)),
      step.exchange('put-not-utf8', typed('application/json', Buffer.from(`{"content":"${v.text('text.not-utf8', '\xff\xfe')}"}`, 'latin1'))),
      step.exchange('put-json-empty', typed('application/json', '')),
      step.exchange('put-json-primitive', { ...typed('application/json', '"text"'), edge: true }),
      step.exchange('put-json-malformed', { ...typed('application/json', '{"content":'), edge: true }),
      step.exchange('put-not-json', typed('text/plain', body('text-plain'))),
      step.exchange('put-no-content-type', typed(null, body('no-type'))),
      step.exchange('put-form', typed('application/x-www-form-urlencoded', `content=${encodeURIComponent(v.text('text.form', 'a form & more'))}`)),
      step.exchange('put-form-array', typed('application/x-www-form-urlencoded', 'content=a&content=b')),
      step.exchange('put-form-object', typed('application/x-www-form-urlencoded', 'content[x]=y')),
      step.exchange('put-chunked-extension', put(rawBody(chunked([[body('chunked').slice(0, 9), ';name=value'], [body('chunked').slice(9), ';x']], ';last')), 'local-admin', [['Content-Type', 'application/json'], ['Transfer-Encoding', 'chunked']])),
      step.exchange('get-after-forms', get()),
      // What the tail answers.
      step.exchange('post-path', { method: 'POST', target: BASE, headers: JSON_TYPE, body: jsonBody({ content: 'x' }), principal: 'local-admin', tail: true }),
      step.exchange('delete-path', { method: 'DELETE', target: BASE, principal: 'local-admin', tail: true }),
      step.exchange('options-path', { method: 'OPTIONS', target: BASE, principal: 'local-admin', tail: true }),
      step.exchange('patch-path', { method: 'PATCH', target: BASE, headers: JSON_TYPE, body: jsonBody({ content: 'x' }), principal: 'local-admin', tail: true }),
      step.exchange('get-literal-encoded', { ...get(), target: '/api/behavior/agents%2Dmd', tail: true }),
      step.exchange('put-literal-encoded', { ...put(jsonBody({ content: 'x' })), target: '/api/behavior/agents%2Dmd', tail: true }),
      step.exchange('get-empty-segment', { ...get(), target: '//api/behavior/agents-md', tail: true }),
      step.exchange('put-empty-segment', { ...put(jsonBody({ content: 'x' })), target: '//api/behavior/agents-md', tail: true }),
      step.exchange('get-sub-path', { ...get(), target: `${BASE}/x`, tail: true }),
      step.exchange('get-after', get()),
    ];
  },
  waivers: Object.fromEntries([
    ...['get-malformed-body', 'put-charset-latin1', 'put-unknown-encoding', 'put-gzip-over-limit', 'put-json-primitive', 'put-json-malformed'].map((id) => [id, EDGE_WAIVER]),
    ...['post-path', 'delete-path', 'options-path', 'patch-path', 'get-literal-encoded', 'put-literal-encoded', 'get-empty-segment', 'put-empty-segment', 'get-sub-path'].map((id) => [id, TAIL_WAIVER]),
  ]),
});

// No concurrent step (a named limit): the admissible serialisations (driver.mjs admissibleSet) are compared as raw
// answers and trees, and are run on a restarted arm, so an answer that carries the coordinator's changedAt (a time) or
// its in-memory revision never equals one of them: R's own concurrent result is classed not linearisable. The group
// also takes no lock (two saves can both find the file as it was); the Rust candidate saves one at a time.

/** The file's and the folders' modes under another umask: created 0666 and 0777 before it. */
export const UMASK_027 = defineScenario({
  id: 'global-agents-md.umask-027', group: 'global-agents-md',
  description: 'a save with the arms\' umask at 027: the folders 0750, the file 0640',
  principals,
  umask: 0o027,
  fixture: () => {},
  steps: (v) => [
    step.exchange('put-new', put(jsonBody({ content: v.text('text.umask', 'under umask 027') }))),
    step.exchange('get-after', get()),
  ],
});

export const SCENARIOS = Object.freeze([READS_AND_WRITES, LIMIT, RESTARTS, FILE_STATES, REQUEST_FORMS, UMASK_027]);

const waive = (reason, ids) => Object.fromEntries(ids.map((id) => [id, { reason }]));
const ROUTES = 'global-agents-md-routes.js';
const RUNTIME = 'global-agents-md-runtime.js';
/** The census waivers (coverage-census.mjs): items of the group no scenario can exercise, each with why. */
export const CENSUS_WAIVERS = Object.freeze({
  ...Object.fromEntries(['GET /api/behavior/agents-md', 'PUT /api/behavior/agents-md'].flatMap((route) => ['managed-admin', 'managed-developer'].map((principalClass) => [`principal ${principalClass} ${route}`, { reason: MANAGED_WAIVER.reason }]))),
  ...waive('unreachable: everything that reaches the routes\' catch is an Error with a message (fs.promises rejections, the runtime\'s own createHttpError)', [
    `${ROUTES}:getErrorMessage:false error instanceof Error && error.message.trim() : fallback`,
    `${ROUTES}:getErrorMessage:decides error instanceof Error (operand 1 of && chain error instanceof Error && error.message.trim())`,
  ]),
  ...waive('unreachable: the only integer statusCode an error carries is the runtime\'s 409 or 413, never under 400', [
    `${ROUTES}:getErrorStatus:decides error.statusCode >= 400 (operand 2 of && chain Number.isInteger(error?.statusCode) && error.stat…~17795dd0)`,
  ]),
  ...waive('unreachable: refreshRuntime is the server\'s markConfigChange, which classifies the fixed reason (scope behavior), never throws for it and always resolves an object', [
    `${RUNTIME}:formatErrorMessage:function formatErrorMessage`,
    `${RUNTIME}:formatErrorMessage:true error instanceof Error && error.message.trim() ? error.message.trim()`,
    `${RUNTIME}:formatErrorMessage:false error instanceof Error && error.message.trim() : 'unknown refresh error'`,
    `${RUNTIME}:formatErrorMessage:decides error instanceof Error (operand 1 of && chain error instanceof Error && error.message.trim())`,
    `${RUNTIME}:formatErrorMessage:reached error.message.trim() (operand 2 of && chain error instanceof Error && error.message.trim())`,
    `${RUNTIME}:createGlobalAgentsMdRuntime>save:reached {} (operand 2 of || chain applyResult || {})`,
    `${RUNTIME}:createGlobalAgentsMdRuntime>save:catch catch (error)#2`,
  ]),
  ...waive('unreachable: registerOpenCodeRoutes always passes a non-empty agentsMdPath and an isEditable function', [
    `${RUNTIME}:createGlobalAgentsMdRuntime:then if (typeof agentsMdPath !== 'string' || !agentsMdPath.trim())`,
    `${RUNTIME}:createGlobalAgentsMdRuntime:decides typeof agentsMdPath !== 'string' (operand 1 of || chain typeof agentsMdPath !== 'string' || !agentsMdPath…~cc05c15d)`,
    `${RUNTIME}:createGlobalAgentsMdRuntime:throw new Error('agentsMdPath is required')`,
    `${RUNTIME}:createGlobalAgentsMdRuntime>canEdit:false typeof isEditable === 'function' : true`,
  ]),
  ...waive('reachable only with OPENCODE_SKIP_START or DEVRYAN_SKIP_OPENCODE_START set to true in the server\'s environment (isExternalOpenCode is false in a process that never found an external OpenCode): every arm gets the harness\'s one environment and no scenario sets it; the Rust candidate reads the same two variables (named limit)', [
    `${RUNTIME}:createGlobalAgentsMdRuntime>read:then if (!canEdit())`,
    `${RUNTIME}:createGlobalAgentsMdRuntime>save:then if (!canEdit())`,
    `${RUNTIME}:createGlobalAgentsMdRuntime>save:throw createHttpError(unavailableReason, 409)`,
  ]),
});

/** The errors a write call can meet in a state of the HOME (census `error` items). */
export const CENSUS_ERRORS = Object.freeze([]);
