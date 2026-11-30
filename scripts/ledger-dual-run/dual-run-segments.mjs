// Segment replay (plan packages L3e to L3h, test side only): a native ledger
// that answers only the methods it ports (the read-only ones,
// `maintainLedger`, `warm`, `prewarmView`, `restoreForeign`,
// `previewFileRestore`, the lease methods and the revert, redo and
// file-restore transactions) takes over a ledger the JavaScript wrote.
//
// A recording is replayed on the product's worker up to a cut point; there a
// restart hands the stage to the next implementation, which replays only the
// ported calls of the rest of the recording (with the file actions and
// the scenario's own restarts). The reference is the same derived step list
// replayed with the product's worker on both sides of the cut. Both runs are
// compared as a dual run: every call (results, errors field by field, steps,
// journal records, progress, callbacks, observers, stream bytes and chunk
// sizes), every file of the stage, every reachable Git object, the state
// ref's history and the lock audit of each move, and the Git commands each
// run started (by the git shim's census; `cat-file` aside, see `gitCommands`). A call the implementation refuses as not ported
// (`mutation_method_unimplemented`) is not judged: it is counted and left out
// of the call comparison, and its row is inconclusive (never passed), with
// whatever else differed listed.
import { fork } from 'node:child_process';
import { createHash } from 'node:crypto';
import { readFileSync, realpathSync } from 'node:fs';
import fs from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { SERIAL_ATTEMPTS, compareRuns, dualRun, freshStage, parkStage } from './dual-run.mjs';
import { commitSignature, refMoves } from './dual-run-compare.mjs';
import { decodeValue } from './dual-run-codec.mjs';
import { readGitCensus, readGitLog } from './dual-run-git-shim.mjs';
import { createIdentityMap } from './dual-run-identity.mjs';
import { PRODUCT_LIB, armEnvironment, replayRecording, resultMessage } from './dual-run-runner.mjs';
import { gitIn, writeProject } from './dual-run-fixture.mjs';
import { copyOf, probeScenario } from './dual-run-scenarios.mjs';
import { runGit } from './dual-run-snapshot.mjs';

/** The read-only methods (the L3e set). */
export const READ_ONLY_METHODS = Object.freeze([
  'projectDirectories', 'projectDirectory', 'activeLeases', 'pendingCleanup', 'executionOutcomes', 'pendingTransactions',
  'nativeAdmissionState', 'nativeRemovals', 'nativeRemoval', 'nativeContinuations', 'nativeShellContinuations',
  'nativeExecutionContinuations', 'nativeTransactionHolds', 'nativeRetentionHolds', 'nativeShellJob', 'pendingPromptBoundary',
  'leaseForCall', 'viewFreshness', 'capturedSessionState', 'executionReceipt', 'drain',
]);
/** The methods of the maintenance family a segment replays too (plan package L3f). */
export const MAINTENANCE_METHODS = Object.freeze(['maintainLedger']);
/** The methods of the warm family (plan package L3f, second part: `warm` on the mutating core). */
export const WARM_METHODS = Object.freeze(['warm']);
/** The methods of the view standbys (plan package L3f, third part). */
export const VIEW_METHODS = Object.freeze(['prewarmView']);
/** The methods of reconciliation and restores (plan package L3f, third part: `restoreForeign` reaches `reconcile`, `previewFileRestore` `projection` and `activePathsFor`). */
export const RESTORE_METHODS = Object.freeze(['restoreForeign', 'previewFileRestore']);
/** The lease, view and publication methods (plan package L3g). */
export const LEASE_METHODS = Object.freeze(['registerPrompt', 'reservePromptBoundary', 'registerChild', 'reserve', 'prepare', 'begin',
  'claimLease', 'aliasCalls', 'cancelLease', 'cancelUnstartedCall', 'finish', 'cleanupLease']);
/** The revert, redo and file-restore transactions (plan package L3h, first part). */
export const TRANSACTION_METHODS = Object.freeze(['prepareRevert', 'settleRevert', 'prepareRedo', 'prepareFileRestore', 'transaction', 'updateTransaction']);
/** Every method the native ledger implements: what a segment replays after its cut. */
export const PORTED_METHODS = Object.freeze([...READ_ONLY_METHODS, ...MAINTENANCE_METHODS, ...WARM_METHODS, ...VIEW_METHODS, ...RESTORE_METHODS, ...LEASE_METHODS, ...TRANSACTION_METHODS]);
const PORTED = new Set(PORTED_METHODS);
/** Why a row is not judged when the candidate draws random identifiers where the reference drew seeded ones that reach disk. */
export const UNSEEDED_DRAWS = 'unseeded-draws';
/** Identifier sites whose values never reach rest (docs/TESTING.md, "Identifiers and time"). */
const TRANSIENT_SITES = new Set(['temporary', 'lock-owner']);

/**
 * The reference's draws of identifiers that reach disk in generations
 * `from` and later (a `LEDGER_DUAL_RUN_ID_CENSUS` file: site, call, n and the
 * generation's seed `<seed>:<generation>` per line).
 */
export function seededDraws(file, from) {
  let text = '';
  try { text = readFileSync(file, 'utf8'); } catch { return 0; }
  let count = 0;
  for (const line of text.split('\n')) {
    const [site, , , seed] = line.split('\t');
    if (!site || TRANSIENT_SITES.has(site)) continue;
    const generation = Number(seed?.slice(seed.lastIndexOf(':') + 1));
    if (Number.isInteger(generation) && generation >= from) count += 1;
  }
  return count;
}

/** The code a ledger refuses a method it does not implement with. */
export const UNPORTED_CODE = 'mutation_method_unimplemented';

/**
 * Scenarios of the segment replay only: what a read-only call does to a
 * project the ledger has not seen, and what it refuses. Recorded through
 * the product host like any other; at cut 1 the implementation makes every
 * call.
 */
const here = path.dirname(fileURLToPath(import.meta.url));

/** A ledger as older hosts left it (inline baselines, stored closures), written by the product at the stage path. */
const compactionFixture = async (stage) => {
  await new Promise((resolve, reject) => {
    const child = fork(path.join(here, 'compaction-writer.mjs'), [stage], { env: armEnvironment(stage, { DEVRYAN_LEDGER_WORKER: '0' }), stdio: ['ignore', 'inherit', 'inherit', 'ipc'] });
    child.on('exit', (code) => (code === 0 ? resolve() : reject(new Error(`compaction writer exited ${code}`))));
  });
};

/** `count` lines of `text` replaced by tagged ones, spread over the file. */
const replaceLines = (text, count, tag) => {
  const lines = text.split('\n');
  for (let index = 0; index < count; index += 1) lines.splice(Math.floor(((index + 1) * lines.length) / (count + 1)), 1, `// ${tag} ${index}`);
  return lines.join('\n');
};

/** A small project with dependency inputs beside it, and a directory outside any repository. */
const warmFixture = async (stage) => {
  const project = path.join(stage, 'project');
  await writeProject(project, { size: 'small' });
  for (const file of ['node_modules/dep/index.js', '.venv/lib/site.py', 'src/m1/__pycache__/f1.pyc', 'ignored/deeper/more.txt']) {
    await fs.mkdir(path.dirname(path.join(project, file)), { recursive: true });
    await fs.writeFile(path.join(project, file), `${file}\n`);
  }
  await fs.mkdir(path.join(stage, 'plain'), { recursive: true });
  await fs.writeFile(path.join(stage, 'plain', 'note.txt'), 'outside any repository\n');
};

/** A small project, a repository of one file and a directory outside any repository. */
const prewarmFixture = async (stage) => {
  await writeProject(path.join(stage, 'project'), { size: 'small' });
  const single = path.join(stage, 'single');
  await fs.mkdir(single, { recursive: true });
  gitIn(single, ['init', '--quiet', '--template=', '-b', 'main']);
  await fs.writeFile(path.join(single, 'only.txt'), 'the only file\n');
  await fs.mkdir(path.join(stage, 'plain'), { recursive: true });
  await fs.writeFile(path.join(stage, 'plain', 'note.txt'), 'outside any repository\n');
};

/** A small project whose dependency input is linked through a module overlay, and whose `.artifacts/` Git ignores (committed). */
const leaseFixture = async (stage) => {
  const project = path.join(stage, 'project');
  await writeProject(project, { size: 'small' });
  for (const file of ['node_modules/dep/index.js', 'node_modules/dep/package.json', 'node_modules/.vite/cached.js']) {
    await fs.mkdir(path.dirname(path.join(project, file)), { recursive: true });
    await fs.writeFile(path.join(project, file), `${file}\n`);
  }
  await fs.appendFile(path.join(project, '.gitignore'), '.artifacts/\nnode_modules/\n');
  gitIn(project, ['add', '-A']);
  gitIn(project, ['commit', '--quiet', '-m', 'ignore the artifacts and the dependencies']);
};

/** A content object of a project's ledger, by the bytes it holds (the root is the hash of the project's real path). */
const objectOf = (s, project, bytes) => path.join(s.storage, createHash('sha256').update(realpathSync(project)).digest('hex'), 'objects', createHash('sha256').update(bytes).digest('hex'));

/** A confined edit published and cleaned: the prompt, the lease begun, claimed, edited in its view, terminated, finished and cleaned. */
const leaseEdit = async (s, label, { session = 's1', user, call, change, extra = {} }) => {
  const directory = s.project;
  await s.call(`${label}:prompt`, 'registerPrompt', { directory, sessionID: session, userMessageID: user, ...(extra.parentID ? { parentID: extra.parentID } : {}) });
  const lease = await s.call(`${label}:begin`, 'begin', { directory, sessionID: session, userMessageID: user, messageID: `${user}-assistant`, callID: call, kind: 'process', ...extra });
  await s.call(`${label}:claim`, 'claimLease', { directory, token: lease.token, kind: 'process' });
  await change(lease.workingDirectory);
  await s.terminate(lease);
  await s.call(`${label}:finish`, 'finish', { directory, token: lease.token });
  await s.call(`${label}:cleanup`, 'cleanupLease', { directory, token: lease.token });
  return lease;
};

export const SEGMENT_SCENARIOS = Object.freeze([
  {
    name: 'segment-edges',
    description: 'Read-only calls on a fresh project (evidence queries leave no ledger, locked reads make one, a failed read leaves an empty one), a subdirectory, a symbolic link and a moved repository (the resolver\'s cache), and every refusal of an input.',
    fixture: async (stage) => { await writeProject(path.join(stage, 'project'), { size: 'tiny' }); },
    async script(s) {
      const sub = path.join(s.project, 'src');
      const at = (directory, extra = {}) => ({ directory, sessionID: 's1', ...extra });
      await s.call('captured-fresh', 'capturedSessionState', at(s.project));
      await s.call('outcomes-fresh', 'executionOutcomes', at(s.project, { calls: [{ messageID: 'm1', callID: 'c1' }] }));
      await s.call('boundary-fresh', 'pendingPromptBoundary', at(s.project, { userMessageID: 'u1' }));
      await s.attempt('receipt-fresh', 'executionReceipt', { directory: s.project, token: 't-none' });
      await s.call('leases-fresh', 'activeLeases', { directory: s.project });
      await s.call('project-sub', 'projectDirectory', { directory: sub });
      await s.call('captured-sub', 'capturedSessionState', at(sub));
      await s.fs.symlink(s.project, path.join(s.stage, 'project-link'));
      await s.call('project-link', 'projectDirectory', { directory: path.join(s.stage, 'project-link') });
      await s.attempt('no-directory', 'activeLeases', {});
      await s.attempt('no-input', 'pendingCleanup');
      await s.attempt('missing-directory', 'activeLeases', { directory: path.join(s.stage, 'missing') });
      await s.attempt('admission-invalid', 'nativeAdmissionState', at(s.project, { sessionID: '' }));
      await s.attempt('receipt-no-token', 'executionReceipt', { directory: s.project });
      await s.attempt('shell-job-invalid', 'nativeShellJob', at(s.project, { jobID: '' }));
      await s.attempt('shell-job-unknown', 'nativeShellJob', at(s.project, { jobID: 'j1' }));
      await s.attempt('outcomes-invalid', 'executionOutcomes', at(s.project, { calls: 'x' }));
      await s.attempt('removal-no-id', 'nativeRemoval', { directory: s.project });
      await s.call('lease-for-call-absent', 'leaseForCall', at(s.project, { callID: 'c1' }));
      await s.call('freshness-none', 'viewFreshness', { directory: s.project, token: 't1' });
      await s.call('admission', 'nativeAdmissionState', at(s.project));
      await s.call('continuations', 'nativeContinuations', at(s.project));
      await s.call('shell-continuations', 'nativeShellContinuations', { directory: s.project });
      await s.call('execution-continuations', 'nativeExecutionContinuations', { directory: s.project });
      await s.call('transaction-holds', 'nativeTransactionHolds', { directory: s.project, ownerID: 'o1' });
      await s.call('retention-holds', 'nativeRetentionHolds', { directory: s.project, ownerID: 'o1' });
      await s.call('removals', 'nativeRemovals', { directory: s.project });
      await s.call('removal', 'nativeRemoval', { directory: s.project, intentID: 'i1' });
      await s.call('pending', 'pendingTransactions', { directory: s.project });
      await s.call('cleanup', 'pendingCleanup', { directory: s.project });
      await s.call('directories', 'projectDirectories');
      // The repository moves away: a cached answer must not outlive the project's `.git`.
      await s.fs.rename(path.join(s.project, '.git'), path.join(s.stage, 'moved-git'));
      await s.call('captured-sub-moved', 'capturedSessionState', at(sub));
      await s.call('project-sub-moved', 'projectDirectory', { directory: sub });
      await s.fs.rename(path.join(s.stage, 'moved-git'), path.join(s.project, '.git'));
      await s.call('project-sub-back', 'projectDirectory', { directory: sub });
      await s.call('directories-after', 'projectDirectories');
    },
  },
  {
    name: 'segment-warm',
    description: 'The warm family on the mutating core: every refusal of an input, a directory outside Git, the listing budget, a first build in install batches of 9 (carried state, the batch gap), dependency inputs and ignored directories, a second warm that finds the build, outside edits (hunks, append, create, delete, mode, same bytes rewritten, a link retargeted, binary content) recorded by a refresh warm, the complexity guard past its warning and its ceiling after the ancestry stamp, the byte budget, and a warm from a subdirectory.',
    fixture: warmFixture,
    options: { batching: { install: 5, initialInstall: 9 }, complexity: { warnEntries: 3, warnBytes: 16 * 1024 * 1024, ceilingEntries: 6, ceilingBytes: 64 * 1024 * 1024 } },
    async script(s) {
      const at = (extra = {}) => ({ directory: s.project, ...extra });
      const file = (name) => path.join(s.project, name);
      await s.attempt('warm-refresh-invalid', 'warm', at({ refresh: 'yes' }));
      await s.attempt('warm-files-invalid', 'warm', at({ maxFiles: 0 }));
      await s.attempt('warm-files-over', 'warm', at({ maxFiles: 20_001 }));
      await s.attempt('warm-bytes-invalid', 'warm', at({ maxBytes: 1.5 }));
      await s.attempt('warm-null', 'warm', null);
      await s.attempt('warm-no-input', 'warm');
      await s.attempt('warm-missing', 'warm', { directory: path.join(s.stage, 'missing') });
      await s.call('warm-plain', 'warm', { directory: path.join(s.stage, 'plain') });
      await s.call('warm-listing-budget', 'warm', at({ maxFiles: 3 }));
      await s.call('warm', 'warm', at());
      await s.call('warm-again', 'warm', at());
      await s.call('directories', 'projectDirectories');
      const shared = file('src/m0/f0.js');
      await s.fs.write(shared, replaceLines((await s.fs.read(shared)).toString('latin1'), 3, 'outside'));
      await s.fs.append(file('src/m2/f2.js'), '// appended outside\n');
      for (const name of ['src/created.js', 'src/created-2.js', 'docs/created-3.md', 'tools/created-4.sh']) await s.fs.write(file(name), `// ${name}\n`);
      await s.fs.rm(file('src/m3/f3.js'));
      await s.fs.chmod(file('src/m4/f4.js'), 0o755);
      await s.fs.write(file('src/m5/f5.js'), await s.fs.read(file('src/m5/f5.js')));
      await s.fs.rm(file('links/to-file'));
      await s.fs.symlink('../src/m6/f6.js', file('links/to-file'));
      await s.fs.write(file('assets/blob-0.bin'), Buffer.from([0, 1, 2, 3, 0, 255]));
      await s.call('warm-refresh', 'warm', at({ refresh: true }));
      // The ancestry stamp lets the complexity ceiling take effect.
      await s.call('maintain', 'maintainLedger', at());
      await s.call('maintain-drain', 'drain');
      for (let round = 1; round <= 3; round += 1) {
        await s.fs.write(shared, replaceLines((await s.fs.read(shared)).toString('latin1'), 4, `round ${round}`));
        // Documents a later call created, changed together: their records are numbered in key order.
        if (round === 1) for (const name of ['src/created.js', 'src/created-2.js', 'docs/created-3.md', 'tools/created-4.sh']) await s.fs.append(file(name), '// changed\n');
        await s.call(`warm-round-${round}`, 'warm', at({ refresh: true }));
      }
      await s.fs.append(file('src/m7/f7.js'), '// past the byte budget\n');
      await s.call('warm-bytes-budget', 'warm', at({ refresh: true, maxBytes: 1 }));
      // Two warms issued together are not replayed: which one runs the pass and which joins it
      // follows the order their Git listings finish in, which no implementation decides.
      await s.fs.append(file('src/m8/f8.js'), '// changed again\n');
      await s.call('warm-after', 'warm', at({ refresh: true }));
      await s.fs.append(file('src/m9/f9.js'), '// from a subdirectory\n');
      await s.call('warm-sub', 'warm', { directory: path.join(s.project, 'src'), refresh: true });
      await s.call('leases', 'activeLeases', at());
    },
  },
  {
    name: 'segment-prewarm',
    description: 'Standby views materialized ahead of a first preparation: every refusal of an input, a project with no ledger and a directory outside Git, a standby after a warm (an executable, a deleted file, links left to the preparation), a second prewarm of the session, one from a subdirectory, the standby limit across thirteen sessions (the oldest retired), a corrupted content object (the partial view retired, the failure a diagnostic), each followed by drain.',
    fixture: prewarmFixture,
    async script(s) {
      const at = (sessionID, directory = s.project) => ({ directory, sessionID });
      const file = (name) => path.join(s.project, name);
      await s.attempt('prewarm-null', 'prewarmView', null);
      await s.attempt('prewarm-no-input', 'prewarmView');
      await s.attempt('prewarm-invalid', 'prewarmView', at(''));
      await s.attempt('prewarm-nul', 'prewarmView', at('s\0'));
      await s.attempt('prewarm-missing', 'prewarmView', at('s1', path.join(s.stage, 'missing')));
      await s.attempt('prewarm-no-directory', 'prewarmView', { sessionID: 's1' });
      await s.call('prewarm-absent', 'prewarmView', at('s1'));
      await s.call('prewarm-plain', 'prewarmView', at('s1', path.join(s.stage, 'plain')));
      await s.call('warm', 'warm', { directory: s.project });
      await s.fs.rm(file('src/m3/f3.js'));
      await s.fs.chmod(file('src/m4/f4.js'), 0o755);
      await s.fs.append(file('src/m5/f5.js'), '// changed before the standby\n');
      await s.call('warm-refresh', 'warm', { directory: s.project, refresh: true });
      await s.call('prewarm', 'prewarmView', at('s1'));
      await s.call('prewarm-again', 'prewarmView', at('s1'));
      await s.call('prewarm-sub', 'prewarmView', at('s2', path.join(s.project, 'src')));
      await s.call('drain', 'drain');
      for (let index = 3; index <= 13; index += 1) await s.call(`prewarm-s${index}`, 'prewarmView', at(`s${index}`));
      await s.call('drain-limit', 'drain');
      // One file, so the failure stands at the same copy in every run.
      const single = path.join(s.stage, 'single');
      await s.call('warm-single', 'warm', { directory: single });
      await s.fs.write(objectOf(s, single, await s.fs.read(path.join(single, 'only.txt'))), 'not the content any more\n');
      await s.call('project-single', 'projectDirectory', { directory: single });
      await s.attempt('prewarm-corrupt', 'prewarmView', at('s1', single));
      await s.call('drain-corrupt', 'drain');
      await s.call('leases', 'activeLeases', { directory: s.project });
    },
  },
  {
    name: 'segment-restore',
    description: 'Compare-and-swap restoration of foreign content, reconciled into the ledger: every refusal of an input, an empty list, a tracked file modified (an outside operation), a new file and a new link and executable (no document yet), a tracked file deleted, a conflict, the same call again (unchanged), seventy files in one call (the 64-file yield), a restore into a project with no ledger, and a warm that finds nothing left to record.',
    fixture: async (stage) => { await writeProject(path.join(stage, 'project'), { size: 'small' }); },
    async script(s) {
      const at = (files) => ({ directory: s.project, files });
      const side = (bytes, mode = '100644') => ({ mode, bytes: Buffer.from(bytes) });
      const read = (name) => s.fs.read(path.join(s.project, name));
      await s.attempt('restore-null', 'restoreForeign', null);
      await s.attempt('restore-no-directory', 'restoreForeign', { files: [] });
      await s.attempt('restore-unsafe', 'restoreForeign', at([{ path: '../outside.txt', expected: null, target: side('x\n') }]));
      await s.attempt('restore-no-path', 'restoreForeign', at([null]));
      await s.call('restore-fresh', 'restoreForeign', at([{ path: 'fresh/added.txt', expected: null, target: side('restored before any ledger\n') }]));
      await s.call('restore-empty', 'restoreForeign', { directory: s.project });
      await s.call('warm', 'warm', { directory: s.project, refresh: true });
      const changes = [
        { path: 'src/m0/f0.js', expected: side(await read('src/m0/f0.js')), target: side('// restored by the host\n') },
        { path: 'foreign/added.txt', expected: null, target: side('restored by the host\n') },
        { path: 'foreign/run.sh', expected: null, target: side('#!/bin/sh\necho restored\n', '100755') },
        { path: 'foreign/link', expected: null, target: side('../src/m1/f1.js', '120000') },
        { path: 'src/m2/f2.js', expected: side(await read('src/m2/f2.js')), target: null },
        { path: 'src/m3/f3.js', expected: side('not what is there\n'), target: side('never written\n') },
      ];
      await s.call('restore', 'restoreForeign', at(changes));
      await s.call('restore-again', 'restoreForeign', at(changes));
      await s.call('restore-many', 'restoreForeign', at(Array.from({ length: 70 }, (_, index) => ({ path: `many/f${index}.txt`, expected: null, target: side(`file ${index}\n`) }))));
      await s.call('warm-after', 'warm', { directory: s.project, refresh: true });
      await s.call('leases', 'activeLeases', { directory: s.project });
    },
  },
  {
    name: 'segment-preview',
    description: 'File-restore proofs over confined edits the JavaScript published: a project with no ledger, every refusal of a selection (no calls, an unknown call, a message that is not the lease\'s), one call\'s proof (an append; a created and a deleted file; a binary write), a call a later edit built on, two calls together, a redo, and an outside edit not yet recorded (working_tree_changed).',
    fixture: async (stage) => { await writeProject(path.join(stage, 'project'), { size: 'small' }); },
    async script(s) {
      const directory = s.project;
      const call = (user, id, messageID = `${user}-assistant`) => ({ sessionID: 's1', messageID, callID: id });
      const selection = (revision, calls, extra = {}) => ({ directory, sessionID: 's1', revision, calls, ...extra });
      const edit = async (label, user, id, change) => {
        await s.call(`${label}:prompt`, 'registerPrompt', { directory, sessionID: 's1', userMessageID: user });
        const lease = await s.call(`${label}:begin`, 'begin', { directory, sessionID: 's1', userMessageID: user, messageID: `${user}-assistant`, callID: id });
        await s.call(`${label}:claim`, 'claimLease', { directory, token: lease.token, kind: 'process' });
        await change(lease.workingDirectory);
        await s.terminate(lease);
        await s.call(`${label}:finish`, 'finish', { directory, token: lease.token });
        await s.call(`${label}:cleanup`, 'cleanupLease', { directory, token: lease.token });
      };
      await s.attempt('preview-absent', 'previewFileRestore', selection('r0', [call('u1', 'c1')]));
      await s.attempt('preview-null', 'previewFileRestore', null);
      await edit('first', 'u1', 'c1', (view) => s.fs.append(path.join(view, 'src/m7/f7.js'), '// first\n'));
      await edit('second', 'u2', 'c2', (view) => s.fs.append(path.join(view, 'src/m7/f7.js'), '// second, on the first\n'));
      await edit('third', 'u3', 'c3', async (view) => {
        await s.fs.write(path.join(view, 'src/created.js'), '// created by the third\n');
        await s.fs.rm(path.join(view, 'src/m8/f8.js'));
        await s.fs.write(path.join(view, 'assets/blob-0.bin'), Buffer.from([0, 1, 2, 0, 255, 254]));
      });
      await s.attempt('preview-no-calls', 'previewFileRestore', selection('r1', []));
      await s.attempt('preview-bad-call', 'previewFileRestore', selection('r1', [{ sessionID: 's1', callID: 'c1' }]));
      await s.attempt('preview-unknown', 'previewFileRestore', selection('r1', [call('u9', 'c9')]));
      await s.attempt('preview-mismatch', 'previewFileRestore', selection('r1', [call('u1', 'c1', 'other-assistant')]));
      await s.call('preview-second', 'previewFileRestore', selection('r2', [call('u2', 'c2')]));
      await s.attempt('preview-first', 'previewFileRestore', selection('r3', [call('u1', 'c1')]));
      await s.call('preview-third', 'previewFileRestore', selection('r4', [call('u3', 'c3')]));
      await s.call('preview-both', 'previewFileRestore', selection('r5', [call('u3', 'c3'), call('u2', 'c2')]));
      await s.call('preview-redo', 'previewFileRestore', selection('r6', [call('u2', 'c2')], { redo: true }));
      const created = await s.fs.read(path.join(s.project, 'src/created.js'));
      await s.fs.append(path.join(s.project, 'src/created.js'), '// outside, not yet recorded\n');
      await s.call('project-again', 'projectDirectory', { directory });
      await s.attempt('preview-changed', 'previewFileRestore', selection('r7', [call('u3', 'c3')]));
      // The bytes put back: every proof above holds again for the ledger as it ends (the differential checks them on the product).
      await s.fs.write(path.join(s.project, 'src/created.js'), created);
      // A standby of the published files: the third edit's deletion is a document published as deleted.
      await s.call('prewarm-after-edits', 'prewarmView', { directory, sessionID: 's1' });
      await s.call('leases', 'activeLeases', { directory });
    },
  },
  {
    name: 'segment-lease',
    description: 'The confined lease end to end: every refusal of a reservation, calls on a project with no ledger, a first build inside the first preparation (dependency input through the module overlay), the lease taken, claimed and published with every kind of change (hunks, append, add, delete, mode, a new and a retargeted link, binary content), the same calls again, its view parked; a second lease that adopts the standby and publishes a rename receipt; a third that meets an outside edit (a conflict, published partial); cleanup and the lease lists.',
    fixture: leaseFixture,
    async script(s) {
      const directory = s.project;
      const scope = (user, call, extra = {}) => ({ directory, sessionID: 's1', userMessageID: user, messageID: `${user}-assistant`, callID: call, ...extra });
      const token = (lease) => ({ directory, token: lease.token });
      const inView = (lease, file) => path.join(lease.workingDirectory, file);
      await s.attempt('prompt-null', 'registerPrompt', null);
      await s.attempt('finish-null', 'finish', null);
      await s.attempt('finish-absent', 'finish', { directory, token: 't-none' });
      await s.call('cleanup-absent', 'cleanupLease', { directory, token: 't-none' });
      await s.attempt('claim-absent', 'claimLease', { directory, token: 't-none', kind: 'process' });
      await s.attempt('cancel-absent', 'cancelLease', { directory, token: 't-none' });
      await s.attempt('prompt-invalid', 'registerPrompt', { directory, sessionID: '', userMessageID: 'u1' });
      await s.attempt('reserve-invalid', 'reserve', scope('u1', ''));
      await s.attempt('reserve-fingerprint', 'reserve', scope('u1', 'c1', { executionFingerprint: 'not-hex' }));
      await s.attempt('reserve-policy', 'reserve', scope('u1', 'c1', { publicationPolicy: 'other' }));
      await s.attempt('reserve-policy-control', 'reserve', scope('u1', 'c1', { kind: 'control', publicationPolicy: 'context-images' }));
      await s.attempt('reserve-interview-path', 'reserve', scope('u1', 'c1', { publicationPolicy: 'interview-document', publicationPath: 'notes.txt' }));
      await s.attempt('reserve-path-alone', 'reserve', scope('u1', 'c1', { publicationPath: 'notes.md' }));
      await s.attempt('reserve-read-only-control', 'reserve', scope('u1', 'c1', { kind: 'control', preparation: 'read-only' }));
      await s.attempt('reserve-attempt', 'reserve', scope('u1', 'c1', { attempt: { state: 'other' } }));
      await s.call('prompt', 'registerPrompt', { directory, sessionID: 's1', userMessageID: 'u1' });
      const first = await s.call('first:begin', 'begin', scope('u1', 'c1', { kind: 'process', executionFingerprint: 'a'.repeat(64), ownerID: 'o1', attempt: { taskId: 't1', leaseToken: 'l1' } }));
      await s.call('first:begin-again', 'begin', scope('u1', 'c1', { kind: 'process', executionFingerprint: 'a'.repeat(64), ownerID: 'o1', attempt: { taskId: 't1', leaseToken: 'l1' } }));
      await s.attempt('first:begin-mismatch', 'begin', scope('u1', 'c1', { kind: 'process' }));
      await s.call('first:freshness', 'viewFreshness', token(first));
      await s.attempt('first:claim-other', 'claimLease', { ...token(first), kind: 'other' });
      await s.call('first:claim', 'claimLease', { ...token(first), kind: 'process' });
      await s.attempt('first:claim-twice', 'claimLease', { ...token(first), kind: 'process' });
      const shared = inView(first, 'src/m0/f0.js');
      await s.fs.write(shared, replaceLines((await s.fs.read(shared)).toString('latin1'), 3, 'first'));
      await s.fs.append(inView(first, 'src/m1/f1.js'), '// appended by the first lease\n');
      await s.fs.write(inView(first, 'src/added/new.js'), '// added by the first lease\n');
      await s.fs.rm(inView(first, 'src/m2/f2.js'));
      await s.fs.chmod(inView(first, 'src/m3/f3.js'), 0o755);
      await s.fs.symlink('../src/m4/f4.js', inView(first, 'links/new-link'));
      await s.fs.rm(inView(first, 'links/to-file'));
      await s.fs.symlink('../src/m5/f5.js', inView(first, 'links/to-file'));
      await s.fs.write(inView(first, 'assets/blob-0.bin'), Buffer.from([0, 9, 8, 0, 255]));
      await s.terminate(first);
      await s.call('first:cleanup-early', 'cleanupLease', token(first));
      await s.call('first:finish', 'finish', token(first));
      await s.call('first:finish-again', 'finish', token(first));
      await s.call('first:receipt', 'executionReceipt', token(first));
      await s.call('first:cleanup', 'cleanupLease', token(first));
      await s.call('first:cleanup-again', 'cleanupLease', token(first));
      await s.call('prompt-2', 'registerPrompt', { directory, sessionID: 's1', userMessageID: 'u2' });
      const second = await s.call('second:begin', 'begin', scope('u2', 'c2', { kind: 'process' }));
      await s.call('second:claim', 'claimLease', { ...token(second), kind: 'process' });
      await s.fs.rename(inView(second, 'src/m6/f6.js'), inView(second, 'src/moved/f6.js'));
      await s.fs.append(inView(second, 'src/m7/f7.js'), '// changed by the second lease\n');
      await s.terminate(second);
      await s.attempt('second:finish-bad-rename', 'finish', { ...token(second), renames: [{ from: 'src/m6/f6.js', to: 'src/m6/f6.js' }] });
      await s.call('second:finish', 'finish', { ...token(second), renames: [{ from: 'src/m6/f6.js', to: 'src/moved/f6.js' }] });
      await s.call('second:cleanup', 'cleanupLease', token(second));
      await s.call('prompt-3', 'registerPrompt', { directory, sessionID: 's1', userMessageID: 'u3' });
      const third = await s.call('third:begin', 'begin', scope('u3', 'c3', { kind: 'process' }));
      await s.call('third:claim', 'claimLease', { ...token(third), kind: 'process' });
      await s.fs.write(inView(third, 'src/m8/f8.js'), '// the third lease\'s version\n');
      await s.fs.append(inView(third, 'src/m9/f9.js'), '// the third lease, unopposed\n');
      await s.fs.write(path.join(directory, 'src/m8/f8.js'), '// an outside version, written meanwhile\n');
      // Whole content changed on both sides: a conflict, withheld from the receipt.
      await s.fs.write(inView(third, 'assets/blob-1.bin'), Buffer.from([0, 1, 1, 0, 3]));
      await s.fs.write(path.join(directory, 'assets/blob-1.bin'), Buffer.from([0, 2, 2, 0, 4]));
      await s.terminate(third);
      await s.call('third:finish', 'finish', token(third));
      await s.call('third:receipt', 'executionReceipt', token(third));
      await s.call('third:cleanup', 'cleanupLease', token(third));
      await s.call('outcomes', 'executionOutcomes', { directory, sessionID: 's1', calls: [{ messageID: 'u1-assistant', callID: 'c1' }, { messageID: 'u3-assistant', callID: 'c3' }] });
      await s.call('drain', 'drain');
      await s.call('leases', 'activeLeases', { directory });
      await s.call('pending-cleanup', 'pendingCleanup', { directory });
    },
  },
  {
    name: 'segment-lease-kinds',
    description: 'The other lease kinds: a control lease published with a reviewed effect, refused an untrusted one, reattached and cleaned; a read-only process lease; cancellations (by the operator, an invalid stopper, before start with and without a reservation, an unstarted cancel of a ready lease); a reservation prepared through the seam, aliased and published; a child session registered from the parent\'s call, its own lease and a refused unknown call; a provisional prompt boundary promoted by proof.',
    fixture: async (stage) => { await writeProject(path.join(stage, 'project'), { size: 'tiny' }); },
    async script(s) {
      const directory = s.project;
      const scope = (user, call, extra = {}) => ({ directory, sessionID: 's1', userMessageID: user, messageID: `${user}-assistant`, callID: call, ...extra });
      const token = (lease) => ({ directory, token: lease.token });
      const origin = { kind: 'native', id: 'opencode.tool.read', manifestDigest: 'b'.repeat(64), capabilities: ['read'] };
      await s.call('prompt-4', 'registerPrompt', { directory, sessionID: 's1', userMessageID: 'u4' });
      const control = await s.call('control:begin', 'begin', scope('u4', 'c4', { kind: 'control' }));
      await s.attempt('control:claim-process', 'claimLease', { ...token(control), kind: 'process' });
      await s.call('control:claim', 'claimLease', { ...token(control), kind: 'control' });
      await s.call('control:finish', 'finish', { ...token(control), effect: { tool: 'read', origin, reviewedOrigin: origin } });
      await s.call('control:reattach', 'claimLease', { ...token(control), kind: 'control', reattach: true });
      await s.call('control:cleanup', 'cleanupLease', token(control));
      await s.call('prompt-5', 'registerPrompt', { directory, sessionID: 's1', userMessageID: 'u5' });
      const untrusted = await s.call('untrusted:begin', 'begin', scope('u5', 'c5', { kind: 'control' }));
      await s.call('untrusted:claim', 'claimLease', { ...token(untrusted), kind: 'control' });
      await s.attempt('untrusted:finish', 'finish', { ...token(untrusted), effect: { tool: 'bash', origin, reviewedOrigin: origin } });
      await s.attempt('untrusted:cancel-invalid', 'cancelLease', { ...token(untrusted), stoppedBy: 'someone' });
      await s.call('untrusted:cancel', 'cancelLease', { ...token(untrusted), stoppedBy: 'operator' });
      await s.call('untrusted:cleanup', 'cleanupLease', token(untrusted));
      await s.call('prompt-6', 'registerPrompt', { directory, sessionID: 's1', userMessageID: 'u6' });
      const readOnly = await s.call('read-only:begin', 'begin', scope('u6', 'c6', { kind: 'process', preparation: 'read-only' }));
      await s.attempt('read-only:claim-control', 'claimLease', { ...token(readOnly), kind: 'control' });
      await s.call('read-only:claim', 'claimLease', { ...token(readOnly), kind: 'process' });
      await s.terminate(readOnly);
      await s.call('read-only:finish', 'finish', token(readOnly));
      await s.call('read-only:cleanup', 'cleanupLease', token(readOnly));
      await s.call('unstarted', 'cancelUnstartedCall', { ...scope('u7', 'c7'), requireAbsent: true });
      await s.attempt('unstarted:begin', 'begin', scope('u7', 'c7', { kind: 'process' }));
      await s.attempt('unstarted:other-message', 'cancelUnstartedCall', { ...scope('u7', 'c7'), messageID: 'other', requireAbsent: true });
      await s.call('prompt-8', 'registerPrompt', { directory, sessionID: 's1', userMessageID: 'u8' });
      const ready = await s.call('ready:begin', 'begin', scope('u8', 'c8', { kind: 'process' }));
      await s.attempt('ready:unstarted-absent', 'cancelUnstartedCall', { ...scope('u8', 'c8'), requireAbsent: true });
      await s.call('ready:unstarted', 'cancelUnstartedCall', { ...scope('u8', 'c8'), token: ready.token });
      await s.attempt('ready:finish', 'finish', token(ready));
      await s.call('ready:cleanup', 'cleanupLease', token(ready));
      await s.call('prompt-9', 'registerPrompt', { directory, sessionID: 's1', userMessageID: 'u9' });
      const reserved = await s.call('seam:reserve', 'reserve', scope('u9', 'c9', { kind: 'process' }));
      const prepared = await s.call('seam:prepare', 'prepare', reserved);
      await s.call('seam:prepare-again', 'prepare', prepared);
      await s.attempt('seam:prepare-null', 'prepare', null);
      await s.call('seam:alias', 'aliasCalls', { ...token(prepared), calls: ['c9-provider'] });
      await s.attempt('seam:alias-invalid', 'aliasCalls', { ...token(prepared), calls: [''] });
      await s.call('seam:lease-for-alias', 'leaseForCall', { directory, sessionID: 's1', callID: 'c9-provider' });
      await s.call('seam:claim', 'claimLease', { ...token(prepared), kind: 'process' });
      await s.fs.append(path.join(prepared.workingDirectory, 'src/m0/f0.js'), '// prepared through the seam\n');
      await s.terminate(prepared);
      await s.call('seam:finish', 'finish', token(prepared));
      await s.call('seam:cleanup', 'cleanupLease', token(prepared));
      await s.attempt('child:unknown-call', 'registerChild', { directory, sessionID: 'k1', parentID: 's1', parentCallID: 'c-unknown' });
      await s.call('child:register', 'registerChild', { directory, sessionID: 'k1', parentID: 's1', parentCallID: 'c9' });
      await s.call('child:prompt', 'registerPrompt', { directory, sessionID: 'k1', userMessageID: 'k-u1', parentID: 's1' });
      const child = await s.call('child:begin', 'begin', { directory, sessionID: 'k1', userMessageID: 'k-u1', messageID: 'k-u1-assistant', callID: 'k-c1', kind: 'process', parentID: 's1', parentCallID: 'c9' });
      await s.call('child:claim', 'claimLease', { ...token(child), kind: 'process' });
      await s.fs.write(path.join(child.workingDirectory, 'src/child.js'), '// written by the child\n');
      await s.terminate(child);
      await s.call('child:finish', 'finish', token(child));
      await s.call('child:cleanup', 'cleanupLease', token(child));
      const boundary = { directory, sessionID: 's1', userMessageID: 'u10', fingerprint: 'c'.repeat(64), candidateHash: 'd'.repeat(64) };
      await s.attempt('boundary-invalid', 'reservePromptBoundary', { ...boundary, fingerprint: 'not-hex' });
      await s.call('boundary', 'reservePromptBoundary', boundary);
      await s.call('boundary-again', 'reservePromptBoundary', boundary);
      await s.attempt('boundary-uncommitted', 'registerPrompt', { directory, sessionID: 's1', userMessageID: 'u10' });
      await s.call('boundary-pending', 'pendingPromptBoundary', { directory, sessionID: 's1', userMessageID: 'u10' });
      await s.call('boundary-proof', 'registerPrompt', { ...boundary, proof: true });
      await s.call('boundary-after', 'pendingPromptBoundary', { directory, sessionID: 's1', userMessageID: 'u10' });
      await s.call('drain', 'drain');
      await s.call('leases', 'activeLeases', { directory });
      await s.call('pending-cleanup', 'pendingCleanup', { directory });
    },
  },
  {
    name: 'segment-lease-open',
    description: 'A lease left open for the cross-reading check: a warm, then a lease begun, claimed and edited (an append, an added file, a deletion) and its process terminated; nothing publishes it (the segment differential finishes it with the product over each run\'s ledger).',
    fixture: leaseFixture,
    async script(s) {
      const directory = s.project;
      await s.call('warm', 'warm', { directory });
      await s.call('prompt', 'registerPrompt', { directory, sessionID: 's1', userMessageID: 'u1' });
      const lease = await s.call('open:begin', 'begin', { directory, sessionID: 's1', userMessageID: 'u1', messageID: 'u1-assistant', callID: 'c1', kind: 'process' });
      await s.call('open:claim', 'claimLease', { directory, token: lease.token, kind: 'process' });
      await s.fs.append(path.join(lease.workingDirectory, 'src/m1/f1.js'), '// appended in the open lease\n');
      await s.fs.write(path.join(lease.workingDirectory, 'src/open/added.js'), '// added in the open lease\n');
      await s.fs.rm(path.join(lease.workingDirectory, 'src/m2/f2.js'));
      await s.terminate(lease);
      await s.call('leases', 'activeLeases', { directory });
    },
  },
  {
    name: 'segment-revert-refusals',
    description: 'The transaction methods\' refusals before any ledger and on an empty one (plan package L3h): a null input, no directory, an unknown prompt, transaction, settle, update and redo.',
    fixture: async (stage) => { await writeProject(path.join(stage, 'project'), { size: 'tiny' }); },
    async script(s) {
      const directory = s.project;
      const at = (extra = {}) => ({ directory, sessionID: 's1', ...extra });
      for (const method of ['prepareRevert', 'settleRevert', 'prepareRedo', 'prepareFileRestore', 'transaction', 'updateTransaction']) {
        await s.attempt(`${method}-null`, method, null);
        await s.attempt(`${method}-no-directory`, method, { sessionID: 's1', messageID: 'u1', transactionID: 'none' });
      }
      await s.attempt('revert-unknown', 'prepareRevert', at({ messageID: 'u1' }));
      await s.call('transaction-unknown', 'transaction', { directory, transactionID: 'none' });
      await s.attempt('transaction-no-id', 'transaction', { directory });
      await s.attempt('settle-unknown', 'settleRevert', { directory, transactionID: 'none', commit: true });
      await s.attempt('update-unknown', 'updateTransaction', { directory, transactionID: 'none', expectedPhase: 'prepared', phase: 'stopped' });
      await s.attempt('redo-none', 'prepareRedo', at());
      await s.attempt('restore-none', 'prepareFileRestore', at({ revision: 'r1', calls: [{ sessionID: 's1', messageID: 'u1-assistant', callID: 'c1' }] }));
      await s.call('pending', 'pendingTransactions', { directory });
    },
  },
  {
    name: 'segment-revert',
    description: 'Revert and redo of published leases (plan package L3h): three edits (the third published partial over an outside binary edit); an unregistered and a provisional prompt refused; a session-only Revert walked through every phase and every refused transition, settled partial, settled again, answered again and expanded to the tree; a later boundary\'s delayed retry; a redo of the three reverts, answered again while pending and once committed; a session-only Revert of an earlier boundary answering a later tree Revert.',
    fixture: async (stage) => { await writeProject(path.join(stage, 'project'), { size: 'small' }); },
    async script(s) {
      const directory = s.project;
      const at = (extra = {}) => ({ directory, sessionID: 's1', ...extra });
      const tx = (transaction) => ({ directory, transactionID: transaction.id });
      const inView = (view, file) => path.join(view, file);
      await leaseEdit(s, 'first', { user: 'u1', call: 'c1', change: (view) => s.fs.append(inView(view, 'src/m0/f0.js'), '// the first edit\n') });
      await leaseEdit(s, 'second', { user: 'u2', call: 'c2', change: (view) => s.fs.append(inView(view, 'src/m1/f1.js'), '// the second edit\n') });
      await leaseEdit(s, 'third', { user: 'u3', call: 'c3', change: async (view) => {
        await s.fs.append(inView(view, 'src/m2/f2.js'), '// the third edit\n');
        // Whole content changed on both sides: the publication's conflict, which its Revert reports.
        await s.fs.write(inView(view, 'assets/blob-1.bin'), Buffer.from([0, 1, 1, 0, 3]));
        await s.fs.write(path.join(directory, 'assets/blob-1.bin'), Buffer.from([0, 2, 2, 0, 4]));
      } });
      await s.attempt('revert-unregistered', 'prepareRevert', at({ messageID: 'u8' }));
      await s.call('boundary-9', 'reservePromptBoundary', at({ userMessageID: 'u9', fingerprint: 'c'.repeat(64), candidateHash: 'd'.repeat(64) }));
      await s.attempt('revert-provisional', 'prepareRevert', at({ messageID: 'u9' }));
      const third = await s.call('revert-3:prepare', 'prepareRevert', at({ messageID: 'u3', scope: 'session' }));
      await s.call('revert-3:prepare-again', 'prepareRevert', at({ messageID: 'u3', scope: 'session' }));
      await s.attempt('revert-3:other-scope', 'prepareRevert', at({ messageID: 'u3' }));
      await s.attempt('revert-2:while-pending', 'prepareRevert', at({ messageID: 'u2' }));
      await s.attempt('redo:while-pending', 'prepareRedo', at());
      await s.call('captured:pending', 'capturedSessionState', at());
      await s.call('pending', 'pendingTransactions', { directory });
      await s.attempt('revert-3:expected-other', 'updateTransaction', { ...tx(third), expectedPhase: 'stopped', phase: 'conversation' });
      await s.attempt('revert-3:skip-to-files', 'updateTransaction', { ...tx(third), expectedPhase: 'prepared', phase: 'files' });
      await s.attempt('revert-3:boundaries-empty', 'updateTransaction', { ...tx(third), expectedPhase: 'prepared', phase: 'stopped', boundaries: [] });
      await s.attempt('revert-3:boundaries-other', 'updateTransaction', { ...tx(third), expectedPhase: 'prepared', phase: 'stopped', boundaries: [{ id: 'other', revert: null }] });
      await s.attempt('revert-3:boundaries-object', 'updateTransaction', { ...tx(third), expectedPhase: 'prepared', phase: 'stopped', boundaries: { id: 's1' } });
      await s.attempt('revert-3:boundary-null', 'updateTransaction', { ...tx(third), expectedPhase: 'prepared', phase: 'stopped', boundaries: [null] });
      await s.call('revert-3:stopped', 'updateTransaction', { ...tx(third), expectedPhase: 'prepared', phase: 'stopped' });
      await s.attempt('revert-3:unbounded', 'updateTransaction', { ...tx(third), expectedPhase: 'stopped', phase: 'conversation' });
      await s.call('revert-3:conversation', 'updateTransaction', { ...tx(third), expectedPhase: 'stopped', phase: 'conversation',
        boundaries: third.targets.map((target) => ({ id: target.id, revert: null })) });
      await s.attempt('revert-3:bounded-twice', 'updateTransaction', { ...tx(third), expectedPhase: 'conversation', phase: 'files',
        boundaries: third.targets.map((target) => ({ id: target.id, revert: null })) });
      await s.call('revert-3:files', 'updateTransaction', { ...tx(third), expectedPhase: 'conversation', phase: 'files' });
      await s.attempt('revert-3:after-files', 'updateTransaction', { ...tx(third), expectedPhase: 'files', phase: 'restoring' });
      await s.call('revert-3:read', 'transaction', tx(third));
      await s.attempt('revert-3:cold-cancel', 'settleRevert', { ...tx(third), commit: false, cancelUnstarted: true });
      await s.call('revert-3:settle', 'settleRevert', { ...tx(third), commit: true });
      await s.call('revert-3:settle-again', 'settleRevert', { ...tx(third), commit: true });
      await s.attempt('revert-3:update-settled', 'updateTransaction', { ...tx(third), expectedPhase: 'files', phase: 'restoring' });
      await s.call('revert-3:again-session', 'prepareRevert', at({ messageID: 'u3', scope: 'session' }));
      const expanded = await s.call('revert-3:expand', 'prepareRevert', at({ messageID: 'u3' }));
      await s.call('revert-3:expand-settle', 'settleRevert', { ...tx(expanded), commit: true });
      const second = await s.call('revert-2:prepare', 'prepareRevert', at({ messageID: 'u2' }));
      await s.call('revert-2:settle', 'settleRevert', { ...tx(second), commit: true });
      // A delayed retry of a later boundary: answered by the earlier completed Revert.
      await s.call('revert-3:later-retry', 'prepareRevert', at({ messageID: 'u3' }));
      await s.call('outcomes:reverted', 'executionOutcomes', at({ calls: [{ messageID: 'u2-assistant', callID: 'c2' }, { messageID: 'u3-assistant', callID: 'c3' }] }));
      const redo = await s.call('redo:prepare', 'prepareRedo', at());
      await s.call('redo:prepare-again', 'prepareRedo', at());
      await s.attempt('revert:while-redo', 'prepareRevert', at({ messageID: 'u1' }));
      await s.call('redo:settle', 'settleRevert', { ...tx(redo), commit: true });
      await s.call('redo:again', 'prepareRedo', at());
      // A session-only Revert of an earlier boundary: a later boundary's tree Revert is answered by it, not expanded.
      const sessionOnly = await s.call('revert-2s:prepare', 'prepareRevert', at({ messageID: 'u2', scope: 'session' }));
      await s.call('revert-2s:settle', 'settleRevert', { ...tx(sessionOnly), commit: true });
      await s.call('revert-3:after-session-only', 'prepareRevert', at({ messageID: 'u3' }));
      await s.call('pending-after', 'pendingTransactions', { directory });
    },
  },
  {
    name: 'segment-revert-cancel',
    description: 'Cancelled Reverts (plan package L3h): a Revert cancelled, refused a cold-start cancel with a commit and a settle once cancelled; a cold-start cancel refused while a lease of the session is live, and while its cleanup is pending, then accepted.',
    fixture: async (stage) => { await writeProject(path.join(stage, 'project'), { size: 'tiny' }); },
    async script(s) {
      const directory = s.project;
      const at = (extra = {}) => ({ directory, sessionID: 's1', ...extra });
      const tx = (transaction) => ({ directory, transactionID: transaction.id });
      await leaseEdit(s, 'first', { user: 'u1', call: 'c1', change: (view) => s.fs.append(path.join(view, 'src/m0/f0.js'), '// the first edit\n') });
      const cancelled = await s.call('revert-1:prepare', 'prepareRevert', at({ messageID: 'u1' }));
      await s.attempt('revert-1:cold-commit', 'settleRevert', { ...tx(cancelled), commit: true, cancelUnstarted: true });
      await s.call('revert-1:cancel', 'settleRevert', { ...tx(cancelled), commit: false });
      await s.attempt('revert-1:settle-cancelled', 'settleRevert', { ...tx(cancelled), commit: true });
      await s.call('prompt-2', 'registerPrompt', at({ userMessageID: 'u2' }));
      const live = await s.call('live:begin', 'begin', at({ userMessageID: 'u2', messageID: 'u2-assistant', callID: 'c2', kind: 'process' }));
      const unstarted = await s.call('revert-1b:prepare', 'prepareRevert', at({ messageID: 'u1' }));
      await s.attempt('revert-1b:cold-live', 'settleRevert', { ...tx(unstarted), commit: false, cancelUnstarted: true });
      await s.call('live:cancel', 'cancelLease', { directory, token: live.token });
      await s.attempt('revert-1b:cold-uncleaned', 'settleRevert', { ...tx(unstarted), commit: false, cancelUnstarted: true });
      await s.call('live:cleanup', 'cleanupLease', { directory, token: live.token });
      await s.call('revert-1b:cold', 'settleRevert', { ...tx(unstarted), commit: false, cancelUnstarted: true });
      await s.call('captured', 'capturedSessionState', at());
      await s.call('pending-after', 'pendingTransactions', { directory });
    },
  },
  {
    name: 'segment-revert-tree',
    description: 'Tree Reverts (plan package L3h): a child session\'s edit published through its parent\'s call and reverted with the parent\'s (the child\'s own Revert refused while pending); an outside edit of a reverted file and the first edit\'s directory turned into an ignored input before a tree Revert of the first prompt (the fence: `ignored_input`).',
    fixture: async (stage) => { await writeProject(path.join(stage, 'project'), { size: 'tiny' }); },
    async script(s) {
      const directory = s.project;
      const at = (extra = {}) => ({ directory, sessionID: 's1', ...extra });
      const tx = (transaction) => ({ directory, transactionID: transaction.id });
      const inView = (view, file) => path.join(view, file);
      await leaseEdit(s, 'first', { user: 'u1', call: 'c1', change: async (view) => {
        await s.fs.append(inView(view, 'src/m0/f0.js'), '// the first edit\n');
        await s.fs.write(inView(view, 'gen/out.js'), '// generated by the first edit\n');
      } });
      await s.call('prompt-5', 'registerPrompt', at({ userMessageID: 'u5' }));
      const parent = await s.call('parent:begin', 'begin', at({ userMessageID: 'u5', messageID: 'u5-assistant', callID: 'c5', kind: 'process' }));
      await s.call('parent:claim', 'claimLease', { directory, token: parent.token, kind: 'process' });
      await s.call('child:register', 'registerChild', { directory, sessionID: 'k1', parentID: 's1', parentCallID: 'c5' });
      await leaseEdit(s, 'child', { session: 'k1', user: 'k-u1', call: 'k-c1', extra: { parentID: 's1', parentCallID: 'c5' },
        change: (view) => s.fs.write(inView(view, 'src/child.js'), '// written by the child\n') });
      await s.fs.append(inView(parent.workingDirectory, 'src/m3/f3.js'), '// the parent edit\n');
      await s.terminate(parent);
      await s.call('parent:finish', 'finish', { directory, token: parent.token });
      await s.call('parent:cleanup', 'cleanupLease', { directory, token: parent.token });
      const tree = await s.call('revert-5:prepare', 'prepareRevert', at({ messageID: 'u5' }));
      await s.attempt('revert-child:pending', 'prepareRevert', { directory, sessionID: 'k1', messageID: 'k-u1' });
      await s.call('revert-5:settle', 'settleRevert', { ...tx(tree), commit: true });
      // An outside edit of a reverted file, and the first edit's directory turned into an ignored input (an
      // untracked directory Git ignores): the tree Revert of the first prompt withholds it (`ignored_input`).
      await s.fs.append(path.join(directory, 'src/m0/f0.js'), '// an outside edit after the first\n');
      await s.fs.write(path.join(directory, '.git/info/exclude'), 'gen/\n');
      const first = await s.call('revert-1:prepare', 'prepareRevert', at({ messageID: 'u1' }));
      await s.call('revert-1:settle', 'settleRevert', { ...tx(first), commit: true });
      await s.call('revert-1:read', 'transaction', tx(first));
      await s.call('captured', 'capturedSessionState', at());
      await s.call('leases', 'activeLeases', { directory });
    },
  },
  {
    name: 'segment-file-restore',
    description: 'File restores (plan package L3h): every refusal of a selection and a proof; one call\'s restore by a valid proof (again, with other calls, with another proof, another restore and a Revert refused while it is pending), read, settled, settled again, and its redo.',
    fixture: async (stage) => { await writeProject(path.join(stage, 'project'), { size: 'tiny' }); },
    async script(s) {
      const directory = s.project;
      const call = (user, id, sessionID = 's1') => ({ sessionID, messageID: `${user}-assistant`, callID: id });
      const selection = (revision, calls, extra = {}) => ({ directory, sessionID: 's1', revision, calls, ...extra });
      const tx = (transaction) => ({ directory, transactionID: transaction.id });
      const inView = (view, file) => path.join(view, file);
      await leaseEdit(s, 'first', { user: 'u1', call: 'c1', change: (view) => s.fs.append(inView(view, 'src/m0/f0.js'), '// the first edit\n') });
      await leaseEdit(s, 'second', { user: 'u2', call: 'c2', change: async (view) => {
        await s.fs.write(inView(view, 'src/created.js'), '// created by the second\n');
        await s.fs.rm(inView(view, 'src/m1/f1.js'));
      } });
      await s.attempt('restore-no-calls', 'prepareFileRestore', selection('r1', []));
      await s.attempt('restore-bad-call', 'prepareFileRestore', selection('r1', [{ sessionID: 's1', callID: 'c2' }]));
      await s.attempt('restore-unknown', 'prepareFileRestore', selection('r1', [call('u9', 'c9')]));
      await s.attempt('restore-no-proof', 'prepareFileRestore', selection('r1', [call('u2', 'c2')]));
      const proof = await s.call('preview-2', 'previewFileRestore', selection('r2', [call('u2', 'c2')]));
      await s.attempt('restore-proof-extra', 'prepareFileRestore', selection('r2', [call('u2', 'c2')], { proof: { ...proof, extra: 1 } }));
      await s.attempt('restore-proof-version', 'prepareFileRestore', selection('r2', [call('u2', 'c2')], { proof: { ...proof, version: 2 } }));
      await s.attempt('restore-proof-digest', 'prepareFileRestore', selection('r2', [call('u2', 'c2')], { proof: { version: 1, digest: '0'.repeat(64) } }));
      const restore = await s.call('restore-2', 'prepareFileRestore', selection('r2', [call('u2', 'c2')], { proof }));
      await s.call('restore-2:again', 'prepareFileRestore', selection('r2', [call('u2', 'c2')], { proof }));
      await s.attempt('restore-2:other-calls', 'prepareFileRestore', selection('r2', [call('u1', 'c1')], { proof }));
      await s.attempt('restore-2:other-proof', 'prepareFileRestore', selection('r2', [call('u2', 'c2')], { proof: { version: 1, digest: '1'.repeat(64) } }));
      const firstProof = await s.call('preview-1:pending', 'previewFileRestore', selection('r3', [call('u1', 'c1')]));
      await s.attempt('restore-1:pending', 'prepareFileRestore', selection('r3', [call('u1', 'c1')], { proof: firstProof }));
      await s.attempt('revert:pending', 'prepareRevert', { directory, sessionID: 's1', messageID: 'u1' });
      await s.call('restore-2:read', 'transaction', tx(restore));
      await s.call('restore-2:settle', 'settleRevert', { ...tx(restore), commit: true });
      await s.call('restore-2:settle-again', 'settleRevert', { ...tx(restore), commit: true });
      await s.call('outcomes', 'executionOutcomes', { directory, sessionID: 's1', calls: [{ messageID: 'u2-assistant', callID: 'c2' }] });
      const redoProof = await s.call('preview-2:redo', 'previewFileRestore', selection('r2-redo', [call('u2', 'c2')], { redo: true }));
      const redo = await s.call('restore-2:redo', 'prepareFileRestore', selection('r2-redo', [call('u2', 'c2')], { redo: true, proof: redoProof }));
      await s.call('restore-2:redo-settle', 'settleRevert', { ...tx(redo), commit: true });
      await s.call('pending-after', 'pendingTransactions', { directory });
    },
  },
  {
    name: 'segment-file-restore-stale',
    description: 'File-restore proofs made stale (plan package L3h): by another session\'s publication between the prepare and the settle (the graph), then cancelled, refused again with the old proof and prepared anew; by an outside edit the settle\'s reconciliation records (staged rows); by an unrecorded outside edit before the prepare (working_tree_changed); by a restored path inside a directory Git now ignores (the proof\'s inputs).',
    fixture: async (stage) => { await writeProject(path.join(stage, 'project'), { size: 'tiny' }); },
    async script(s) {
      const directory = s.project;
      const call = (user, id, sessionID = 's1') => ({ sessionID, messageID: `${user}-assistant`, callID: id });
      const selection = (revision, calls, extra = {}) => ({ directory, sessionID: 's1', revision, calls, ...extra });
      const tx = (transaction) => ({ directory, transactionID: transaction.id });
      const inView = (view, file) => path.join(view, file);
      await leaseEdit(s, 'first', { user: 'u1', call: 'c1', change: (view) => s.fs.append(inView(view, 'src/m0/f0.js'), '// the first edit\n') });
      await leaseEdit(s, 'third', { user: 'u3', call: 'c3', change: (view) => s.fs.write(inView(view, 'vendor/out.js'), '// vendored by the third\n') });
      // Stale at the settle: another session publishes between the prepare and the settle (the proof's graph).
      const stale = await s.call('preview-1', 'previewFileRestore', selection('r4', [call('u1', 'c1')]));
      const pending = await s.call('restore-1', 'prepareFileRestore', selection('r4', [call('u1', 'c1')], { proof: stale }));
      await leaseEdit(s, 'other', { session: 's2', user: 'o1', call: 'oc1', change: (view) => s.fs.append(inView(view, 'src/m1/f1.js'), '// another session\n') });
      await s.attempt('restore-1:settle-stale', 'settleRevert', { ...tx(pending), commit: true });
      await s.call('restore-1:cancel', 'settleRevert', { ...tx(pending), commit: false });
      await s.attempt('restore-1:old-proof', 'prepareFileRestore', selection('r4', [call('u1', 'c1')], { proof: stale }));
      const fresh = await s.call('preview-1:fresh', 'previewFileRestore', selection('r4', [call('u1', 'c1')]));
      const renewed = await s.call('restore-1:renewed', 'prepareFileRestore', selection('r4', [call('u1', 'c1')], { proof: fresh }));
      // Stale by an outside edit the settle's reconciliation records (staged rows).
      await s.fs.append(path.join(directory, 'src/m0/f0.js'), '// an outside edit before the settle\n');
      await s.attempt('restore-1:settle-staged', 'settleRevert', { ...tx(renewed), commit: true });
      await s.call('restore-1:cancel-renewed', 'settleRevert', { ...tx(renewed), commit: false });
      // The outside edit not yet recorded: the proof's rows no longer match the files.
      await s.attempt('restore-1:changed', 'prepareFileRestore', selection('r5', [call('u1', 'c1')], { proof: fresh }));
      await s.call('warm', 'warm', { directory, refresh: true });
      // A restored path inside a directory Git now ignores (an input; no record changes): the settle's proof refuses it.
      const vendored = await s.call('preview-3', 'previewFileRestore', selection('r6', [call('u3', 'c3')]));
      const inputs = await s.call('restore-3', 'prepareFileRestore', selection('r6', [call('u3', 'c3')], { proof: vendored }));
      await s.fs.write(path.join(directory, '.git/info/exclude'), 'vendor/\n');
      await s.attempt('restore-3:settle-input', 'settleRevert', { ...tx(inputs), commit: true });
      await s.call('restore-3:cancel', 'settleRevert', { ...tx(inputs), commit: false });
      await s.call('pending-after', 'pendingTransactions', { directory });
    },
  },
  {
    name: 'segment-revert-restart',
    description: 'Transactions across restarts (plan package L3h): a Revert prepared and stopped with boundaries in one process, read, advanced and settled in the next; a redo prepared in a third and settled in a fourth; a Revert left prepared and cancelled as cold startup does in a fifth; a last Revert left prepared.',
    fixture: async (stage) => { await writeProject(path.join(stage, 'project'), { size: 'tiny' }); },
    async script(s) {
      const directory = s.project;
      const at = (extra = {}) => ({ directory, sessionID: 's1', ...extra });
      const tx = (transaction) => ({ directory, transactionID: transaction.id });
      await leaseEdit(s, 'first', { user: 'u1', call: 'c1', change: (view) => s.fs.append(path.join(view, 'src/m0/f0.js'), '// the first edit\n') });
      await leaseEdit(s, 'second', { user: 'u2', call: 'c2', change: (view) => s.fs.write(path.join(view, 'src/second.js'), '// the second edit\n') });
      const revert = await s.call('revert:prepare', 'prepareRevert', at({ messageID: 'u2' }));
      await s.call('revert:stopped', 'updateTransaction', { ...tx(revert), expectedPhase: 'prepared', phase: 'stopped', boundaries: revert.targets.map((target) => ({ id: target.id, revert: null })) });
      await s.restart();
      await s.call('pending', 'pendingTransactions', { directory });
      await s.call('captured', 'capturedSessionState', at());
      await s.call('captured-session', 'capturedSessionState', at({ pendingScope: 'session' }));
      await s.call('revert:read', 'transaction', tx(revert));
      await s.call('revert:conversation', 'updateTransaction', { ...tx(revert), expectedPhase: 'stopped', phase: 'conversation' });
      await s.call('revert:settle', 'settleRevert', { ...tx(revert), commit: true });
      await s.restart();
      const redo = await s.call('redo:prepare', 'prepareRedo', at());
      await s.restart();
      await s.call('redo:pending', 'pendingTransactions', { directory });
      await s.call('redo:prepare-again', 'prepareRedo', at());
      await s.call('redo:settle', 'settleRevert', { ...tx(redo), commit: true });
      const unstarted = await s.call('unstarted:prepare', 'prepareRevert', at({ messageID: 'u1' }));
      await s.restart();
      await s.call('unstarted:pending', 'pendingTransactions', { directory });
      await s.call('unstarted:cancel', 'settleRevert', { ...tx(unstarted), commit: false, cancelUnstarted: true });
      await s.call('captured-after', 'capturedSessionState', at());
      // Left prepared for the cross-reading check (the segment differential settles it with the product over each run's ledger).
      await s.call('open:prepare', 'prepareRevert', at({ messageID: 'u2' }));
      await s.call('pending-after', 'pendingTransactions', { directory });
    },
  },
  {
    name: 'segment-restore-removed',
    description: 'Child sessions removed natively (each removal begun, prepared, committed, staged, acknowledged and completed by the native family, unported, before the cut): after a tree Revert of the parent, while the removal holds the child, the parent\'s redo, file restore and new Revert are refused (`native_removal_in_progress`); once completed, the child\'s redo is refused (`native_session_removed`), its reverted prompt answers `mutation_history_unavailable` first, the parent\'s tree Revert leaves the child out, and the parent\'s file restore stays refused (`native_removal_in_progress`, pinned: the restore\'s descendant walk keeps removed sessions); a second child removed with a live prompt: its Revert is refused (`native_session_removed`).',
    fixture: async (stage) => { await writeProject(path.join(stage, 'project'), { size: 'tiny' }); },
    async script(s) {
      const directory = s.project;
      const selection = (revision) => ({ directory, sessionID: 's1', revision, calls: [{ sessionID: 's1', messageID: 'u1-assistant', callID: 'c1' }] });
      const remove = async (label, child, finish) => {
        await s.call(`${label}:native`, 'registerNativeSession', { directory, sessionID: child, parentID: 's1' });
        const intent = await s.call(`${label}:begin`, 'beginNativeRemoval', { directory, rootSessionID: child, ownerID: 'remover' });
        const members = [{ id: child, parentID: 's1', directory }];
        await s.call(`${label}:prepare`, 'prepareNativeRemovalMembers', { directory, intentID: intent.id, ownerID: 'remover', members });
        await s.call(`${label}:commit`, 'commitNativeRemoval', { directory, intentID: intent.id, ownerID: 'remover', members, beforeCommit: { $fn: 'noop' } });
        return async () => {
          const owner = { directory, intentID: intent.id, ownerID: 'remover' };
          await s.call(`${label}:stage`, 'stageNativeRemovalMember', { ...owner, sessionID: child, inboxIDs: [], pendingIDs: [] });
          await s.call(`${label}:ack`, 'acknowledgeNativeRemoval', { ...owner, sessionID: child, inboxIDs: [], pendingIDs: [] });
          await s.call(`${label}:complete`, 'completeNativeRemoval', owner);
          void finish;
        };
      };
      await leaseEdit(s, 'first', { user: 'u1', call: 'c1', change: (view) => s.fs.append(path.join(view, 'src/m0/f0.js'), '// the first edit\n') });
      await s.call('child:register', 'registerChild', { directory, sessionID: 'k1', parentID: 's1', parentCallID: 'c1' });
      await s.call('child:prompt', 'registerPrompt', { directory, sessionID: 'k1', userMessageID: 'k-u1', parentID: 's1' });
      const revert = await s.call('revert-1:prepare', 'prepareRevert', { directory, sessionID: 's1', messageID: 'u1' });
      await s.call('revert-1:settle', 'settleRevert', { directory, transactionID: revert.id, commit: true });
      const complete = await remove('removal', 'k1');
      await s.attempt('redo:removing', 'prepareRedo', { directory, sessionID: 's1' });
      const during = await s.call('preview:removing', 'previewFileRestore', selection('r0'));
      await s.attempt('restore:removing', 'prepareFileRestore', { ...selection('r0'), proof: during });
      await s.call('prompt-2', 'registerPrompt', { directory, sessionID: 's1', userMessageID: 'u2' });
      await s.attempt('revert-2:removing', 'prepareRevert', { directory, sessionID: 's1', messageID: 'u2' });
      await complete();
      await s.attempt('revert-child', 'prepareRevert', { directory, sessionID: 'k1', messageID: 'k-u1' });
      await s.attempt('redo-child', 'prepareRedo', { directory, sessionID: 'k1' });
      const after = await s.call('preview', 'previewFileRestore', selection('r1'));
      await s.attempt('restore:removed', 'prepareFileRestore', { ...selection('r1'), proof: after });
      const second = await s.call('revert-2:prepare', 'prepareRevert', { directory, sessionID: 's1', messageID: 'u2' });
      await s.call('revert-2:settle', 'settleRevert', { directory, transactionID: second.id, commit: true });
      // A control lease (no view, no file action: at a cut before the removals their calls are left out, the parent stays
      // pending and this lease is refused, and the replay must still stand).
      await s.call('prompt-3', 'registerPrompt', { directory, sessionID: 's1', userMessageID: 'u3' });
      const control = await s.attempt('control:begin', 'begin', { directory, sessionID: 's1', userMessageID: 'u3', messageID: 'u3-assistant', callID: 'c3', kind: 'control' });
      if (control.ok) {
        await s.call('control:claim', 'claimLease', { directory, token: control.value.token, kind: 'control' });
        await s.call('control:finish', 'finish', { directory, token: control.value.token });
      }
      await s.call('child-2:register', 'registerChild', { directory, sessionID: 'k2', parentID: 's1', parentCallID: 'c3' });
      await s.call('child-2:prompt', 'registerPrompt', { directory, sessionID: 'k2', userMessageID: 'k2-u1', parentID: 's1' });
      await (await remove('removal-2', 'k2'))();
      await s.attempt('revert-child-2', 'prepareRevert', { directory, sessionID: 'k2', messageID: 'k2-u1' });
      const third = await s.call('revert-3:prepare', 'prepareRevert', { directory, sessionID: 's1', messageID: 'u3' });
      await s.call('revert-3:settle', 'settleRevert', { directory, transactionID: third.id, commit: true });
      await s.call('pending-after', 'pendingTransactions', { directory });
    },
  },
  {
    name: 'segment-compaction',
    description: 'Maintenance of a ledger older hosts wrote: inline baselines become markers (in batches under the owner lock, with the 64-document yield), stored closures are reduced (format 1 and fenced, the complexity rewritten), a cycle is refused and left, a minimal document is read and kept, both stamps are written, then packing; a second pass finds the stamps.',
    fixture: compactionFixture,
    buildAtStage: true,
    async script(s) {
      await s.restart({ maintenance: { looseObjects: 1, packs: 1, commits: 1_000_000_000 } });
      await s.call('maintain', 'maintainLedger', { directory: s.project });
      await s.call('maintain-drain', 'drain');
      await s.call('maintain-again', 'maintainLedger', { directory: s.project, sessionID: 's1' });
      await s.call('maintain-again-drain', 'drain');
      await s.call('leases', 'activeLeases', { directory: s.project });
      await s.call('directories', 'projectDirectories');
    },
  },
]);

/**
 * Where a restart may stand: after the arm's start (step 1: the whole
 * recording's ledger as its fixture left it), after every `await` (a group of
 * calls settled) and before each of the scenario's own restarts. Step
 * indexes into `recording.steps`; the cut is placed before that step.
 */
export function cutPoints(recording) {
  const cuts = new Set([1]);
  recording.steps.forEach((step, index) => {
    if (step.op === 'await' && index + 1 < recording.steps.length) cuts.add(index + 1);
    if (step.op === 'restart') cuts.add(index);
  });
  return [...cuts].sort((a, b) => a - b);
}

/**
 * The derived step list for a cut: every step before it as recorded, a
 * restart, then only the ported calls of the rest (and the awaits of
 * those), every file action (an agent's edit in a view and its
 * termination receipt feed the lease methods, ported since L3g) and the
 * scenario's own restarts. `workerData`
 * gives each generation of the derived run the options its recorded
 * generation had (the inserted restart keeps the current generation's);
 * `from` is the first generation after the cut.
 */
export function segmentPlan(recording, cut) {
  if (!Number.isInteger(cut) || cut < 1 || cut > recording.steps.length) throw new RangeError(`cut ${cut} is outside the recording (1..${recording.steps.length})`);
  const steps = [], workerData = [], skipped = [];
  const skippedFiles = 0;
  let original = -1;
  const startGeneration = () => { workerData.push(recording.generations[original]?.workerData ?? null); };
  recording.steps.forEach((step, index) => {
    if (index === cut) { steps.push({ op: 'restart', segment: true }); startGeneration(); }
    // A recording's `restart` starts the next generation; the `start` step logged right after it starts nothing.
    if (step.op === 'restart' || (step.op === 'start' && original === -1)) { original += 1; steps.push(step); startGeneration(); return; }
    if (index < cut) { steps.push(step); return; }
    if (step.op === 'call') {
      if (PORTED.has(recording.calls[step.label]?.method)) steps.push(step); else skipped.push(step.label);
      return;
    }
    if (step.op === 'await') {
      const labels = step.labels.filter((label) => !skipped.includes(label));
      if (labels.length) steps.push({ ...step, labels });
      return;
    }
    // The agent's edits inside the ledger's views (and the receipts beside them) feed the lease methods, which every
    // implementation ports since L3g: they are replayed, as is a file action on the ledger's own storage.
    steps.push(step);
  });
  const from = steps.findIndex((step) => step.segment === true);
  const generation = steps.slice(0, from + 1).filter((step, index) => step.op === 'restart' || (step.op === 'start' && index === 0)).length - 1;
  const after = steps.slice(from + 1).filter((step) => step.op === 'call').map((step) => step.label);
  return { steps, workerData, from: generation, after, skipped, skippedFiles };
}

/** A replay run in the shape the comparer reads a recording in. */
function asRecording(recording, run) {
  const calls = Object.fromEntries(Object.entries(run.calls).map(([label, call]) => [label, { ...call, method: recording.calls[label].method }]));
  return { stage: recording.stage, options: recording.options, calls, generations: run.generations, timeline: run.timeline, observations: run.observations };
}

/** Labels of calls the run's implementation refused as not ported. */
function refusedCalls(run, labels) {
  return labels.filter((label) => {
    const call = run.calls[label];
    const message = call && run.generations[call.generation] ? resultMessage(run.generations[call.generation].entries, call.seamID) : null;
    return message?.failed && decodeValue(message.error ?? null)?.code === UNPORTED_CODE;
  });
}

/**
 * A run's Git commands as a multiset (`git <key>` → count): each command's
 * arguments without absolute paths and object IDs, identifiers masked.
 * `cat-file` is left out: the native ledger reads its repository's objects
 * in-process where the JavaScript keeps `cat-file --batch` readers (design
 * file 28 section 5), so that count differs by design.
 *
 * Only the generations from the cut on are counted (each run's
 * `<census>.after`): before the cut both runs are the product's worker on the
 * same steps, and where that prefix issues calls together its own count
 * varies (the concurrent scenario's prefix, JavaScript against JavaScript at
 * cut 22: `ls-tree -r -l -z` 12 or 13, 3 of 6 replays). The rule follows from
 * the recording (where the cut stands), never from the candidate.
 */
export function gitCommands(census) {
  const counts = new Map();
  for (const args of census) {
    if (args.includes('cat-file')) continue;
    const key = args.filter((word) => !word.startsWith('/') && !/^[0-9a-f]{40}([0-9a-f]{24})?$/.test(word)).map((word) => word.replace(/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/g, '<id>')).join(' ');
    counts.set(key, (counts.get(key) ?? 0) + 1);
  }
  return Object.fromEntries([...counts].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)));
}

/** The state ref's history of a run, as the commits it made (for concurrent scenarios). */
const signatureOf = (log, stage, storage, dir) => commitSignature({ moves: refMoves(readGitLog(log), path.join(stage, storage)), storageDir: path.join(dir, storage), runGit });

/**
 * One cut of one recording: the reference (the product's worker on both
 * sides of the cut) and the implementation after the cut, each on its own
 * fresh twin of the fixture, compared. Returns a row: `passed` only when
 * nothing differs and every call after the cut was judged; `inconclusive`
 * when a call was not judged or a concurrent prefix never committed in the
 * same order in both runs (its differences still listed); `failed`
 * otherwise.
 */
export async function segmentReplay({ workspace, recording, fixture, cut, implementation, label, concurrent = false, attempts = concurrent ? SERIAL_ATTEMPTS : 1 }) {
  const plan = segmentPlan(recording, cut);
  const storage = path.relative(recording.stage, decodeValue(recording.options).directory);
  const audit = path.join(workspace.dir, 'audit');
  await fs.mkdir(audit, { recursive: true });
  const derived = { ...recording, steps: plan.steps };
  const run = async (name, after, { draws } = {}) => {
    const log = path.join(audit, `${label}-${name}.git`), census = path.join(audit, `${label}-${name}.census`), idCensus = path.join(audit, `${label}-${name}.ids`);
    for (const file of [log, census, `${census}.after`, idCensus]) await fs.rm(file, { force: true });
    const stage = await freshStage(workspace);
    await fixture.place(stage);
    const replayed = await replayRecording({ stage, recording: derived, libDir: PRODUCT_LIB, implementation: { kind: 'worker' }, shim: { bin: workspace.bin, log, census },
      ...(draws ? { env: { LEDGER_DUAL_RUN_ID_CENSUS: idCensus } } : {}),
      segment: { from: plan.from, workerData: plan.workerData, implementation: after.endpoint, libDir: after.libDir ?? PRODUCT_LIB } });
    const dir = await parkStage(workspace, `${label}-${name}`);
    // Only the generations from the cut on: before it both runs are the product's worker (see gitCommands).
    return { run: replayed, dir, log, census: readGitCensus(`${census}.after`), draws: draws ? seededDraws(idCensus, plan.from) : null };
  };
  let reference, candidate, orderMatched = true, attempt = 0;
  for (;;) {
    attempt += 1;
    reference = await run('reference', { endpoint: { kind: 'worker' } }, { draws: implementation.identifiers === 'random' });
    candidate = await run(implementation.name.replace(/[^a-z0-9.-]+/gi, '_'), implementation);
    if (!concurrent) break;
    const a = await signatureOf(reference.log, recording.stage, storage, reference.dir);
    const b = await signatureOf(candidate.log, recording.stage, storage, candidate.dir);
    orderMatched = a.join('\n') === b.join('\n');
    if (orderMatched || attempt >= attempts) break;
  }
  const refused = refusedCalls(candidate.run, plan.after);
  // A refused call is not judged: its result, effects and journal are left out.
  const judged = asRecording(recording, reference.run);
  for (const name of refused) delete judged.calls[name];
  const compared = await compareRuns({ recording: judged, run: { ...candidate.run, identities: createIdentityMap() }, dirA: reference.dir, dirB: candidate.dir, storage,
    gitLogA: reference.log, gitLogB: candidate.log, concurrent, seeded: implementation.ids !== null });
  // An oracle finding both runs share is the JavaScript's own (the reference is the product on both sides of the cut): a reproduced defect, noted, not a difference.
  const oracleKey = (difference) => difference.category === 'oracle' ? `${String(difference.where).replace(/ in run [AB]\b/, '')}\0${JSON.stringify(difference.detail)}` : null;
  const oracleA = new Set(compared.differences.filter((difference) => / in run A\b/.test(difference.where)).map(oracleKey).filter(Boolean));
  const oracleB = new Set(compared.differences.filter((difference) => / in run B\b/.test(difference.where)).map(oracleKey).filter(Boolean));
  const shared = (difference) => { const key = oracleKey(difference); return key !== null && oracleA.has(key) && oracleB.has(key); };
  const reproduced = compared.differences.filter((difference) => shared(difference) && / in run A\b/.test(difference.where)).map((difference) => `${difference.where.replace(/ in run A\b/, '')}: ${JSON.stringify(difference.detail)}`);
  const differences = compared.differences.filter((difference) => !shared(difference));
  // The same Git processes where the JavaScript makes them (but `cat-file`).
  const commandsA = gitCommands(reference.census), commandsB = gitCommands(candidate.census);
  for (const key of new Set([...Object.keys(commandsA), ...Object.keys(commandsB)])) {
    if ((commandsA[key] ?? 0) !== (commandsB[key] ?? 0)) differences.push({ category: 'git', where: `git ${key}`, detail: `${commandsA[key] ?? 0} in the reference run, ${commandsB[key] ?? 0} in run B` });
  }
  if (candidate.run.crashed) differences.push({ category: 'protocol', where: `run ${implementation.name}`, detail: `ended early: ${JSON.stringify(candidate.run.crashed)}` });
  // A refused call leaves out what the reference did (its result, its effects on disk): the row is not judged
  // as a whole, its differences still listed, and it never passes.
  // A candidate that draws its identifiers at random (the product build) cannot match the reference where the calls after
  // the cut draw identifiers that reach disk (the reference's own draw census says so): the row is not judged, never
  // failed and never passed, its differences still listed.
  const unseeded = implementation.identifiers === 'random' && reference.draws > 0;
  const notJudgedReason = unseeded ? UNSEEDED_DRAWS : null;
  const outcome = !orderMatched || refused.length || unseeded ? 'inconclusive' : differences.length ? 'failed' : 'passed';
  // Each judged call's answer in the implementation's run (`null` for a failure), for checks of its own.
  const results = Object.fromEntries(plan.after.map((name) => {
    const call = candidate.run.calls[name];
    const message = call && candidate.run.generations[call.generation] ? resultMessage(candidate.run.generations[call.generation].entries, call.seamID) : null;
    return [name, message && !message.failed ? decodeValue(message.value ?? null) : null];
  }));
  return { outcome, notJudgedReason, seededDraws: reference.draws, differences, results, notes: compared.notes, reproduced, census: { reference: reference.census, candidate: candidate.census }, cut, compared: plan.after.length - refused.length, notJudged: refused, skipped: plan.skipped.length, attempts: attempt,
    dirs: { reference: reference.dir, candidate: candidate.dir } };
}

/**
 * Records each scenario once (the product host) and runs every cut of it
 * (or the cuts `pick(cuts, recording)` keeps) against `implementation`.
 * Each row is logged as it ends; returns the rows and their totals.
 */
export async function segmentSweep({ workspace, scenarios, implementation, pick = (cuts) => cuts, log = () => {} }) {
  const rows = [];
  for (const scenario of scenarios) {
    const recorded = await dualRun({ workspace, scenario, implementations: [] });
    for (const cut of pick(cutPoints(recorded.recording), recorded.recording)) {
      const name = `${scenario.name}@${cut}`;
      let row;
      try {
        row = await segmentReplay({ workspace, recording: recorded.recording, fixture: recorded.fixture, cut, implementation, label: `segment-${scenario.name}-${cut}`, concurrent: scenario.concurrent === true });
      } catch (error) { row = { outcome: 'failed', differences: [{ category: 'harness', where: name, detail: String(error?.stack ?? error) }], cut, compared: 0, notJudged: [], skipped: 0 }; }
      rows.push({ scenario: scenario.name, name, ...row });
      log(`[segment] ${row.notJudgedReason ? 'NOT JUDGED' : { passed: 'ok  ', failed: 'FAIL', inconclusive: 'INCONCLUSIVE' }[row.outcome]}${row.notJudgedReason ? ` (${row.notJudgedReason}: ${row.seededDraws} seeded draws after the cut)` : ''} ${name} / ${implementation.name}: ${row.compared} calls compared after the cut, ${row.notJudged.length} not judged${row.notJudged.length ? ` (${row.notJudged.join(', ')})` : ''}, ${row.skipped} unported calls left out, ${row.differences.length} differences${row.reproduced?.length ? `; JavaScript oracle findings reproduced by both runs: ${row.reproduced.join('; ')}` : ''}`);
      for (const difference of row.differences.slice(0, 8)) log(`    ${difference.category} | ${difference.where} | ${JSON.stringify(difference.detail).slice(0, 600)}`);
    }
  }
  const totals = { cuts: rows.length, passed: rows.filter((row) => row.outcome === 'passed').length, failed: rows.filter((row) => row.outcome === 'failed').length,
    inconclusive: rows.filter((row) => row.outcome === 'inconclusive').length, compared: rows.reduce((sum, row) => sum + row.compared, 0),
    notJudged: rows.reduce((sum, row) => sum + row.notJudged.length, 0), scenarios: scenarios.length };
  return { rows, totals };
}

/**
 * A crashed ledger (`spec`: a crash point of dual-run-suites.mjs
 * `CRASH_POINTS`), made by the product (the worker for the git shim's
 * points, the stdio process for the preload's) replaying `base`, then the
 * probe recording that reads it back (recorded through the product host,
 * whose first locked call recovers it). Resolves `{ reached, probe,
 * recorded }`; a point not reached is `{ reached: false }`.
 */
export async function crashedLedger({ workspace, base, spec, index }) {
  const marker = path.join(workspace.dir, `segment-crash-${index}.marker`), armFile = path.join(workspace.dir, `segment-crash-${index}.armed`);
  for (const file of [marker, `${marker}.count`, armFile]) await fs.rm(file, { force: true });
  const stage = await freshStage(workspace);
  await base.fixture.place(stage);
  const crash = spec.via === 'preload' ? { point: spec.point, nth: spec.nth, action: 'kill', marker, armFile, label: spec.label } : undefined;
  const shimCrash = spec.via === 'shim' ? { phase: spec.phase, nth: spec.nth, action: 'kill', marker, armFile, label: spec.label } : undefined;
  await fs.mkdir(path.join(workspace.dir, 'audit'), { recursive: true });
  await replayRecording({ stage, recording: base.recording, implementation: spec.via === 'preload' ? { kind: 'process' } : { kind: 'worker' }, crash,
    shim: { bin: workspace.bin, log: path.join(workspace.dir, 'audit', `segment-crash-${index}.git`), crash: shimCrash } });
  const dir = await parkStage(workspace, `segment-crash-${index}`);
  const reached = await fs.access(marker).then(() => true, () => false);
  if (!reached) return { reached: false };
  const probe = probeScenario({ name: `crash-${index}-${(spec.point ?? `update-ref-${spec.phase}`).replace(/[^a-z0-9-]+/gi, '-')}-${spec.nth}`, fixture: copyOf(dir), sessions: ['s1'] });
  const recorded = await dualRun({ workspace, scenario: probe, implementations: [] });
  return { reached: true, probe, recorded };
}
