// The scenarios of the image-assets group (BH15): POST /api/devryan/sessions/:sessionId/image-assets/prepare of
// packages/web/server/lib/image-assets/runtime.js, as feature-routes-runtime.js registers it, with the gen-2
// OpenCode client composed as application.js composes it and the OpenCode host and the native runtime scripted
// (image-assets-composition.mjs, scripted-stub.mjs).
//
// Every request past validation reads one message through the client (`sessions.message`): the native owner's
// web operation wrapper and then, in order, the message (`GET /api/session/:sid/message/:mid`), the session
// (`GET /api/session/:sid`) and, for an assistant or shell row, the message page
// (`GET /api/session/:sid/message?order=desc&limit=200`), each preceded by the wrapper. A read is a block of
// script entries per use (messageRead).
//
// The workspace is the session's location: `<HOME>/ws` of each arm (scripted answers are functions of the arm's
// roots), the temporary root `<HOME>/tmp` (each arm's TMPDIR, `environment`), and a folder outside both
// `<HOME>/outside`. Every path the group answers is under the arm's HOME, a supplied path (rule S). A source that
// names an absolute path is sent in a body made per arm (armBody, chunked). Grant tokens are the scenario's
// supplied UUIDs (kind token, equal on every arm): the composition's crypto answers them in order.
//
// Principal classes: as for the other groups. Managed principals need the Supabase-backed runtime the reference
// does not run (waived principal-unavailable); a remote request is refused by the edge.
import fs from 'node:fs';
import path from 'node:path';
import zlib from 'node:zlib';
import { RANDOM_UUIDS_VARIABLE } from '../image-assets-composition.mjs';
import { PRINCIPALS, armBody, defineScenario, jsonBody, rawBody, step } from '../scenario.mjs';

const principals = Object.fromEntries(['local-admin', 'managed-admin', 'managed-developer', 'remote-unauthenticated'].map((name) => [name, PRINCIPALS[name]]));
const JSON_TYPE = [['Content-Type', 'application/json']];
const CHUNKED_JSON = [...JSON_TYPE, ['Transfer-Encoding', 'chunked']];
const MANAGED_WAIVER = { outcome: 'inconclusive', checks: ['principal-unavailable'], reason: 'managed principals need the Supabase-backed runtime, which the reference group host does not run (design §6, pilot scope; inventory B12); for them the multi-user runtime owns the session (ownsSession)' };
const EDGE_WAIVER = { outcome: 'inconclusive', checks: ['edge-exchange'], reason: 'an edge exchange: the edge answers it before the group (design §2.1); it is compared reference against reference only, and no candidate is sent it' };
const TAIL_WAIVER = { outcome: 'inconclusive', checks: ['tail-exchange'], reason: 'a tail exchange: a method or spelling no route of the group takes, answered by what the server composes after the group (the group host\'s stand-in); compared reference against reference only, and no candidate is sent it' };

export const SESSION = 'ses_image1';
const ROUTE = '/api/devryan/sessions/:sessionId/image-assets/prepare';
const target = (session = SESSION) => `/api/devryan/sessions/${session}/image-assets/prepare`;
/** The UUIDs the composition's crypto.randomUUID() answers, in order (a grant takes one; tokens are them without dashes). */
export const UUIDS = Object.freeze(Array.from({ length: 12 }, (_, index) => `0b15a5e7-0000-4000-8000-${String(index + 1).padStart(12, '0')}`));

// ------------------------------------------------------------------ files
const PNG = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52, 0, 0, 0, 1]);
const JPEG = Buffer.from([0xff, 0xd8, 0xff, 0xe0, 0, 16, 0x4a, 0x46, 0x49, 0x46, 0]);
const GIF = Buffer.from('GIF89a\x01\x00\x01\x00\x00\x00\x00;', 'latin1');
const WEBP = Buffer.concat([Buffer.from('RIFF'), Buffer.from([26, 0, 0, 0]), Buffer.from('WEBPVP8 '), Buffer.alloc(8)]);
export const MAX_IMAGE_BYTES = 10 * 1024 * 1024;
const sized = (head, size) => { const bytes = Buffer.alloc(size, 0x2a); head.copy(bytes); return bytes; };

/** The arm's files: name under HOME → bytes, or { link } (a symbolic link's target), { dir: true }, { mode }. */
const FILES = {
  'ws/a.png': PNG,
  'ws/b.jpg': JPEG,
  'ws/c.gif': GIF,
  'ws/d.webp': WEBP,
  'ws/e.jpeg': JPEG,
  'ws/UPPER.PNG': PNG,
  'ws/space name.png': PNG,
  'ws/unicode-\u00e9.png': PNG,
  'ws/sub/f.png': PNG,
  'ws/..foo.png': PNG,
  'ws/mismatch.png': JPEG,
  'ws/gif-as.webp': GIF,
  'ws/bad.png': Buffer.from('not an image at all\n'),
  'ws/short.png': Buffer.from([0x89, 0x50, 0x4e]),
  'ws/empty.png': Buffer.alloc(0),
  'ws/riff.webp': Buffer.concat([Buffer.from('RIFF'), Buffer.alloc(4), Buffer.from('WAVE'), Buffer.alloc(8)]),
  'ws/dir.png': { dir: true },
  'ws/big.png': { size: MAX_IMAGE_BYTES + 1, head: PNG },
  'ws/exact.png': { size: MAX_IMAGE_BYTES, head: PNG },
  'ws/notes.txt': Buffer.from('notes\n'),
  'ws/link-in.png': { link: 'a.png' },
  'ws/link-out.png': { link: '../outside/x.png' },
  'ws/link-txt.png': { link: 'notes.txt' },
  'ws/dangling.png': { link: 'nowhere.png' },
  'ws/to-tmp.png': { link: '../tmp/gen.png' },
  'ws/unreadable.png': { bytes: PNG, mode: 0o000 },
  'wslink': { link: 'ws' },
  'ws/loop.png': { link: 'loop.png' },
  // A PNG signature broken at each of its first seven bytes, a JPEG one at its second, and a GIF87a.
  ...Object.fromEntries([1, 2, 3, 4, 5, 6, 7].map((at) => [`ws/sig-${at}.png`, Buffer.from(PNG.map((byte, index) => (index === at ? 0x21 : byte)))])),
  'ws/sig-jpeg.jpg': Buffer.from([0xff, 0x21, 0xff, 0xe0, 0, 16, 0, 0, 0, 0, 0, 0]),
  'ws/old.gif': Buffer.from('GIF87a\x01\x00\x01\x00\x00\x00\x00;', 'latin1'),
  'tmp/gen.png': PNG,
  'tmp/gen2.webp': WEBP,
  'tmp/gen3.png': PNG,
  'tmp/gen4.png': PNG,
  'tmp/failed.gif': GIF,
  'tmp/esc.png': { link: '../outside/x.png' },
  'tmp/text.png': Buffer.from('plain text\n'),
  'outside/x.png': PNG,
};
/**
 * FILES without the two 10 MiB images: the scenarios that never read them (the driver snapshots and hashes every
 * tracked file at each step, and 20 MiB of it per arm and step only slows them down).
 */
const SMALL_FILES = Object.fromEntries(Object.entries(FILES).filter(([name]) => name !== 'ws/big.png' && name !== 'ws/exact.png'));
/** Writes FILES under `home` (folders first; modes last). */
export function seedFiles(home, files = FILES) {
  const later = [];
  for (const [name, spec] of Object.entries(files)) {
    const file = path.join(home, ...name.split('/'));
    fs.mkdirSync(path.dirname(file), { recursive: true });
    if (Buffer.isBuffer(spec)) fs.writeFileSync(file, spec);
    else if (spec.dir) fs.mkdirSync(file, { recursive: true });
    else if (spec.link) fs.symlinkSync(spec.link, file);
    else if (spec.size) fs.writeFileSync(file, sized(spec.head, spec.size));
    else if (spec.bytes) { fs.writeFileSync(file, spec.bytes); later.push([file, spec.mode]); }
  }
  for (const [file, mode] of later) fs.chmodSync(file, mode);
}
const ws = (home) => path.join(home, 'ws');
const tmp = (home, name = '') => path.join(home, 'tmp', name);

// ------------------------------------------------------------------ OpenCode 2 records
const TIME = 1_700_000_000_000;
const OK = (data) => ({ status: 200, headers: JSON_TYPE, body: data });
const VALUE = (value) => ({ status: 200, headers: JSON_TYPE, body: value === undefined ? {} : { value } });
const REFUSED = (status, message, fields) => ({ status, headers: JSON_TYPE, body: { error: { message, fields } } });
const HOST_FAILED = { status: 500, headers: JSON_TYPE, body: { name: 'UnknownError', data: { message: 'harness: the host failed' } } };
const NOT_FOUND = { status: 404, headers: JSON_TYPE, body: { name: 'NotFoundError', data: { message: 'harness: no such record' } } };

/** The session (its location is the arm's workspace, or `directory` given, or none). */
const sessionRow = ({ directory } = {}) => ({ home }) => ({ data: {
  id: SESSION, projectID: 'prj_images', title: 'Images', time: { created: TIME, updated: TIME + 1 }, agent: 'build', model: { providerID: 'harness', id: 'model' },
  ...(directory === null ? {} : { location: { directory: directory === undefined ? ws(home) : typeof directory === 'function' ? directory(home) : directory } }),
} });

/** The markdown of the rich assistant message: references of every kind, and some that must not count. */
const markdown = (home) => [
  'Images:',
  '![a](a.png) ![b](b.jpg "title") ![c](<c.gif>) [d](d.webp) ![upper](UPPER.PNG)',
  '![space](<space name.png>) ![u](unicode-%C3%A9.png) ![f](sub/f.png) ![q](a.png?x=1)',
  '![e][ref-e] ![Ref  E] ![link-in](link-in.png) ![out](link-out.png) ![txt](link-txt.png)',
  '![m](mismatch.png) ![g](gif-as.webp) ![bad](bad.png) ![s](short.png) ![z](empty.png) ![r](riff.webp)',
  '![dir](dir.png) ![big](big.png) ![exact](exact.png) ![gone](dangling.png) ![missing](missing.png)',
  '![locked](unreadable.png) ![trav](sub/../a.png) ![dots](..foo.png) ![t](to-tmp.png)',
  '![loop](loop.png) ![1](sig-1.png) ![2](sig-2.png) ![3](sig-3.png) ![4](sig-4.png) ![5](sig-5.png) ![6](sig-6.png) ![7](sig-7.png) ![j](sig-jpeg.jpg) ![o](old.gif)',
  '![remote](https://example.com/x.png) ![data](data:image/png;base64,iVBORw0KGgo=)',
  `![abs](${ws(home)}/a.png) ![tmp text](${tmp(home, 'gen3.png')}) ![file](file://${ws(home)}/c.gif)`,
  // A tool's output named in the text too: the tool's authorization wins (the temporary root is allowed).
  `![generated](${tmp(home, 'gen.png')})`,
  `![raw](/api/fs/raw?path=${encodeURIComponent(path.join(ws(home), 'd.webp'))})`,
  '',
  '```',
  '![fenced](in-code.png)',
  '```',
  'and `![inline](inline.png)` too.',
  '',
  '[ref-e]: e.jpeg',
  '[ref e]: b.jpg',
].join('\n');

/** A v2 tool item. */
const tool = (id, name, status, metadata, extra = {}) => ({ type: 'tool', id, name, state: { status, input: {}, ...(metadata === undefined ? {} : { metadata }), ...(status === 'error' ? { error: { message: 'failed' } } : {}) }, time: { created: TIME + 10, ...(status === 'running' ? {} : { completed: TIME + 11 }) }, ...extra });

/** The rows of the conversation in seq order: a user turn, the rich assistant, and the other kinds of message. */
const rows = ({ home }) => [
  { id: 'msg_u1', type: 'user', text: 'Draw something', time: { created: TIME + 1 } },
  { id: 'msg_a1', type: 'assistant', agent: 'build', model: { providerID: 'harness', id: 'model' }, finish: 'stop', time: { created: TIME + 2, completed: TIME + 20 },
    content: [
      { type: 'text', text: markdown(home) },
      tool('call_gen', 'image_generation', 'completed', { out: `  ${tmp(home, 'gen.png')}  ` }),
      tool('call_gen2', 'other', 'completed', { out: tmp(home, 'gen2.webp'), mimeType: 'IMAGE/webp' }),
      tool('call_plain', 'other', 'completed', { out: tmp(home, 'text.png') }),
      tool('call_running', 'imagegen', 'running', { out: tmp(home, 'gen3.png') }),
      tool('call_failed', 'Image Gen', 'error', { out: tmp(home, 'failed.gif') }),
      tool('call_esc', 'gpt-imagegen', 'completed', { out: tmp(home, 'esc.png') }),
      tool('call_ws', 'other', 'completed', { out: 'to-tmp.png', contentType: 'image/png' }),
      tool('call_list', 'other', 'completed', [{ out: tmp(home, 'gen2.webp') }]),
      tool('call_streaming', 'imagegen', 'streaming', { out: tmp(home, 'gen2.webp') }),
      // Finished with no start time (its end alone decides), and failed with no metadata.
      tool('call_nostart', 'imagegen', 'completed', { out: tmp(home, 'gen4.png') }, { time: { completed: TIME + 11 } }),
      tool('call_bare', 'image_gen', 'error', undefined),
      { type: 'text', text: '' },
    ] },
  { id: 'msg_u2', type: 'user', text: 'Again', time: { created: TIME + 30 } },
  { id: 'msg_inc', type: 'assistant', agent: 'build', model: { providerID: 'harness', id: 'model' }, time: { created: TIME + 31 }, content: [{ type: 'text', text: '![a](a.png)' }] },
  { id: 'msg_u3', type: 'user', text: 'Run it', time: { created: TIME + 40 } },
  { id: 'msg_sh', type: 'shell', shellID: 'sh_1', command: 'ls', status: 'exited', exit: 0, output: { output: '![a](a.png)' }, time: { created: TIME + 41, completed: TIME + 42 } },
  { id: 'msg_c1', type: 'compaction', status: 'completed', reason: 'auto', summary: 'Summary with ![a](a.png) and ![b](b.jpg)', time: { created: TIME + 50 } },
  { id: 'msg_c2', type: 'compaction', status: 'running', reason: 'manual', summary: '![a](a.png)', time: { created: TIME + 60 } },
  { id: 'msg_z0', type: 'assistant', agent: 'build', model: { providerID: 'harness', id: 'model' }, time: { created: TIME + 70, completed: 0 }, content: [{ type: 'text', text: '![a](a.png)' }] },
];
const rowOf = (id) => (roots) => rows(roots).find((row) => row.id === id) ?? { id, type: 'assistant', time: { created: TIME, completed: TIME + 1 }, content: [] };

/**
 * The script of one message read in `step`: `message` the row id the host answers (or `answers` overrides),
 * `page` whether the message page follows (an assistant or shell row). `fail` cuts the read short:
 * `{ at: 'message' | 'session' | 'page' | 'web-operation', answer }`.
 */
export function messageRead(stepId, message, { page = true, fail = null, session = sessionRow(), messagePath = message } = {}) {
  const opencode = [];
  const native = [];
  const o = (p, query, answer) => opencode.push({ step: stepId, method: 'GET', path: p, query, answer });
  const n = (answer) => native.push({ step: stepId, method: 'POST', path: '/withNativeWebOperation', query: null, answer });
  const stop = (at) => fail?.at === at;
  if (stop('web-operation')) { n(fail.answer); return { opencode, native }; }
  n(VALUE());
  if (stop('message')) { o(`/api/session/${SESSION}/message/${messagePath}`, null, fail.answer); return { opencode, native }; }
  o(`/api/session/${SESSION}/message/${messagePath}`, null, { status: 200, headers: JSON_TYPE, body: (roots) => ({ data: rowOf(message)(roots) }) });
  n(VALUE());
  if (stop('session')) { o(`/api/session/${SESSION}`, null, fail.answer); return { opencode, native }; }
  o(`/api/session/${SESSION}`, null, { status: 200, headers: JSON_TYPE, body: session });
  if (!page) return { opencode, native };
  n(VALUE());
  o(`/api/session/${SESSION}/message`, [['order', 'desc'], ['limit', '200']], stop('page') ? fail.answer : { status: 200, headers: JSON_TYPE, body: (roots) => ({ data: [...rows(roots)].reverse() }) });
  return { opencode, native };
}
const scriptOf = (reads) => ({ opencode: reads.flatMap((read) => read.opencode), native: reads.flatMap((read) => read.native) });

const post = (body, { principal = 'local-admin', session = SESSION, headers = JSON_TYPE } = {}) => ({ method: 'POST', target: target(session), headers, body: jsonBody(body), principal });
/** A request whose sources name the arm's own paths: `sources(home)` → the list (sent chunked, made per arm). */
const postArm = (messageId, sources) => ({ method: 'POST', target: target(), headers: CHUNKED_JSON, body: armBody(({ home }) => JSON.stringify({ messageId, sources: sources(home) })), principal: 'local-admin' });
const environment = ({ home }) => ({ TMPDIR: path.join(home, 'tmp'), [RANDOM_UUIDS_VARIABLE]: UUIDS.join(',') });
const supplyTokens = (v) => { UUIDS.forEach((uuid, index) => v.token(`grant-${index + 1}`, uuid.replaceAll('-', ''))); };

// ------------------------------------------------------------------ scenarios
/** Validation, the message's states, the client's refusals, principals. */
export const MESSAGES = defineScenario({
  id: 'image-assets.messages', group: 'image-assets',
  description: 'the request checks (message id, sources, their count, type and length), the message the host answers (missing, failing, a user turn, incomplete, a shell, a compaction summary, an id the route policy refuses, a wrapper refusal with and without a status), managed principals and edge-answered requests',
  principals,
  environment,
  fixture: (_root, v, { home }) => { supplyTokens(v); seedFiles(home, SMALL_FILES); },
  steps: () => [
    step.exchange('no-message-id', post({ sources: ['a.png'] })),
    step.exchange('message-id-number', post({ messageId: 5, sources: ['a.png'] })),
    step.exchange('message-id-blank', post({ messageId: ' \t', sources: ['a.png'] })),
    step.exchange('no-sources', post({ messageId: 'msg_a1' })),
    step.exchange('sources-object', post({ messageId: 'msg_a1', sources: { 0: 'a.png' } })),
    step.exchange('sources-empty', post({ messageId: 'msg_a1', sources: [] })),
    step.exchange('sources-thirteen', post({ messageId: 'msg_a1', sources: Array.from({ length: 13 }, () => 'a.png') })),
    step.exchange('sources-twelve', post({ messageId: 'msg_a1', sources: Array.from({ length: 12 }, () => 'a.png') })),
    step.exchange('source-number', post({ messageId: 'msg_a1', sources: ['a.png', 7] })),
    step.exchange('source-blank', post({ messageId: 'msg_a1', sources: ['a.png', ' \n '] })),
    step.exchange('source-too-long', post({ messageId: 'msg_a1', sources: [`${'x'.repeat(8189)}.png`] })),
    step.exchange('source-at-limit', post({ messageId: 'msg_a1', sources: [`${'x'.repeat(8188)}.png`] })),
    step.exchange('body-array', post(['msg_a1'])),
    step.exchange('session-id-blank', post({ messageId: 'msg_a1', sources: ['a.png'] }, { session: '%20' })),
    step.exchange('ids-trimmed', post({ messageId: '  msg_a1\n', sources: ['a.png'] }, { session: '%20ses_image1%09' })),
    step.exchange('message-missing', post({ messageId: 'msg_none', sources: ['a.png'] })),
    step.exchange('message-host-500', post({ messageId: 'msg_a1', sources: ['a.png'] })),
    step.exchange('session-missing', post({ messageId: 'msg_a1', sources: ['a.png'] })),
    step.exchange('session-host-500', post({ messageId: 'msg_a1', sources: ['a.png'] })),
    step.exchange('page-host-500', post({ messageId: 'msg_a1', sources: ['a.png'] })),
    step.exchange('page-not-a-page', post({ messageId: 'msg_a1', sources: ['a.png'] })),
    step.exchange('message-not-in-page', post({ messageId: 'msg_zz', sources: ['a.png'] })),
    step.exchange('user-message', post({ messageId: 'msg_u1', sources: ['a.png'] })),
    step.exchange('incomplete', post({ messageId: 'msg_inc', sources: ['a.png'] })),
    step.exchange('completed-zero', post({ messageId: 'msg_z0', sources: ['a.png'] })),
    step.exchange('shell', post({ messageId: 'msg_sh', sources: ['a.png'] })),
    step.exchange('compaction-summary', post({ messageId: 'msg_c1:summary', sources: ['a.png', 'b.jpg', 'c.gif'] })),
    step.exchange('compaction-running', post({ messageId: 'msg_c2:summary', sources: ['a.png'] })),
    step.exchange('compaction-user', post({ messageId: 'msg_c1', sources: ['a.png'] })),
    step.exchange('no-workspace', post({ messageId: 'msg_a1', sources: ['a.png', 'https://example.com/x.png', 'sub/../a.png'] })),
    step.exchange('blank-workspace', post({ messageId: 'msg_a1', sources: ['a.png'] })),
    step.exchange('relative-workspace', post({ messageId: 'msg_a1', sources: ['a.png'] })),
    step.exchange('message-id-not-msg', post({ messageId: 'abc', sources: ['a.png'] })),
    step.exchange('session-id-not-ses', post({ messageId: 'msg_a1', sources: ['a.png'] }, { session: 'other' })),
    step.exchange('message-id-slash', post({ messageId: 'msg_a/b', sources: ['a.png'] })),
    step.exchange('message-id-backslash', post({ messageId: 'msg_a\\b', sources: ['a.png'] })),
    step.exchange('message-id-control', post({ messageId: 'msg_a\u0001', sources: ['a.png'] })),
    step.exchange('message-id-long', post({ messageId: `msg_${'m'.repeat(9000)}`, sources: ['a.png'] })),
    step.exchange('message-id-surrogate', { ...post({}), body: rawBody('{"messageId":"msg_\\ud800","sources":["a.png"]}') }),
    // A message id `.`: the route policy drops a `.` segment, so the client asks for the message list (no query).
    step.exchange('message-id-dot', post({ messageId: '.', sources: ['a.png'] })),
    step.exchange('message-id-unicode', post({ messageId: 'msg_\u00e9 x', sources: ['a.png'] })),
    step.exchange('wrapper-refused-status', post({ messageId: 'msg_a1', sources: ['a.png'] })),
    step.exchange('wrapper-refused-plain', post({ messageId: 'msg_a1', sources: ['a.png'] })),
    step.exchange('managed-admin', post({ messageId: 'msg_a1', sources: ['a.png'] }, { principal: 'managed-admin' })),
    step.exchange('managed-developer', post({ messageId: 'msg_a1', sources: ['a.png'] }, { principal: 'managed-developer' })),
    step.exchange('remote', { ...post({ messageId: 'msg_a1', sources: ['a.png'] }, { principal: 'remote-unauthenticated' }), edge: true }),
  ],
  scripted: () => scriptOf([
    messageRead('sources-empty', 'msg_a1'),
    messageRead('sources-twelve', 'msg_a1'),
    messageRead('source-at-limit', 'msg_a1'),
    messageRead('ids-trimmed', 'msg_a1'),
    messageRead('message-missing', 'msg_none', { fail: { at: 'message', answer: NOT_FOUND } }),
    messageRead('message-host-500', 'msg_a1', { fail: { at: 'message', answer: HOST_FAILED } }),
    messageRead('session-missing', 'msg_a1', { fail: { at: 'session', answer: NOT_FOUND } }),
    messageRead('session-host-500', 'msg_a1', { fail: { at: 'session', answer: HOST_FAILED } }),
    messageRead('page-host-500', 'msg_a1', { fail: { at: 'page', answer: HOST_FAILED } }),
    messageRead('page-not-a-page', 'msg_a1', { fail: { at: 'page', answer: OK({ data: 'rows' }) } }),
    // The host answers an assistant row the message page does not hold: the record asked for is not found.
    messageRead('message-not-in-page', 'msg_zz'),
    messageRead('user-message', 'msg_u1', { page: false }),
    messageRead('incomplete', 'msg_inc'),
    messageRead('completed-zero', 'msg_z0'),
    messageRead('shell', 'msg_sh'),
    messageRead('compaction-summary', 'msg_c1', { page: false, messagePath: 'msg_c1' }),
    messageRead('compaction-running', 'msg_c2', { page: false, messagePath: 'msg_c2' }),
    messageRead('compaction-user', 'msg_c1', { page: false }),
    messageRead('no-workspace', 'msg_a1', { session: sessionRow({ directory: null }) }),
    messageRead('blank-workspace', 'msg_a1', { session: sessionRow({ directory: '  ' }) }),
    messageRead('relative-workspace', 'msg_a1', { session: sessionRow({ directory: 'relative/ws' }) }),
    // The list answers the message read; the session read follows; the projection finds no record `.` (404).
    { opencode: [
      { step: 'message-id-dot', method: 'GET', path: `/api/session/${SESSION}/message`, query: null, answer: { status: 200, headers: JSON_TYPE, body: (roots) => ({ data: rows(roots) }) } },
      { step: 'message-id-dot', method: 'GET', path: `/api/session/${SESSION}`, query: null, answer: { status: 200, headers: JSON_TYPE, body: sessionRow() } },
    ], native: [0, 1].map(() => ({ step: 'message-id-dot', method: 'POST', path: '/withNativeWebOperation', query: null, answer: VALUE() })) },
    messageRead('message-id-unicode', 'msg_a1', { fail: { at: 'message', answer: NOT_FOUND }, messagePath: 'msg_%C3%A9%20x' }),
    messageRead('wrapper-refused-status', 'msg_a1', { fail: { at: 'web-operation', answer: REFUSED(503, 'native_controller_replacing', { code: 'native_controller_replacing', statusCode: 503 }) } }),
    messageRead('wrapper-refused-plain', 'msg_a1', { fail: { at: 'web-operation', answer: REFUSED(503, 'harness: refused without a status', { code: 'harness_refused' }) } }),
  ]),
  waivers: { 'managed-admin': MANAGED_WAIVER, 'managed-developer': MANAGED_WAIVER, remote: EDGE_WAIVER },
});

const RELATIVE = [
  ['ready', ['a.png', 'b.jpg', 'c.gif', 'd.webp', 'UPPER.PNG', 'space name.png', 'unicode-%C3%A9.png', 'sub/f.png', 'a.png?x=1', 'link-in.png', 'exact.png', 'sub\\f.png']],
  ['refs', ['e.jpeg', 'b.jpg', 'unicode-\u00e9.png', ' a.png ', '<a.png>', 'a.png#frag', 'A.PNG', 'missing.png', 'in-code.png', 'inline.png', 'notes.txt', 'unref.png']],
  ['refused', ['mismatch.png', 'gif-as.webp', 'bad.png', 'short.png', 'empty.png', 'riff.webp', 'dir.png', 'big.png', 'dangling.png', 'unreadable.png', 'link-txt.png', 'link-out.png']],
  ['signatures', ['loop.png', 'sig-1.png', 'sig-2.png', 'sig-3.png', 'sig-4.png', 'sig-5.png', 'sig-6.png', 'sig-7.png', 'sig-jpeg.jpg', 'old.gif']],
  ['paths', ['sub/../a.png', '..foo.png', 'to-tmp.png', 'https://example.com/x.png', 'HTTPS://EXAMPLE.COM:443/x.png#top', '//example.com/x.png', 'data:image/png;base64,iVBORw0KGgo=', 'DATA:image/png,x', 'mailto:a.png', 'C:\\a.png', '%E0%A4%A.png', '\\\\example.com\\x.png']],
];
const ABSOLUTE = [
  ['absolute', (home) => [`${ws(home)}/a.png`, `${ws(home)}//sub/./f.png`, `file://${ws(home)}/c.gif`, `/api/fs/raw?path=${encodeURIComponent(path.join(ws(home), 'd.webp'))}`, `/api/fs/raw?path=${encodeURIComponent(path.join(ws(home), 'd.webp'))}&x=1`, `${ws(home)}/b.jpg`, path.join(home, 'outside', 'x.png')]],
  ['temporary', (home) => [tmp(home, 'gen.png'), tmp(home, 'gen2.webp'), tmp(home, 'text.png'), tmp(home, 'gen3.png'), tmp(home, 'failed.gif'), tmp(home, 'esc.png'), `${tmp(home, 'gen.png')}?again=1`, tmp(home, 'gen.png'), tmp(home, 'gen4.png')]],
];

/** Every kind of source against the rich assistant message: ready answers (workspace and temporary grants) and each refusal. */
export const SOURCES = defineScenario({
  id: 'image-assets.sources', group: 'image-assets',
  description: 'the sources of one assistant message: images in the workspace (each format, spellings, links), tool outputs in the temporary root (grants), and every refusal: unreferenced, unsupported, remote, traversal, outside, link escapes, missing, not a file, too large, bad signature, mismatched type, unreadable',
  principals,
  environment,
  fixture: (_root, v, { home }) => { supplyTokens(v); seedFiles(home); },
  steps: () => [
    ...RELATIVE.map(([id, sources]) => step.exchange(id, post({ messageId: 'msg_a1', sources }))),
    ...ABSOLUTE.map(([id, sources]) => step.exchange(id, postArm('msg_a1', sources))),
    // The session's directory a link to the workspace: the answer's directory is the workspace's real path.
    step.exchange('linked-workspace', post({ messageId: 'msg_a1', sources: ['a.png', 'link-in.png'] })),
    step.restart('restart'),
    step.exchange('after-restart', postArm('msg_a1', (home) => [tmp(home, 'gen.png'), 'a.png'])),
  ],
  scripted: () => scriptOf([...[...RELATIVE, ...ABSOLUTE, ['after-restart']].map(([id]) => messageRead(id, 'msg_a1')), messageRead('linked-workspace', 'msg_a1', { session: sessionRow({ directory: (home) => path.join(home, 'wslink') }) })]),
});

/**
 * The request forms of the census (coverage-census.mjs FORMS): routing spellings, body types, charsets and
 * encodings. A form the group takes reads the message once; one it refuses before reading reads nothing.
 */
function formSteps() {
  const steps = [];
  const reads = [];
  const BODY = { messageId: 'msg_a1', sources: ['a.png'] };
  const text = JSON.stringify(BODY);
  const add = (id, spec, { read = 0, edge = false, tail = false } = {}) => { steps.push(step.exchange(id, { ...spec, ...(edge ? { edge: true } : {}), ...(tail ? { tail: true } : {}) })); if (read) reads.push(id); };
  const raw = (bytes, headers = JSON_TYPE, at = target()) => ({ method: 'POST', target: at, headers, body: rawBody(bytes), principal: 'local-admin' });
  add('trailing-slash', raw(text, JSON_TYPE, `${target()}/`), { read: 1 });
  add('letter-case', raw(text, JSON_TYPE, `/API/DEVRYAN/SESSIONS/${SESSION}/IMAGE-ASSETS/PREPARE`), { read: 1 });
  // A body the route's own JSON parser refuses (malformed, a primitive, another charset, an unknown encoding, over
  // 64 KiB) goes to next(err) and Express's finalhandler, whose page prints the error's stack: composition text no
  // candidate can be held to, so those forms are sent on the spelling the shared JSON parser takes (the path in
  // capitals), whose refusals the edge answers (README: the named limit of BH15).
  const UPPER = `/API/DEVRYAN/SESSIONS/${SESSION}/IMAGE-ASSETS/PREPARE`;
  add('letter-case-malformed-json', raw('{"messageId":', JSON_TYPE, UPPER), { edge: true });
  add('letter-case-json-primitive', raw('"text"', JSON_TYPE, UPPER), { edge: true });
  add('letter-case-charset-other', raw(text, [['Content-Type', 'application/json; charset=latin1']], UPPER), { edge: true });
  add('letter-case-encoding-unsupported', raw(Buffer.from(text), [...JSON_TYPE, ['Content-Encoding', 'x-harness']], UPPER), { edge: true });
  add('letter-case-not-json', raw(text, [['Content-Type', 'text/plain']], UPPER));
  add('param-percent-encoded', raw(text, JSON_TYPE, target('ses%5Fimage1')), { read: 1 });
  add('param-percent-slash', raw(text, JSON_TYPE, target('ses%2Fimage1')));
  add('param-percent-malformed', raw(text, JSON_TYPE, target('ses%ZZimage1')), { edge: true });
  add('literal-encoded', raw(text, JSON_TYPE, `/api/devryan/sessions/${SESSION}/image-assets/pr%65pare`), { tail: true });
  add('empty-segment', raw(text, JSON_TYPE, `/${target()}`), { tail: true });
  add('query', raw(text, JSON_TYPE, `${target()}?messageId=msg_x`), { read: 1 });
  add('json-array', raw('[1,2]'));
  add('json-duplicate-key', raw(`{"messageId":"msg_x",${text.slice(1)}`), { read: 1 });
  add('json-lone-surrogate', raw(`${text.slice(0, -1)},"note":"\\ud800"}`), { read: 1 });
  add('json-big-integer', raw(`${text.slice(0, -1)},"n":17000000000000000000}`), { read: 1 });
  add('json-not-utf8', raw(Buffer.concat([Buffer.from(`${text.slice(0, -1)},"note":"`), Buffer.from([0xff, 0xfe]), Buffer.from('"}')])), { read: 1 });
  add('json-bom', raw(Buffer.concat([Buffer.from([0xef, 0xbb, 0xbf]), Buffer.from(text)])), { read: 1 });
  add('json-empty', raw(''));
  add('json-charset-utf8', raw(text, [['Content-Type', 'application/json; charset=utf-8']]), { read: 1 });
  add('json-plus-type', raw(text, [['Content-Type', 'application/merge-patch+json']]));
  add('not-json-type', raw(text, [['Content-Type', 'text/plain']]));
  add('no-content-type', raw(text, []));
  add('urlencoded', raw('messageId=msg_a1&sources%5B%5D=a.png&sources%5B%5D=b.jpg', [['Content-Type', 'application/x-www-form-urlencoded']]), { read: 1 });
  add('urlencoded-indexed', raw('messageId=msg_a1&sources[1]=b.jpg&sources[0]=a.png', [['Content-Type', 'application/x-www-form-urlencoded']]), { read: 1 });
  add('urlencoded-letter-case', raw('messageId=msg_a1&sources[]=a.png', [['Content-Type', 'application/x-www-form-urlencoded']], `/API/DEVRYAN/SESSIONS/${SESSION}/IMAGE-ASSETS/PREPARE`), { read: 1 });
  add('body-at-route-limit', raw(JSON.stringify({ ...BODY, pad: 'p'.repeat(64 * 1024 - text.length - 9) })), { read: 1 });
  add('letter-case-over-route-limit', raw(JSON.stringify({ ...BODY, pad: 'p'.repeat(64 * 1024) }), JSON_TYPE, `/API/DEVRYAN/SESSIONS/${SESSION}/IMAGE-ASSETS/PREPARE`), { read: 1 });
  add('conditional-on-write', raw(text, [...JSON_TYPE, ['If-None-Match', 'W/"harness-stale"']]), { read: 1 });
  for (const [encoding, pack] of [['gzip', zlib.gzipSync], ['deflate', zlib.deflateSync], ['br', zlib.brotliCompressSync]]) add(`encoding-${encoding}`, raw(pack(Buffer.from(text)), [...JSON_TYPE, ['Content-Encoding', encoding]]), { read: 1 });
  add('chunked', raw(Buffer.from(`${Buffer.byteLength(text).toString(16)}\r\n${text}\r\n0\r\n\r\n`), [...JSON_TYPE, ['Transfer-Encoding', 'chunked']]), { read: 1 });
  for (const method of ['GET', 'PUT', 'DELETE', 'OPTIONS', 'PATCH']) add(`method-${method.toLowerCase()}`, { method, target: target(), headers: method === 'GET' || method === 'DELETE' || method === 'OPTIONS' ? [] : JSON_TYPE, body: method === 'GET' || method === 'DELETE' || method === 'OPTIONS' ? null : rawBody(text), principal: 'local-admin' }, { tail: true });
  add('head', { method: 'HEAD', target: target(), principal: 'local-admin' }, { tail: true });
  return { steps, reads, open: [...steps.filter((entry) => entry.request.edge).map((entry) => [entry.id, entry.request.tail ? TAIL_WAIVER : EDGE_WAIVER])] };
}
const FORMS = formSteps();
export const REQUEST_FORMS = defineScenario({
  id: 'image-assets.request-forms', group: 'image-assets',
  description: 'every request form of the census on the route: spellings, percent escapes, the route\'s own 64 KiB JSON parser against the shared one, body types, charsets, encodings and chunked coding, refused or read once',
  principals,
  environment,
  fixture: (_root, v, { home }) => { supplyTokens(v); seedFiles(home, SMALL_FILES); },
  steps: () => formSteps().steps,
  scripted: () => scriptOf(FORMS.reads.map((id) => messageRead(id, 'msg_a1'))),
  waivers: Object.fromEntries(FORMS.open),
});

/** The temporary root missing (TMPDIR names no folder): its real path falls back to the lexical one. */
export const NO_TEMPORARY_ROOT = defineScenario({
  id: 'image-assets.no-temporary-root', group: 'image-assets',
  description: 'a TMPDIR that names no folder: the runtime resolves the temporary root lexically and still prepares a workspace image and refuses a tool output outside the workspace',
  principals,
  environment: ({ home }) => ({ TMPDIR: path.join(home, 'no-tmp'), [RANDOM_UUIDS_VARIABLE]: UUIDS.join(',') }),
  fixture: (_root, v, { home }) => { supplyTokens(v); seedFiles(home, SMALL_FILES); },
  steps: () => [step.exchange('prepare', postArm('msg_a1', (home) => ['a.png', tmp(home, 'gen.png')]))],
  scripted: () => scriptOf([messageRead('prepare', 'msg_a1')]),
});

export const SCENARIOS = Object.freeze([MESSAGES, SOURCES, REQUEST_FORMS, NO_TEMPORARY_ROOT]);

/** The census waivers (coverage-census.mjs): items of the group no scenario can exercise, each with why. */
const RUNTIME = 'runtime.js';
const waive = (reason, ids) => Object.fromEntries(ids.map((id) => [id, { reason }]));
export const CENSUS_WAIVERS = Object.freeze({
  ...Object.fromEntries(['managed-admin', 'managed-developer'].map((principalClass) => [`principal ${principalClass} POST ${ROUTE}`, { reason: MANAGED_WAIVER.reason }])),
  [`form body-over-limit POST ${ROUTE}`]: { reason: 'not sent: on the spelling the shared parser takes the limit is 50 MiB, and a body over it on three arms at once holds about a gigabyte of recordings on a 16 GiB machine (BH10 memory budget, as for plans); the route\'s own 64 KiB limit answers through Express\'s finalhandler, whose page prints the error\'s stack (composition text no candidate is held to: the named limit of BH15)' },
  ...waive('unreachable through the gen-2 client: its projection (v2/projection/tools.js toV1ToolPart) drops a tool item whose name is not a string or whose state is not a record, and gives every part it keeps a state record with a string status', [
    `${RUNTIME}:normalizeToolName:false typeof value === 'string' : ''`,
    `${RUNTIME}:isFinalizedToolPart:false part?.state && typeof part.state === 'object' : {}`,
    `${RUNTIME}:isFinalizedToolPart:decides part?.state (operand 1 of && chain part?.state && typeof part.state === 'object')`,
    `${RUNTIME}:isFinalizedToolPart:false typeof state.status === 'string' : ''`,
  ]),
  ...waive('unreachable through the gen-2 client: the projection gives a tool part a metadata record or none (toV1ToolState: isRecord(state.metadata)), never another truthy value', [
    `${RUNTIME}:readToolOutput:decides typeof part.state.metadata === 'object' (operand 2 of && chain part.state?.metadata && typeof part.state.metadat…~28b93030)`,
  ]),
  ...waive('unreachable through the gen-2 client: a projected record always carries a parts array', [
    `${RUNTIME}:extractAuthorizedAssistantImageSources:false Array.isArray(message?.parts) : []`,
    `${RUNTIME}:extractAuthorizedAssistantImageSources:false Array.isArray(message?.parts) : []#2`,
  ]),
  ...waive('unreachable on the judged principal: local-admin has a string id and scope; an unauthenticated request is answered by the edge, and managed principals need the Supabase-backed runtime (design §6)', [
    `${RUNTIME}:principalKey:false typeof principal?.id === 'string' : ''`,
    `${RUNTIME}:principalKey:false typeof principal?.scope === 'string' : ''`,
    `${RUNTIME}:principalKey:false id : null`,
    `${RUNTIME}:principalKey:reached 'unknown' (operand 2 of || chain scope || 'unknown')`,
    `${RUNTIME}:createImageAssetGrantStore>grant:then if (!owner)`,
    `${RUNTIME}:createImageAssetGrantStore>grant:throw new Error('Authenticated principal is required')`,
  ]),
  ...waive('not reached on this route: the grant store is read back only by the fs routes (authorizeAssetGrant), outside the group; its pruning needs grants older than the five-minute TTL, or more than 256 grants or 128 KiB of grant metadata in one process, and one grant\'s metadata (two ids, a path and a principal) cannot reach 128 KiB through a 64 KiB request', [
    `${RUNTIME}:createImageAssetGrantStore>remove:function remove`,
    `${RUNTIME}:createImageAssetGrantStore>remove:then if (!record)`,
    `${RUNTIME}:createImageAssetGrantStore>remove:else if (!record) (no else)`,
    `${RUNTIME}:createImageAssetGrantStore>prune:then if (record.expiresAt <= currentTime)`,
    `${RUNTIME}:createImageAssetGrantStore>prune:loop while (grants.size > maxEntries || totalMetadataB…~1c7254c6 body`,
    `${RUNTIME}:createImageAssetGrantStore>prune:decides grants.size > maxEntries (operand 1 of || chain grants.size > maxEntries || totalMetadataBytes > …~9b47f095)`,
    `${RUNTIME}:createImageAssetGrantStore>prune:then if (!oldestToken)`,
    `${RUNTIME}:createImageAssetGrantStore>prune:else if (!oldestToken) (no else)`,
    `${RUNTIME}:createImageAssetGrantStore>grant:then if (record.metadataBytes > maxMetadataBytes)`,
    `${RUNTIME}:createImageAssetGrantStore>grant:throw new Error('Image asset grant metadata is too large')`,
    `${RUNTIME}:createImageAssetGrantStore>authorize:function authorize`,
    `${RUNTIME}:createImageAssetGrantStore>authorize:then if (!record || !owner || record.owner !== owner || record.canonicalPath !…~bd54a095)`,
    `${RUNTIME}:createImageAssetGrantStore>authorize:else if (!record || !owner || record.owner !== owner || record.canonicalPath !…~bd54a095) (no else)`,
    `${RUNTIME}:createImageAssetGrantStore>authorize:decides !record (operand 1 of || chain !record || !owner || record.owner !== owner || re…~bd54a095)`,
    `${RUNTIME}:createImageAssetGrantStore>authorize:decides !owner (operand 2 of || chain !record || !owner || record.owner !== owner || re…~bd54a095)`,
    `${RUNTIME}:createImageAssetGrantStore>authorize:decides record.owner !== owner (operand 3 of || chain !record || !owner || record.owner !== owner || re…~bd54a095)`,
    `${RUNTIME}:createImageAssetGrantStore>authorize:reached record.canonicalPath !== canonicalPath (operand 4 of || chain !record || !owner || record.owner !== owner || re…~bd54a095)`,
    `${RUNTIME}:createImageAssetGrantStore>authorize:then if (record.expiresAt <= now())`,
    `${RUNTIME}:createImageAssetGrantStore>authorize:else if (record.expiresAt <= now()) (no else)`,
    `${RUNTIME}:createImageAssetGrantStore>getStatus:function getStatus`,
    `${RUNTIME}:createImageAssetsRuntime>authorizeAssetGrant:function authorizeAssetGrant`,
  ]),
  ...waive('unreachable: a source equal to its root would need the workspace or the temporary root itself to be an authorized image path', [
    `${RUNTIME}:isWithinRoot:decides relative === '' (operand 1 of || chain relative === '' || (!relative.startsWith('..') &&…~9d8ee3fb)`,
  ]),
  ...waive('unreachable: a source starting with ? or # is never a supported image source (canonicalizeAssistantImageSource keeps it, isSupportedAssistantImageSource refuses it), so stripLocalQuery never sees one', [
    `${RUNTIME}:stripLocalQuery:reached '' (operand 2 of || chain source.split(/[?#]/, 1)[0] || '')`,
  ]),
  ...waive('fsPromises.open(path, \'r\') writes nothing: the census lists every open as a write call and credits one only through an exchange that changed the tree (the refused and ready rows reach it)', [
    `${RUNTIME}:readImageHeader:call fsPromises.open(canonicalPath, 'r')`,
  ]),
  ...waive('unreachable: sessions.message returns a v1 record ({ info, parts }) or null, never a payload with a data member', [
    `${RUNTIME}:unwrapMessage:true payload?.data && typeof payload.data === 'object' ? payload.data`,
    `${RUNTIME}:unwrapMessage:reached typeof payload.data === 'object' (operand 2 of && chain payload?.data && typeof payload.data === 'object')`,
  ]),
  ...waive('unreachable through the gen-2 client: a projected assistant record\'s info.path.cwd is always a string (the session context\'s directory, or empty)', [
    `${RUNTIME}:createImageAssetsRuntime>prepareSource:false typeof message?.info?.path?.cwd === 'string' : ''`,
  ]),
  ...waive('unreachable: a source gets here only through a lexical root, and a canonical path outside that root has just been refused as SYMLINK_ESCAPE', [
    `${RUNTIME}:createImageAssetsRuntime>prepareSource:then if (!canonicalInWorkspace && !canonicalInTemporary)`,
  ]),
  ...waive('unreachable without a race: realpath has just resolved the path, so stat fails only if another process removes it between the two calls, which no step can time', [
    `${RUNTIME}:createImageAssetsRuntime>prepareSource:catch catch (error)#2`,
    `${RUNTIME}:createImageAssetsRuntime>prepareSource:false error?.code === 'ENOENT' : 'PREPARE_FAILED'#2`,
    `${RUNTIME}:createImageAssetsRuntime>prepareSource:true error?.code === 'ENOENT' ? 'FILE_NOT_FOUND'#2`,
  ]),
  ...waive('unreachable on this composition: Express always gives a string parameter; the edge answers a request without a principal before the group; the disabled multi-user runtime\'s ownsSession is a function that owns every session (managed principals, which it could refuse, need the Supabase-backed runtime)', [
    `${RUNTIME}:createImageAssetsRuntime>registerRoutes>POST /api/devryan/sessions/:sessionId/image-assets/prepare handler:false typeof req.params.sessionId === 'string' : ''`,
    `${RUNTIME}:createImageAssetsRuntime>registerRoutes>POST /api/devryan/sessions/:sessionId/image-assets/prepare handler:then if (!req.principal)`,
    `${RUNTIME}:createImageAssetsRuntime>registerRoutes>POST /api/devryan/sessions/:sessionId/image-assets/prepare handler:answer res.status(401).json({ error: 'Authentication required' })`,
    `${RUNTIME}:createImageAssetsRuntime>registerRoutes>POST /api/devryan/sessions/:sessionId/image-assets/prepare handler:then if (typeof ownsSession === 'function' && !await ownsSession(req.principal…~2ffcf51d)`,
    `${RUNTIME}:createImageAssetsRuntime>registerRoutes>POST /api/devryan/sessions/:sessionId/image-assets/prepare handler:decides typeof ownsSession === 'function' (operand 1 of && chain typeof ownsSession === 'function' && !await ownsS…~2ffcf51d)`,
    `${RUNTIME}:createImageAssetsRuntime>registerRoutes>POST /api/devryan/sessions/:sessionId/image-assets/prepare handler:answer res.status(404).json({ error: 'Session not found' })`,
  ]),
});

/** The errors a write call can meet (census `error` items): the group writes nothing. */
export const CENSUS_ERRORS = Object.freeze([]);
