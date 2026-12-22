// Scenarios S1 to S16 and crash points C1 to C11 of the change-runtime mode
// (design file 36 §3.3 and §3.4). A scenario has a fixture (projects and,
// for S11, S12, S14 and S15, a change store written beforehand; S15's is the
// aged-profile corpus's V1 store), the options of
// `changes.open`, a driver and the answers of the host observers.
//
// The driver runs once, in the recorder (changes-recorder.mjs), against the
// reference runtime: `rt.call(method, ...args)` resolves `{ ok, value, error }`
// and `rt.together([[method, ...args], ...])` issues calls at once. File
// edits between calls go through `fx` and are recorded as steps, so a replay
// makes them at the same points. `fx.stream(items)` is an input stream (a
// receipt's byte stream or a receipt's files as an async iterable). Inputs
// that depend on an earlier result are computed from the recording's result,
// so a replay posts exactly the recorded inputs.
//
// The observers (`handlers`) run in the recorder and, for every replay, in
// the harness: each answer is compared, and `restoreOwned` restores the
// project files as the mutation ledger would.
import { execFileSync, fork } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs/promises';
import path from 'node:path';
import { decodeValue, encodeValue } from './dual-run-codec.mjs';
import { gitIn } from './dual-run-fixture.mjs';
import { isolatedGitEnvironment } from './dual-run-snapshot.mjs';
import { armEnvironment } from './dual-run-runner.mjs';
import { referenceLib } from '../ledger-native/ledger-reference.mjs';

export const STORE = 'store';
export const BASE_CLOCK = 1_800_000_000_000;
export const CLOCK_STEP = 1_000;
const sha256 = (data) => createHash('sha256').update(data).digest('hex');
/** Git's SHA-1 blob id of `data`. */
export const blobOid = (data) => { const bytes = Buffer.from(data); return createHash('sha1').update(`blob ${bytes.length}\0`).update(bytes).digest('hex'); };
/** Deterministic bytes: `size` bytes of a seeded line pattern. */
export const bigData = (size, seed) => {
  const line = Buffer.from(`${seed}:${'0123456789abcdef'.repeat(4)}\n`);
  const out = Buffer.alloc(size);
  for (let offset = 0; offset < size; offset += line.length) line.copy(out, offset, 0, Math.min(line.length, size - offset));
  return out;
};

// ------------------------------------------------------------------ files
/** Applies one recorded file step under `stage` (relative paths). */
export async function applyFx(stage, step) {
  const at = (relative) => path.join(stage, relative);
  const [a, b, c] = decodeValue(step.args);
  switch (step.op) {
    case 'write': await fs.mkdir(path.dirname(at(a)), { recursive: true }); await fs.writeFile(at(a), b); if (c !== undefined) await fs.chmod(at(a), c); return;
    case 'big': await fs.mkdir(path.dirname(at(a)), { recursive: true }); await fs.writeFile(at(a), bigData(b, c)); return;
    case 'remove': await fs.rm(at(a), { recursive: true, force: true }); return;
    case 'rename': await fs.mkdir(path.dirname(at(b)), { recursive: true }); await fs.rename(at(a), at(b)); return;
    case 'symlink': await fs.mkdir(path.dirname(at(b)), { recursive: true }); await fs.symlink(a, at(b)); return;
    case 'chmod': await fs.chmod(at(a), b); return;
    default: throw new Error(`changes fx: unknown step ${step.op}`);
  }
}
/** The `fx` of a driver: applies each step and hands it to `log`. */
export function createFx(stage, log) {
  const step = (op) => async (...args) => { const entry = { op, args: encodeValue(args) }; await applyFx(stage, entry); log(entry); };
  return { write: step('write'), big: step('big'), remove: step('remove'), rename: step('rename'), symlink: step('symlink'), chmod: step('chmod'),
    stream: (items) => {
      const values = items.map((item) => (typeof item === 'string' ? Buffer.from(item) : item));
      return { [STREAM_ITEMS]: values, async* [Symbol.asyncIterator]() { yield* values; } };
    } };
}
/** Marks an input stream made by `fx.stream`: its items, in order. */
export const STREAM_ITEMS = Symbol.for('devryan.changes.streamItems');

/** A project under the stage: a Git repository holding `files` (`{ data, mode }`, `{ link }` or text), committed except what it ignores. */
export async function writeProject(stage, name, files) {
  const dir = path.join(stage, name);
  await fs.mkdir(dir, { recursive: true });
  gitIn(dir, ['init', '--quiet', '--template=', '-b', 'main']);
  for (const [relative, entry] of Object.entries(files)) {
    const file = path.join(dir, relative);
    await fs.mkdir(path.dirname(file), { recursive: true });
    if (entry && typeof entry === 'object' && 'link' in entry) await fs.symlink(entry.link, file);
    else {
      await fs.writeFile(file, typeof entry === 'string' || Buffer.isBuffer(entry) ? entry : entry.data);
      if (entry?.mode) await fs.chmod(file, entry.mode);
    }
  }
  gitIn(dir, ['add', '-A']);
  gitIn(dir, ['commit', '--quiet', '-m', 'fixture']);
  return dir;
}

const text = (path_, before, after, extra = {}) => ({ path: path_, before, after, ...extra });
const patch = (file, from, to) => `--- a/${file}\n+++ b/${file}\n@@ -1 +1 @@\n-${from}\n+${to}\n`;
const addPatch = (file, line) => `--- /dev/null\n+++ b/${file}\n@@ -0,0 +1 @@\n+${line}\n`;
const deletePatch = (file, line) => `--- a/${file}\n+++ /dev/null\n@@ -1 +0,0 @@\n-${line}\n`;
const toolPart = (sessionID, callID, status) => ({ type: 'message.part.updated', properties: { part: { type: 'tool', sessionID, callID, tool: 'edit', state: { status } } } });

/** A restore owner for a scenario: on Undo it writes `before`, on Redo `after` (relative to the stage; null removes). */
const restoreFiles = (files) => async ([input], { stage }) => {
  for (const [relative, sides] of Object.entries(files)) {
    const content = input.redo ? sides.after : sides.before, file = path.join(stage, relative);
    if (content === null) await fs.rm(file, { force: true });
    else { await fs.mkdir(path.dirname(file), { recursive: true }); await fs.writeFile(file, content); }
  }
};
const proofOf = ([input]) => {
  if (input.sessionID.endsWith('-throw')) throw Object.assign(new Error('preview_refused'), { code: 'preview_refused' });
  return { version: 1, digest: sha256(JSON.stringify(input)) };
};
const OBSERVERS_ALL = Object.freeze({ onDiagnostic: true, onChange: true, previewOwned: true, restoreOwned: true });

/**
 * Files whose stat-cache entries share one page (the first two hex digits of
 * `changeKey(file)` are `00`), with long names (three 240-byte directories):
 * together past the page's 64 KiB, so the capture that caches them empties
 * the page (X2d-3b). Found by counting, the same every run.
 */
const CROWDED_PAGE = (() => {
  const directory = ['a', 'b', 'c'].map((letter) => letter.repeat(240)).join('/');
  const files = {};
  for (let index = 0; Object.keys(files).length < 90; index += 1) {
    const name = `crowded/${directory}/${index}.txt`;
    if (sha256(name).startsWith('00')) files[name] = `${index}\n`;
  }
  return Object.freeze(files);
})();

// --------------------------------------------------------------- scenarios
const S1 = {
  id: 'S1', name: 'capture',
  fixture: async (stage) => writeProject(stage, 'p', { 'a.txt': 'alpha\n', 'b.txt': 'bravo\n', 'dir/c.txt': 'charlie\n', 'sp ace.txt': 'space\n',
    'gl*ob[1].txt': 'glob\n', 'nön-ascii 漢字.txt': 'umlaut\n', 'exec.sh': { data: '#!/bin/sh\n', mode: 0o755 }, 'crlf.txt': 'one\r\ntwo\r\n',
    '.gitignore': '*.log\n', link: { link: 'a.txt' }, 'ignored.log': 'skip\n', ...CROWDED_PAGE }),
  drive: async (rt, fx, { stage }) => {
    const directory = path.join(stage, 'p'), id = (callID, messageID, extra = {}) => ({ directory, sessionID: 's1', messageID, callID, ...extra });
    await rt.call('registerSession', { directory, sessionID: 's1', userMessageID: 'u1' });
    await rt.call('begin', id('c1', 'm1', { tool: 'bash' }));
    await fx.write('p/a.txt', 'alpha changed\n');
    await fx.write('p/new.txt', 'new\n');
    await fx.remove('p/b.txt');
    await fx.rename('p/dir/c.txt', 'p/dir/c2.txt');
    await fx.symlink('nowhere', 'p/dangling');
    await fx.chmod('p/exec.sh', 0o644);
    await fx.write('p/crlf.txt', 'one\r\ntwo\r\nthree\r\n');
    await fx.write('p/new\nline.txt', 'newline in the name\n');
    await fx.write('p/sp ace.txt', 'space, edited\n');
    await fx.write('p/nön-ascii 漢字.txt', 'umlaut, edited\n');
    await fx.write('p/ignored.log', 'changed but ignored\n');
    await fx.write('p/x.sh', '#!/bin/sh\necho x\n', 0o755);
    await rt.call('finish', id('c1', 'm1'));
    // Scoped paths, and an overlap between two pending captures.
    await rt.call('begin', id('c2', 'm2', { tool: 'edit', paths: ['a.txt'] }));
    await rt.call('begin', id('c3', 'm2', { tool: 'write', paths: [path.join(directory, 'a.txt'), 'y.txt'] }));
    await fx.write('p/a.txt', 'alpha, the third\n');
    await fx.write('p/y.txt', 'why\n');
    await rt.call('finish', id('c2', 'm2'));
    await rt.call('finish', id('c3', 'm2'));
    await rt.call('finish', id('c4', 'm3'));
    await rt.call('begin', id('c1', 'mX'));
    await rt.call('begin', id('c5', 'm5'));
    await rt.call('finish', id('c5', 'other'));
    await rt.call('finish', id('c5', 'm5'));
    await rt.call('begin', id('c6', 'm6', { captureDeadline: 1 }));
    await rt.call('begin', id('c7', 'm7', { paths: ['../outside.txt'] }));
    await rt.call('begin', { ...id('c8', 'm8'), directory: 'relative/p' });
    await rt.call('begin', id('c9', 'm9', { tool: 'edit' }));
    await fx.write('p/z.txt', 'zed\n');
    await rt.call('observe', toolPart('s1', 'c9', 'running'), directory);
    await rt.call('observe', toolPart('s1', 'c9', 'completed'), directory);
    await rt.call('observe', { type: 'session.idle', properties: { sessionID: 's1' } }, directory);
    await rt.call('summarize', { directory, rootSessionID: 's1' });
    await rt.call('findCall', { directory, sessionID: 's1', callID: 'c1' });
    await rt.call('findCall', { directory, sessionID: 's1', callID: 'nope' });
    await rt.call('drain');
  },
};

const S2 = {
  id: 'S2', name: 'receipts',
  fixture: async (stage) => writeProject(stage, 'p', { 'a.txt': 'alpha\n', 'old.txt': 'x\n', 'deleted.txt': 'gone\n' }),
  drive: async (rt, fx, { stage }) => {
    const directory = path.join(stage, 'p');
    const receipt = (callID, files, extra = {}) => ({ directory, sessionID: 's2', messageID: 'm1', callID, source: 'native-tool', tool: 'edit', files, ...extra });
    const confined = (callID, files, extra = {}) => receipt(callID, files, { source: 'confined-execution', ...extra });
    await rt.call('recordReceipt', receipt('r1', [text('a.txt', 'alpha\n', 'alpha 2\n')]));
    await rt.call('recordReceipt', receipt('r1', [text('a.txt', 'alpha\n', 'alpha 2\n')]));
    await rt.call('recordReceipt', receipt('r2', [text('a.txt', { oid: blobOid('alpha 2\n'), mode: '100644' }, { oid: blobOid('alpha\n'), mode: '100644' })]));
    await rt.call('recordReceipt', confined('r3', [text('b.bin', null, { bytes: Buffer.from([0, 1, 2, 255, 10]), mode: '100755' })], { publicationSequence: 1 }));
    await rt.call('recordReceipt', confined('r4', [text('c.txt', { byteStream: fx.stream(['he', 'llo\n']), sha256: sha256('hello\n'), mode: '100644' },
      { byteStream: fx.stream(['hello ', 'wor', 'ld\n']), sha256: sha256('hello world\n'), mode: '100644' })], { publicationSequence: 2 }));
    // Patches whose names order differently by code unit and by locale.
    const patches = [{ path: 'Zeta.txt', patch: patch('Zeta.txt', 'z', 'Z') }, { path: 'alpha.md', patch: patch('alpha.md', 'a', 'A') },
      { path: '_under.txt', patch: patch('_under.txt', 'u', 'U') }, { path: 'added.txt', patch: addPatch('added.txt', 'added') },
      { path: 'deleted.txt', patch: deletePatch('deleted.txt', 'gone') }, { path: 'new.txt', oldPath: 'old.txt', patch: `--- a/old.txt\n+++ b/new.txt\n@@ -1 +1 @@\n-x\n+y\n` }];
    await rt.call('recordReceipt', receipt('r5', patches));
    await rt.call('recordReceipt', receipt('r5', [...patches].reverse()));
    await rt.call('recordReceipt', receipt('r1', [text('a.txt', 'alpha\n', 'different\n')]));
    await rt.call('recordReceipt', receipt('r1', [text('a.txt', 'alpha\n', 'different again\n')]));
    // A text receipt, then the same bytes with modes attested.
    await rt.call('recordReceipt', receipt('r6', [text('d.txt', 'd\n', 'd2\n')]));
    await rt.call('recordReceipt', receipt('r6', [text('d.txt', { oid: blobOid('d\n'), mode: '100644' }, { oid: blobOid('d2\n'), mode: '100644' })]));
    // A stale, incomplete delivery and a metadata delivery after a confined one.
    await rt.call('recordReceipt', confined('r3', [text('b.bin', null, { bytes: Buffer.from([0, 1, 2, 255, 10]), mode: '100755' })], { publicationSequence: 1, complete: false }));
    await rt.call('recordReceipt', receipt('r3', [text('b.bin', null, 'metadata\n')]));
    await rt.call('recordReceipt', confined('r3', [text('b.bin', null, { bytes: Buffer.from([0, 1, 2, 255, 10]), mode: '100755' })], { publicationSequence: 5 }));
    // Metadata first, then the confined receipt replaces it.
    await rt.call('recordReceipt', receipt('r7', [text('e.txt', null, 'e\n')]));
    await rt.call('recordReceipt', confined('r7', [text('e.txt', null, { bytes: Buffer.from('e\n'), mode: '100644' })], { publicationSequence: 3 }));
    // Files as an async iterable.
    await rt.call('recordReceipt', confined('r8', fx.stream([text('f.txt', null, { bytes: Buffer.from('f\n'), mode: '100644' }), text('g.txt', null, { bytes: Buffer.from('g\n'), mode: '100644' })]), { publicationSequence: 4 }));
    await rt.call('recordReceipts', [receipt('r9', [text('h.txt', null, 'h\n')]), receipt('r10', [text('i.txt', null, 'i\n')], { messageID: 'm2' })]);
    await rt.call('recordReceipts', [receipt('r11', [text('j.txt', null, 'j\n')]), { ...receipt('r12', []), directory: path.join(stage, 'other') }]);
    await rt.call('recordReceipts', 'not a list');
    await rt.call('recordReceipts', []);
    await rt.call('recordReceipt', receipt('r13', []));
    await rt.call('recordReceipt', confined('r14', []));
    await rt.call('recordReceipt', receipt('r15', [text('k.txt', null, { oid: '0'.repeat(40), mode: '100644' })]));
    await rt.call('recordReceipt', receipt('r16', [text('../escape.txt', null, 'no\n')]));
    await rt.call('recordReceipt', confined('r17', [text('l.txt', null, { bytes: Buffer.from('l\n'), mode: '100644' })], { publicationSequence: 0 }));
    await rt.call('recordReceipt', receipt('r18', [{ path: 'm.txt', patch: 'not a patch' }]));
    await rt.call('recordReceipt', receipt('r19', [text('n.txt', null, 'n\n'), text('n.txt', null, 'n again\n')]));
    const summary = await rt.call('summarize', { directory, rootSessionID: 's2' });
    if (summary.ok) {
      await rt.call('diff', { directory, rootSessionID: 's2', revision: summary.value.revision, file: 'alpha.md', segment: 0 });
      await rt.call('diff', { directory, rootSessionID: 's2', revision: summary.value.revision, file: 'c.txt' });
    }
  },
};

const S3 = {
  id: 'S3', name: 'history',
  fixture: async (stage) => writeProject(stage, 'p', { 'a.txt': '1\n' }),
  drive: async (rt, fx, { stage }) => {
    const directory = path.join(stage, 'p'), sessionID = 's3';
    await rt.call('registerSession', { directory, sessionID });
    await rt.call('begin', { directory, sessionID, messageID: 'm1', callID: 'h3', tool: 'read' });
    await rt.call('finish', { directory, sessionID, messageID: 'm1', callID: 'h3' });
    await rt.call('historyState', { directory, sessionID, state: { cursor: 'c1', complete: false },
      messages: [{ id: 'm1', createdAt: 1, calls: ['h1', 'h2'], readOnlyCalls: [{ callID: 'h3', tool: 'read' }], claimedReadOnlyCalls: ['h4'] }] });
    const history = [{ directory, sessionID, messageID: 'm1', callID: 'h1', files: [text('a.txt', '1\n', '2\n')] },
      { directory, sessionID, messageID: 'm1', callID: 'h2', files: [text('../outside.txt', null, 'x\n')] }];
    await rt.call('importHistorical', history);
    await rt.call('importHistorical', history);
    await rt.call('importHistorical', [{ ...history[1], files: [text('fixed.txt', null, 'x\n')] }]);
    // A confined Cursor call that covers an inner call.
    await rt.call('recordReceipt', { directory, sessionID, messageID: 'm2', callID: 'outer', source: 'confined-execution', tool: 'cursor_sdk', files: [] });
    await rt.call('begin', { directory, sessionID, messageID: 'm2', callID: 'inner', tool: 'edit' });
    await rt.call('finish', { directory, sessionID, messageID: 'm2', callID: 'inner' });
    await rt.call('historyState', { directory, sessionID, messages: [{ id: 'm2', createdAt: 2, calls: ['outer'], coveredCalls: [{ callID: 'inner', coveredBy: 'outer' }, { callID: 'stray', coveredBy: 'none' }] }] });
    await rt.call('historyState', { directory, sessionID, messages: [{ id: 'm3', createdAt: 3, calls: [], readOnlyCalls: [{ callID: 'w1', tool: 'write' }] }] });
    // More unresolved messages than one page.
    const many = Array.from({ length: 130 }, (_, index) => ({ id: `u${String(index).padStart(3, '0')}`, createdAt: 10 + index, calls: [`uc${index}`] }));
    await rt.call('historyState', { directory, sessionID, messages: many });
    const first = await rt.call('unresolvedHistory', { directory, sessionID });
    if (first.ok) await rt.call('unresolvedHistory', { directory, sessionID, cursor: first.value.messages.at(-1).cursor });
    await rt.call('findCall', { directory, sessionID, callID: 'h1' });
    await rt.call('findCall', { directory, sessionID, callID: 'uc7' });
    // settleHistoricalCall finishes an active capture and leaves others alone.
    await rt.call('begin', { directory, sessionID, messageID: 'm9', callID: 'h9', tool: 'edit' });
    await fx.write('p/a.txt', '9\n');
    await rt.call('settleHistoricalCall', { directory, sessionID, messageID: 'm9', callID: 'h9' });
    await rt.call('settleHistoricalCall', { directory, sessionID, messageID: 'm9', callID: 'not-active' });
    await rt.call('historyState', { directory, sessionID, state: { cursor: 'end', complete: true, first: { id: 'first-user' } } });
    await rt.call('historyState', { directory, sessionID });
  },
};

const S4 = {
  id: 'S4', name: 'execution',
  fixture: async (stage) => writeProject(stage, 'p', { 'a.txt': 'a\n' }),
  drive: async (rt, fx, { stage }) => {
    const directory = path.join(stage, 'p'), sessionID = 's4';
    const exec = (callID, extra) => ({ directory, sessionID, messageID: 'm1', callID, tool: 'edit', ...extra });
    await rt.call('recordExecution', exec('e1', { phase: 'tool', state: 'running' }));
    await rt.call('recordExecution', exec('e1', { phase: 'tool', state: 'completed' }));
    await rt.call('recordExecution', exec('e1', { phase: 'tool', state: 'running' }));
    await rt.call('recordExecution', exec('e2', { phase: 'tool', state: 'completed', receipt: { files: [text('a.txt', 'a\n', 'b\n')] } }));
    await rt.call('recordExecution', exec('e3', { phase: 'tool', state: 'running' }));
    await rt.call('recordExecution', exec('e3', { phase: 'stream-gap' }));
    await rt.call('recordExecution', exec('e2', { phase: 'stream-gap' }));
    await rt.call('recordExecution', exec('e4', { phase: 'tool', state: 'completed', receipt: { files: [text('../x', null, 'x\n')] } }));
    await rt.call('recordExecution', exec('r1', { tool: 'read', phase: 'tool', state: 'completed' }));
    // A task and its nested calls.
    await rt.call('recordExecution', exec('t1', { tool: 'task', phase: 'tool', state: 'running' }));
    await rt.call('recordExecution', exec('n1', { parentCallID: 't1', phase: 'tool', state: 'running' }));
    await rt.call('recordExecution', exec('n1', { parentCallID: 't1', phase: 'tool', state: 'completed', receipt: { files: [text('n.txt', null, 'n\n')] } }));
    await rt.call('recordExecution', exec('t1', { tool: 'task', phase: 'tool', state: 'completed' }));
    await rt.call('recordExecution', { directory, sessionID, messageID: 'm1', phase: 'run-settled' });
    await rt.call('recordExecution', { ...exec('t2', { tool: 'task', phase: 'tool', state: 'running' }), messageID: 'm2' });
    await rt.call('recordExecution', { directory, sessionID, messageID: 'm2', phase: 'run-settled', captureFailed: true });
    await rt.call('recordExecution', { ...exec('t3', { tool: 'task', phase: 'tool', state: 'running' }), messageID: 'm3' });
    await rt.call('recordExecution', { directory, sessionID, messageID: 'm3', phase: 'interrupted' });
    await rt.call('recordExecution', { directory, sessionID, messageID: 'm3', phase: 'run-settled' });
    await rt.call('recordExecution', { ...exec('e1', { phase: 'tool', state: 'completed' }), messageID: 'other' });
    await rt.call('recordExecution', { ...exec('e9', {}), directory: 'relative' });
    await rt.call('summarize', { directory, rootSessionID: sessionID });
  },
};

const S5 = {
  id: 'S5', name: 'summary',
  options: { maxRevisions: 1 },
  fixture: async (stage) => writeProject(stage, 'p', { 'a.txt': 'A0\n', 'old.txt': 'old\n', 'seg.txt': 's0\n', 'keep.txt': 'keep\n' }),
  drive: async (rt, fx, { stage }) => {
    const directory = path.join(stage, 'p');
    const receipt = (sessionID, callID, messageID, files, extra = {}) => ({ directory, sessionID, messageID, callID, source: 'native-tool', tool: 'edit', files, ...extra });
    await rt.call('registerSession', { directory, sessionID: 's5', userMessageID: 'u1' });
    await rt.call('registerSession', { directory, sessionID: 's5c', parentID: 's5' });
    await rt.call('registerSession', { directory, sessionID: 's5c', parentID: 'elsewhere' });
    await rt.call('recordReceipt', receipt('s5', 'e1', 'm1', [text('a.txt', 'A0\n', 'A1\n')]));
    await rt.call('recordReceipt', receipt('s5', 'e2', 'm1', [text('a.txt', 'A1\n', 'A2\n')]));
    await rt.call('recordReceipt', receipt('s5', 'e3', 'm2', [text('new.txt', 'old\n', 'old\nmore\n', { oldPath: 'old.txt' })]));
    await rt.call('recordReceipt', receipt('s5', 'e4', 'm2', [text('bin.dat', null, 'bin\u0000ary\n')]));
    await rt.call('recordReceipt', receipt('s5c', 'e5', 'm3', [{ path: 'seg.txt', patch: patch('seg.txt', 's0', 's1') }]));
    await rt.call('recordReceipt', receipt('s5c', 'e6', 'm3', [text('seg.txt', 'other\n', 's2\n')]));
    await rt.call('begin', { directory, sessionID: 's5', messageID: 'm4', callID: 'snap', tool: 'bash' });
    await fx.write('p/keep.txt', 'kept, changed by a shell\n');
    await rt.call('finish', { directory, sessionID: 's5', messageID: 'm4', callID: 'snap' });
    await rt.call('begin', { directory, sessionID: 's5', messageID: 'm4', callID: 'pending-1', tool: 'bash' });
    await rt.call('historyState', { directory, sessionID: 's5', messages: [{ id: 'm1', createdAt: 1, calls: ['e1', 'e2'] },
      { id: 'm2', createdAt: 2, calls: ['e3', 'e4'] }, { id: 'm9', createdAt: 9, calls: ['never-recorded'] }] });
    await rt.call('summarize', { directory, rootSessionID: 's5', firstUserMessageID: 'u-other', coverageReasons: ['history_pending'],
      sessionCoverage: [{ sessionID: 's5', reasons: ['history_pending'] }], expectedCalls: [{ sessionID: 's5', callID: 'bg-1' }, { sessionID: 's5', callID: 'expected-1' }],
      activeCalls: [{ sessionID: 's5', callID: 'bg-1' }] });
    await rt.call('summarize', { directory, rootSessionID: 's5', reverts: [{ sessionID: 's5', messageID: 'm2' }] });
    await rt.call('summarize', { directory, rootSessionID: 's5', reverts: [{ sessionID: 's5', messageID: 'unknown' }] });
    await rt.call('summarize', { directory, rootSessionID: 's5', hiddenMessages: [{ sessionID: 's5', messageID: 'm1' }], sessions: [{ id: 's5c' }] });
    // Many rows (pages of 128), the 256-file observation limit, the 32 MiB budget.
    const many = Array.from({ length: 260 }, (_, index) => text(`many/f${String(index).padStart(3, '0')}.txt`, null, `${index % 7}\n`));
    await rt.call('recordReceipt', receipt('s6', 'e7', 'm1', many));
    for (let index = 0; index < 5; index += 1) await fx.big(`p/big/b${index}.bin`, 7 * 1024 * 1024, `seed-${index}`);
    await rt.call('begin', { directory, sessionID: 's7', messageID: 'm1', callID: 'bigsnap', tool: 'bash' });
    await rt.call('finish', { directory, sessionID: 's7', messageID: 'm1', callID: 'bigsnap' });
    const bigFiles = Array.from({ length: 5 }, (_, index) => text(`big/b${index}.bin`, null, { oid: blobOid(bigData(7 * 1024 * 1024, `seed-${index}`)), mode: '100644' }));
    await rt.call('recordReceipt', receipt('s7', 'e8', 'm1', bigFiles));
    // Observations: restored, verified, diverged.
    await rt.call('recordReceipt', receipt('s8', 'o1', 'm1', [text('obs/restored.txt', 'r0\n', 'r1\n'), text('obs/verified.txt', 'v0\n', 'v1\n'), text('obs/diverged.txt', 'd0\n', 'd1\n')]));
    await fx.write('p/obs/restored.txt', 'r0\n');
    await fx.write('p/obs/verified.txt', 'v1\n');
    await fx.write('p/obs/diverged.txt', 'elsewhere\n');
    for (const root of ['s6', 's7', 's8']) await rt.call('registerSession', { directory, sessionID: root });
    const rows = await rt.call('summarize', { directory, rootSessionID: 's6' });
    if (rows.ok) {
      const { revision } = rows.value;
      await rt.call('summaryPage', { directory, rootSessionID: 's6', revision, cursor: rows.value.nextCursor });
      await rt.call('summaryPage', { directory, rootSessionID: 's6', revision, cursor: `${revision}:2` });
      await rt.call('summaryPage', { directory, rootSessionID: 's6', revision, cursor: `${revision}:9` });
      await rt.call('summaryPage', { directory, rootSessionID: 's6', revision, cursor: `${'0'.repeat(64)}:1` });
      await rt.call('summaryPage', { directory, rootSessionID: 's6', revision: 'short' });
      await rt.call('summaryPage', { directory, rootSessionID: 's6', revision: 'f'.repeat(64) });
    }
    await rt.call('summarize', { directory, rootSessionID: 's7' });
    await rt.call('summarize', { directory, rootSessionID: 's8' });
    await rt.call('summarize', { directory, rootSessionID: 's8' });
    // A new revision prunes the older ones beyond maxRevisions.
    await rt.call('recordReceipt', receipt('s8', 'o2', 'm2', [text('obs/more.txt', null, 'more\n')]));
    const latest = await rt.call('summarize', { directory, rootSessionID: 's8' });
    if (latest.ok) await rt.call('summaryPage', { directory, rootSessionID: 's8', revision: latest.value.revision });
  },
};

// The diff: a patch past 64 KiB of four-byte characters, so page bounds fall inside UTF-8 sequences.
const WIDE = `${'𝄞😀🚀✨'.repeat(4)}\n`.repeat(2600);
const S6 = {
  id: 'S6', name: 'diff',
  fixture: async (stage) => writeProject(stage, 'p', { 'seg.txt': 's0\n' }),
  drive: async (rt, fx, { stage }) => {
    const directory = path.join(stage, 'p'), receipt = (callID, files) => ({ directory, sessionID: 's6', messageID: 'm1', callID, source: 'native-tool', tool: 'edit', files });
    await rt.call('recordReceipt', receipt('d1', [text('wide.txt', 'first\n', WIDE)]));
    await rt.call('recordReceipt', receipt('d2', [{ path: 'seg.txt', patch: patch('seg.txt', 's0', 's1') }]));
    await rt.call('recordReceipt', receipt('d3', [text('seg.txt', 's9\n', 's10\n')]));
    const summary = await rt.call('summarize', { directory, rootSessionID: 's6' });
    if (!summary.ok) return;
    const base = { directory, rootSessionID: 's6', revision: summary.value.revision };
    let page = await rt.call('diff', { ...base, file: 'wide.txt' });
    const pages = [page];
    while (page.ok && page.value.nextCursor) { page = await rt.call('diff', { ...base, file: 'wide.txt', cursor: page.value.nextCursor }); pages.push(page); }
    const second = pages[1]?.value;
    if (second?.previousCursor) await rt.call('diff', { ...base, file: 'wide.txt', cursor: second.previousCursor });
    await rt.call('diff', { ...base, file: 'wide.txt' });
    const key = pages[0].value?.nextCursor?.split(':')[0] ?? 'f'.repeat(64);
    for (const cursor of ['bad', `${'0'.repeat(64)}:0`, `${key}:1`, `${key}:${65536 * 100}`]) await rt.call('diff', { ...base, file: 'wide.txt', cursor });
    await rt.call('diff', { ...base, file: 'seg.txt', segment: 0 });
    await rt.call('diff', { ...base, file: 'seg.txt', segment: '1' });
    await rt.call('diff', { ...base, file: 'seg.txt', segment: 5 });
    await rt.call('diff', { ...base, file: 'seg.txt', segment: 'x' });
    await rt.call('diff', { ...base, file: 'seg.txt' });
    await rt.call('diff', { ...base, file: 'wide.txt', segment: 0 });
    await rt.call('diff', { ...base, file: 'missing.txt' });
    await rt.call('diff', { ...base, file: 'wide.txt', revision: 'zz' });
    await rt.call('diff', { ...base, file: 'wide.txt', revision: 'e'.repeat(64) });
  },
};

const S7_FILES = { 'p/a.txt': { before: 'a0\n', after: 'a1\n' }, 'p/b.txt': { before: null, after: 'b1\n' } };
const S7 = {
  id: 'S7', name: 'restore-owned',
  handlers: { previewOwned: proofOf, restoreOwned: restoreFiles(S7_FILES) },
  fixture: async (stage) => writeProject(stage, 'p', { 'a.txt': 'a0\n' }),
  drive: async (rt, fx, { stage }) => {
    const directory = path.join(stage, 'p');
    const confined = (sessionID, callID, files, publicationSequence) => ({ directory, sessionID, messageID: 'm1', callID, source: 'confined-execution', tool: 'edit', files, publicationSequence });
    await rt.call('registerSession', { directory, sessionID: 's7', userMessageID: 'u1' });
    await rt.call('recordReceipt', confined('s7', 'k1', [text('a.txt', { bytes: Buffer.from('a0\n'), mode: '100644' }, { bytes: Buffer.from('a1\n'), mode: '100644' })], 1));
    await rt.call('recordReceipt', confined('s7', 'k2', [text('b.txt', null, { bytes: Buffer.from('b1\n'), mode: '100644' })], 2));
    await fx.write('p/a.txt', 'a1\n');
    await fx.write('p/b.txt', 'b1\n');
    const summary = await rt.call('summarize', { directory, rootSessionID: 's7' });
    if (!summary.ok) return;
    const preview = await rt.call('previewRestore', { directory, rootSessionID: 's7', summary: summary.value });
    const proof = preview.value?.restoreProof;
    await rt.call('restore', { directory, rootSessionID: 's7', revision: summary.value.revision, restoreProof: { version: 1, digest: 'f'.repeat(64) } });
    await rt.call('restore', { directory, rootSessionID: 's7', revision: summary.value.revision, restoreProof: proof });
    await rt.call('restore', { directory, rootSessionID: 's7', revision: summary.value.revision, restoreProof: proof });
    const undone = await rt.call('summarize', { directory, rootSessionID: 's7' });
    // A no-op call after Undo joins the operation set for Redo.
    await rt.call('recordReceipt', confined('s7', 'k3', [], 3));
    const joined = await rt.call('summarize', { directory, rootSessionID: 's7' });
    const current = joined.ok ? joined.value : undone.value;
    if (current) {
      const redo = await rt.call('previewRestore', { directory, rootSessionID: 's7', summary: current });
      await rt.call('restore', { directory, rootSessionID: 's7', revision: current.revision, redo: true, restoreProof: redo.value?.restoreProof });
    }
    await rt.call('summarize', { directory, rootSessionID: 's7' });
    // Not eligible, and an owner that refuses the preview.
    await rt.call('previewRestore', { directory, rootSessionID: 's7', summary: { ...summary.value, coverage: 'partial' } });
    await rt.call('recordReceipt', confined('s7-throw', 'k9', [text('c.txt', null, { bytes: Buffer.from('c\n'), mode: '100644' })], 4));
    const refused = await rt.call('summarize', { directory, rootSessionID: 's7-throw' });
    if (refused.ok) await rt.call('previewRestore', { directory, rootSessionID: 's7-throw', summary: refused.value });
    await rt.call('restore', { directory, rootSessionID: 's7', revision: 'stale', restoreProof: proof });
  },
};

const S8 = {
  id: 'S8', name: 'restore-legacy',
  // X2d-0 (OD-2) deleted the runtime's own restore path: without restoreOwned, Undo is refused.
  options: { observers: { onDiagnostic: true, onChange: true, previewOwned: false, restoreOwned: false } },
  fixture: async (stage) => writeProject(stage, 'p', { 'a.txt': 'a0\n' }),
  drive: async (rt, fx, { stage }) => {
    const directory = path.join(stage, 'p');
    await rt.call('recordReceipt', { directory, sessionID: 's8', messageID: 'm1', callID: 'k1', source: 'confined-execution', tool: 'edit', publicationSequence: 1,
      files: [text('a.txt', { bytes: Buffer.from('a0\n'), mode: '100644' }, { bytes: Buffer.from('a1\n'), mode: '100644' })] });
    const summary = await rt.call('summarize', { directory, rootSessionID: 's8' });
    if (!summary.ok) return;
    await rt.call('previewRestore', { directory, rootSessionID: 's8', summary: summary.value });
    await rt.call('restore', { directory, rootSessionID: 's8', revision: summary.value.revision, restoreProof: { version: 1, digest: 'a'.repeat(64) } });
  },
};

const S9 = {
  id: 'S9', name: 'deletion',
  fixture: async (stage) => { await writeProject(stage, 'p', { 'a.txt': 'a\n' }); await writeProject(stage, 'q', { 'q.txt': 'q\n' }); },
  drive: async (rt, fx, { stage }) => {
    const p = path.join(stage, 'p'), q = path.join(stage, 'q');
    const receipt = (directory, sessionID, callID, files) => ({ directory, sessionID, messageID: 'm1', callID, source: 'native-tool', tool: 'edit', files });
    await rt.call('registerSession', { directory: p, sessionID: 'sp' });
    await rt.call('registerSession', { directory: p, sessionID: 'sc', parentID: 'sp' });
    await rt.call('registerSession', { directory: p, sessionID: 'sg', parentID: 'sc' });
    await rt.call('recordReceipt', receipt(p, 'sp', 'k1', [text('a.txt', 'a\n', 'a1\n')]));
    await rt.call('recordReceipt', receipt(p, 'sc', 'k2', [text('c.txt', null, 'c\n')]));
    await rt.call('recordReceipt', receipt(p, 'sg', 'k3', [text('g.txt', null, 'g\n')]));
    await rt.call('begin', { directory: p, sessionID: 'sc', messageID: 'm2', callID: 'k4', tool: 'bash' });
    await rt.call('summarize', { directory: p, rootSessionID: 'sc' });
    await rt.call('recordReceipt', receipt(q, 'sq', 'k5', [text('q.txt', 'q\n', 'q1\n')]));
    await rt.call('deleteSession', 'sc');
    await rt.call('summarize', { directory: p, rootSessionID: 'sp' });
    await rt.call('deleteSession', 'unknown');
    await rt.call('deleteSession', 'sp');
    await rt.call('observe', { type: 'session.deleted', properties: { info: { id: 'sq' } } }, q);
    await rt.call('observe', { type: 'session.deleted', properties: {} }, q);
    await rt.call('registerSession', { directory: p, sessionID: 'after' });
  },
};

const S10 = {
  id: 'S10', name: 'maintenance',
  options: { maintenanceEvery: 3 },
  fixture: async (stage) => writeProject(stage, 'p', { 'a.txt': 'a0\n', 'b.txt': 'b0\n' }),
  drive: async (rt, fx, { stage }) => {
    const directory = path.join(stage, 'p'), call = (callID) => ({ directory, sessionID: 's10', messageID: 'm1', callID, tool: 'bash' });
    for (const [index, file] of [[1, 'a.txt'], [2, 'b.txt']]) {
      await rt.call('begin', call(`c${index}`));
      await fx.write(`p/${file}`, `${file} edited ${index}\n`);
      await rt.call('finish', call(`c${index}`));
    }
    await rt.call('recordReceipt', { ...call('k1'), source: 'native-tool', tool: 'edit', files: [text('a.txt', 'a0\n', 'a.txt edited 1\n')] });
    const summary = await rt.call('summarize', { directory, rootSessionID: 's10' });
    if (summary.ok) await rt.call('diff', { directory, rootSessionID: 's10', revision: summary.value.revision, file: 'a.txt' });
    await rt.call('begin', call('c3'));
    await fx.write('p/c.txt', 'c\n');
    await rt.call('finish', call('c3'));
    if (summary.ok) await rt.call('diff', { directory, rootSessionID: 's10', revision: summary.value.revision, file: 'a.txt' });
    await rt.call('registerSession', { directory, sessionID: 'other' });
    await rt.call('recordReceipt', { ...call('k2'), sessionID: 'other', source: 'native-tool', tool: 'edit', files: [text('o.txt', null, 'o\n')] });
    await rt.call('deleteSession', 'other');
  },
};

// V1 records (`records/<key>.json`), each for its own project.
const v1Record = (directory, extra = {}) => ({ record: { version: 1, directory, operations: [], sessions: [], issues: [], ...extra } });
const S11 = {
  id: 'S11', name: 'migration',
  fixture: async (stage) => {
    const store = path.join(stage, STORE);
    const projects = {};
    for (const name of ['p1', 'p2', 'p3', 'p4']) projects[name] = await fs.realpath(await writeProject(stage, name, { 'a.txt': `${name}\n` }));
    const key = (directory) => sha256(directory);
    await fs.mkdir(path.join(store, 'records'), { recursive: true });
    // p1: a valid V1 record whose blobs are already in its repository.
    const gitDir = path.join(store, key(projects.p1), 'git');
    await fs.mkdir(gitDir, { recursive: true });
    gitIn(store, ['init', '--quiet', '--bare', '--template=', gitDir]);
    for (const data of ['p1\n', 'p1 changed\n']) execFileSync('git', ['--git-dir', gitDir, 'hash-object', '-w', '--stdin', '--no-filters'], { input: data, env: isolatedGitEnvironment() });
    const before = { oid: blobOid('p1\n'), mode: '100644' }, after = { oid: blobOid('p1 changed\n'), mode: '100644' };
    const record = v1Record(projects.p1, {
      sessions: [{ id: 'v1', parentID: null, firstUserMessageID: 'u1' }],
      operations: [{ id: sha256('v1\0o1'), sessionID: 'v1', messageID: 'm1', callID: 'o1', state: 'complete', evidence: 'snapshot', createdAt: 1, changes: [{ file: 'a.txt', before, after }] },
        { id: sha256('v1\0o2'), sessionID: 'v1', messageID: 'm1', callID: 'o2', state: 'unavailable', createdAt: 2 }],
      issues: [{ sessionID: 'v1', code: 'capture_limit' }, { sessionID: 'v1', code: 'history_pending' }],
      summaries: { v1: { summary: { revision: 'a'.repeat(64), coverage: 'partial', reasons: ['capture_limit'], restoreReasons: [], files: [{ path: 'a.txt', status: 'modified', additions: 1, deletions: 1 }] },
        before: 'b'.repeat(40), after: 'c'.repeat(40), operationIDs: [sha256('v1\0o1')], createdAt: 3 } },
      generations: { v1: 2 },
    });
    await fs.writeFile(path.join(store, 'records', `${key(projects.p1)}.json`), JSON.stringify(record));
    // p2: past the 16 MiB guard; p3: not version 1; p4: duplicate operation identifiers (verification fails).
    await fs.writeFile(path.join(store, 'records', `${key(projects.p2)}.json`), JSON.stringify({ ...v1Record(projects.p2), padding: 'x'.repeat(16 * 1024 * 1024 + 1) }));
    await fs.writeFile(path.join(store, 'records', `${key(projects.p3)}.json`), JSON.stringify({ record: { ...v1Record(projects.p3).record, version: 2 } }));
    const twice = { id: sha256('v4\0o1'), sessionID: 'v4', messageID: 'm1', callID: 'o1', state: 'unavailable', createdAt: 1 };
    await fs.writeFile(path.join(store, 'records', `${key(projects.p4)}.json`), JSON.stringify(v1Record(projects.p4, { sessions: [{ id: 'v4' }], operations: [twice, { ...twice }] })));
  },
  drive: async (rt, fx, { stage }) => {
    const dir = (name) => path.join(stage, name);
    await rt.call('registerSession', { directory: dir('p1'), sessionID: 'v1' });
    await rt.call('summaryPage', { directory: dir('p1'), rootSessionID: 'v1', revision: 'a'.repeat(64) });
    await rt.call('summarize', { directory: dir('p1'), rootSessionID: 'v1' });
    for (const name of ['p2', 'p3', 'p4']) await rt.call('registerSession', { directory: dir(name), sessionID: 'v1' });
    await rt.call('deleteSession', 'v4');
  },
};

// Pending captures left by other processes: dead, alive (the sleeper), and EPERM (pid 1).
const S12 = {
  id: 'S12', name: 'recovery', sleeper: true,
  fixture: async (stage, tools) => {
    await writeProject(stage, 'p', { 'a.txt': 'a\n' });
    await tools.prepareStore('S12');
  },
  prepare: async (rt, fx, { stage, setOwner }) => {
    const directory = path.join(stage, 'p');
    for (const callID of ['dead', 'live', 'eperm']) await rt.call('begin', { directory, sessionID: 's12', messageID: 'm1', callID, tool: 'bash' });
    await setOwner(directory, 's12', 'live', Number(process.env.CHANGES_SLEEPER_PID));
    await setOwner(directory, 's12', 'eperm', 1);
  },
  drive: async (rt, fx, { stage }) => {
    const directory = path.join(stage, 'p');
    await rt.call('registerSession', { directory, sessionID: 's12' });
    await rt.call('summarize', { directory, rootSessionID: 's12' });
    await fx.write('p/a.txt', 'a, after\n');
    await rt.call('finish', { directory, sessionID: 's12', messageID: 'm1', callID: 'live' });
    await rt.call('finish', { directory, sessionID: 's12', messageID: 'm1', callID: 'dead' });
    await rt.call('summarize', { directory, rootSessionID: 's12' });
  },
};

const S13 = {
  id: 'S13', name: 'contention', concurrent: true,
  fixture: async (stage) => { await writeProject(stage, 'p1', { 'a.txt': 'a\n' }); await writeProject(stage, 'p2', { 'b.txt': 'b\n' }); },
  drive: async (rt, fx, { stage }) => {
    const p1 = path.join(stage, 'p1'), p2 = path.join(stage, 'p2');
    const call = (directory, callID) => ({ directory, sessionID: 's13', messageID: 'm1', callID, tool: 'bash' });
    await rt.together([['begin', call(p1, 'c1')], ['begin', call(p2, 'c2')]]);
    await fx.write('p1/a.txt', 'a1\n');
    await fx.write('p2/b.txt', 'b1\n');
    await rt.together([['finish', call(p1, 'c1')], ['finish', call(p2, 'c2')]]);
    await rt.together([['recordReceipt', { ...call(p1, 'k1'), source: 'native-tool', tool: 'edit', files: [text('k.txt', null, 'k\n')] }],
      ['recordReceipt', { ...call(p2, 'k2'), source: 'native-tool', tool: 'edit', files: [text('l.txt', null, 'l\n')] }]]);
    // Queued on one directory: which enters the queue first races (each resolves its directory with Git first).
    await rt.together([['registerSession', { directory: p1, sessionID: 's13b' }], ['findCall', { directory: p1, sessionID: 's13', callID: 'c1' }],
      ['summarize', { directory: p1, rootSessionID: 's13' }]]);
    await rt.call('summarize', { directory: p1, rootSessionID: 's13' });
    await rt.call('drain');
  },
};

// A store written by today's JavaScript (the reference) in another process, then read and mutated.
const S14 = {
  id: 'S14', name: 'aged',
  options: { maintenanceLooseObjects: 40 },
  handlers: { previewOwned: proofOf, restoreOwned: restoreFiles({ 'p/a.txt': { before: 'a\n', after: 'a1\n' } }) },
  fixture: async (stage, tools) => { await writeProject(stage, 'p', { 'a.txt': 'a\n', 'b.txt': 'b\n' }); await tools.prepareStore('S14'); },
  prepare: async (rt, fx, { stage }) => {
    const directory = path.join(stage, 'p');
    await rt.call('registerSession', { directory, sessionID: 's14', userMessageID: 'u1' });
    await rt.call('recordReceipt', { directory, sessionID: 's14', messageID: 'm1', callID: 'k1', source: 'confined-execution', tool: 'edit', publicationSequence: 1,
      files: [text('a.txt', { bytes: Buffer.from('a\n'), mode: '100644' }, { bytes: Buffer.from('a1\n'), mode: '100644' })] });
    await rt.call('begin', { directory, sessionID: 's14', messageID: 'm1', callID: 'c1', tool: 'bash' });
    await fx.write('p/b.txt', 'b1\n');
    await rt.call('finish', { directory, sessionID: 's14', messageID: 'm1', callID: 'c1' });
    await fx.write('p/a.txt', 'a1\n');
    await rt.call('summarize', { directory, rootSessionID: 's14' });
  },
  drive: async (rt, fx, { stage }) => {
    const directory = path.join(stage, 'p');
    const summary = await rt.call('summarize', { directory, rootSessionID: 's14' });
    if (!summary.ok) return;
    await rt.call('diff', { directory, rootSessionID: 's14', revision: summary.value.revision, file: 'a.txt' });
    for (let index = 0; index < 3; index += 1) {
      await rt.call('begin', { directory, sessionID: 's14', messageID: 'm2', callID: `c${index + 2}`, tool: 'bash' });
      await fx.write(`p/new${index}.txt`, `${'n'.repeat(index + 1)}\n`);
      await rt.call('finish', { directory, sessionID: 's14', messageID: 'm2', callID: `c${index + 2}` });
    }
    const latest = await rt.call('summarize', { directory, rootSessionID: 's14' });
    if (!latest.ok) return;
    const preview = await rt.call('previewRestore', { directory, rootSessionID: 's14', summary: latest.value });
    await rt.call('restore', { directory, rootSessionID: 's14', revision: latest.value.revision, restoreProof: preview.value?.restoreProof });
    await rt.call('summarize', { directory, rootSessionID: 's14' });
  },
};

// The aged-profile corpus (scripts/opencode-v2-native/aged-profile-fixture.mjs) with its V1 change store, written by
// the corpus's own writer at the stage path, then migrated and read (plan package X2d-3a). Its session and revision
// names are the corpus's (AGED_CHANGE_SESSIONS, AGED_CHANGE_REVISION), written out here so this module imports no writer.
const AGED_ROOT = 'ses_aged_changes_root', AGED_CHILD = 'ses_aged_changes_child', AGED_REVISION = 'a9'.repeat(32);
const S15 = {
  id: 'S15', name: 'aged-v1',
  fixture: async (stage) => {
    referenceLib(); // the writer reuses this run's ledger reference checkout (named in the environment it inherits)
    await new Promise((resolve, reject) => {
      const child = fork(path.join(path.dirname(new URL(import.meta.url).pathname), 'aged-writer.mjs'), [stage, `--change-store=${path.join(stage, STORE)}`],
        { env: armEnvironment(stage), stdio: ['ignore', 'inherit', 'inherit', 'ipc'] });
      child.on('error', reject);
      child.on('exit', (code) => (code === 0 ? resolve() : reject(new Error(`aged writer exited ${code}`))));
    });
  },
  drive: async (rt, fx, { stage }) => {
    const directory = path.join(stage, 'project');
    await rt.call('registerSession', { directory, sessionID: AGED_ROOT });
    await rt.call('registerSession', { directory, sessionID: AGED_CHILD, parentID: AGED_ROOT, userMessageID: 'msg_aged_child_user' });
    await rt.call('registerSession', { directory, sessionID: AGED_CHILD, parentID: 'ses_other' });
    const page = await rt.call('summaryPage', { directory, rootSessionID: AGED_ROOT, revision: AGED_REVISION });
    await rt.call('summaryPage', { directory, rootSessionID: AGED_ROOT, revision: 'e9'.repeat(32) });
    await rt.call('summaryPage', { directory, rootSessionID: AGED_ROOT, revision: AGED_REVISION, cursor: `${AGED_REVISION}:1` });
    if (page.ok) await rt.call('diff', { directory, rootSessionID: AGED_ROOT, revision: AGED_REVISION, file: 'aged-change.txt' });
    await rt.call('findCall', { directory, sessionID: AGED_ROOT, callID: 'call_aged_edit' });
    await rt.call('historyState', { directory, sessionID: AGED_ROOT, state: { cursor: 'aged', complete: true, first: { id: 'msg_aged_user' } },
      messages: [{ id: 'msg_call_aged_edit', createdAt: 1, calls: ['call_aged_edit', 'call_aged_empty'] }] });
    await rt.call('unresolvedHistory', { directory, sessionID: AGED_ROOT });
    await rt.call('findCall', { directory, sessionID: AGED_ROOT, callID: 'call_aged_empty' });
  },
};

/**
 * One turn over names a locale and code units order differently (plan package
 * M1-U): shown, its Undo and Redo, each file's diff. The previous release's
 * stores hold such turns in the locale's order.
 */
const S16_FILES = { 'p/Zeta.txt': { before: 'z0\n', after: 'z1\n' }, 'p/_under.txt': { before: 'u0\n', after: null }, 'p/added.txt': { before: null, after: 'added\n' },
  'p/\u00e9t\u00e9.txt': { before: 'e0\n', after: 'e1\n' }, 'p/beta.txt': { before: 'b0\n', after: 'b1\n' } };
const S16 = {
  id: 'S16', name: 'restore-mixed-names',
  handlers: { previewOwned: proofOf, restoreOwned: restoreFiles(S16_FILES) },
  fixture: async (stage) => writeProject(stage, 'p', Object.fromEntries(Object.entries(S16_FILES).filter(([, sides]) => sides.before !== null).map(([file, sides]) => [file.slice(2), sides.before]))),
  drive: async (rt, fx, { stage }) => {
    const directory = path.join(stage, 'p'), state = (content) => (content === null ? null : { bytes: Buffer.from(content), mode: '100644' });
    await rt.call('registerSession', { directory, sessionID: 's16', userMessageID: 'u1' });
    await rt.call('recordReceipt', { directory, sessionID: 's16', messageID: 'm1', callID: 'k1', source: 'confined-execution', tool: 'edit', publicationSequence: 1,
      files: Object.entries(S16_FILES).map(([file, sides]) => text(file.slice(2), state(sides.before), state(sides.after))) });
    for (const [file, { after }] of Object.entries(S16_FILES)) await (after === null ? fx.remove(file) : fx.write(file, after));
    const shown = await rt.call('summarize', { directory, rootSessionID: 's16' });
    if (!shown.ok) return;
    for (const file of shown.value.files) await rt.call('diff', { directory, rootSessionID: 's16', revision: shown.value.revision, file: file.path });
    for (const redo of [false, true]) {
      const now = await rt.call('summarize', { directory, rootSessionID: 's16' });
      const preview = await rt.call('previewRestore', { directory, rootSessionID: 's16', summary: now.value });
      await rt.call('restore', { directory, rootSessionID: 's16', revision: now.value.revision, ...(redo ? { redo } : {}), restoreProof: preview.value?.restoreProof });
    }
    await rt.call('summarize', { directory, rootSessionID: 's16' });
  },
};

export const CHANGE_SCENARIOS = Object.freeze([S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13, S14, S15, S16]);
export const changeScenario = (name) => CHANGE_SCENARIOS.find((scenario) => scenario.name === name || scenario.id === name)
  ?? (() => { throw new Error(`unknown change scenario ${name}`); })();

/**
 * Crash points (file 36 §3.4). Each names a scenario, the call it crashes
 * (the `nth` call of `method`, counted from 1) and how: `ref` at the git
 * shim's state or tree-ref move (`phase`, `nth` move once armed), or
 * `command` before the nth Git command of that kind. `hold` (C10) stops the
 * holder inside the lock instead, and a second process waits for it.
 */
export const CRASH_POINTS = Object.freeze([
  { id: 'C1', scenario: 'S1', method: 'begin', nth: 1, shim: { phase: 'before', nth: 1 }, what: 'begin: capture trees pinned, before the state commit' },
  { id: 'C2', scenario: 'S1', method: 'finish', nth: 1, shim: { phase: 'before', nth: 1 }, what: 'finish: after the capture, before its commit' },
  { id: 'C3', scenario: 'S2', method: 'recordReceipts', nth: 1, shim: { phase: 'before', nth: 1 }, what: 'recordReceipts: before the batch commit' },
  { id: 'C4', scenario: 'S5', method: 'summarize', nth: 1, shim: { phase: 'before', nth: 1 }, what: 'summarize: before the commit of a new revision' },
  { id: 'C5', waived: 'the legacy restore path was deleted by X2d-0 (OD-2): restore without restoreOwned refuses before any write (S8)' },
  { id: 'C6', scenario: 'S7', method: 'restore', nth: 2, shim: { phase: 'before', nth: 1 }, what: 'restore (owned): after restoreOwned returned, before the generation commit (D9)' },
  { id: 'C7', scenario: 'S9', method: 'deleteSession', nth: 3, shim: { phase: 'after', nth: 1 }, what: 'deleteSession: after the commit, before rm -r of the project folder' },
  { id: 'C8', scenario: 'S10', method: 'finish', nth: 3, shim: { command: 'gc', nth: 1 }, what: 'collect: after the tree refs are deleted, before gc' },
  { id: 'C9', scenario: 'S11', method: 'registerSession', nth: 1, shim: { phase: 'after', nth: 1 }, what: 'migrate: after the commit, before verification' },
  { id: 'C10', scenario: 'S1', method: 'begin', nth: 2, shim: { phase: 'before', nth: 1, action: 'hold' }, hold: true, what: 'inside locks/<key>.lock: the holder killed, the next owner reclaims' },
  { id: 'C11', scenario: 'S6', method: 'diff', nth: 1, shim: { command: 'blob', nth: 1 }, what: 'diff: the cache file\'s temporary created, before `cat-file blob` writes the receipt patch into it (X2d-3a)' },
]);

/** The options of `changes.open` for a scenario on `stage`. */
export const changeOptions = (scenario, stage) => ({ directory: path.join(stage, STORE), ...scenario.options, observers: { ...OBSERVERS_ALL, ...scenario.options?.observers } });
/** A scenario's answer to a host observer (`undefined` when it names none). */
export const observerHandler = (scenario, observer) => scenario.handlers?.[observer] ?? (() => undefined);
