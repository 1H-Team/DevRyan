// Segment replay (plan packages L3e to L3h, test side only): a native ledger
// that answers the methods it ports (the read-only ones, `maintainLedger`,
// `warm`, `prewarmView`, `restoreForeign`, `previewFileRestore`, the lease
// methods, the revert, redo and file-restore transactions, and the native
// admission, removal, continuation and shell families with the direct
// receipts: since L3h, every method of the seam) takes over a ledger the
// JavaScript wrote.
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
import { armEnvironment, referenceLib, replayRecording, resultMessage } from './dual-run-runner.mjs';
import { gitIn, writeProject } from './dual-run-fixture.mjs';
import { copyOf, probeScenario } from './dual-run-scenarios.mjs';
import { LEDGER_RULES, SAME_PLACE_CASES, codeUnitRelease, createRuleJudge, namedConflictReference } from './release-rules.mjs';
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
/** The native admission, removal, continuation and shell families and the direct receipts (plan package L3h, second part). */
export const NATIVE_METHODS = Object.freeze(['assertAdmission', 'registerNativeSession', 'holdNativeAdmission', 'releaseNativeAdmission', 'recoverNativeTransientHolds',
  'beginNativeRemoval', 'recoverNativeRemovalOwnership', 'abandonQuietNativeRemoval', 'commitNativeRemoval', 'prepareNativeRemovalMembers', 'stageNativeRemovalMember',
  'acknowledgeNativeRemoval', 'completeNativeRemoval', 'deferNativeContinuation', 'acknowledgeNativeContinuation', 'bindNativeShellJob', 'bindNativeShellNotification',
  'acknowledgeNativeShellCompletion', 'admitDirect', 'finishDirect']);
/** Every method the native ledger implements: what a segment replays after its cut (since L3h's second part, every method of the seam). */
export const PORTED_METHODS = Object.freeze([...READ_ONLY_METHODS, ...MAINTENANCE_METHODS, ...WARM_METHODS, ...VIEW_METHODS, ...RESTORE_METHODS, ...LEASE_METHODS, ...TRANSACTION_METHODS, ...NATIVE_METHODS]);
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
  referenceLib(); // the writer reuses this run's reference checkout (named in the environment it inherits)
  await new Promise((resolve, reject) => {
    const child = fork(path.join(here, 'compaction-writer.mjs'), [stage], { env: armEnvironment(stage), stdio: ['ignore', 'inherit', 'inherit', 'ipc'] });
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

// File names whose code-unit order (D25) differs from root collation (case,
// `_`, letters beyond ASCII) and from UTF-8 byte order (U+FF5A against a
// character beyond U+FFFF). Precomposed and free of case-only twins, so they
// stand unchanged on a case- and normalization-insensitive file system.
const UNICODE_NAMES = Object.freeze(['Zeta.js', 'alpha.js', '_under.js', '\u00c4rger.js', '\u0436.js', '\u{1d49c}.js', '\uff5a.js']);

/** Names a locale and a code-unit sort order differently (D25), as an ordinary project holds them. */
const MIXED_NAMES = Object.freeze(['a.txt', 'B.txt', '\u00e9.txt', '_x']);
const lines = (tag) => Array.from({ length: 12 }, (_, index) => `${tag} ${index + 1}\n`).join('');

/** A prepared conversation Revert's phases up to the file decision, as the coordinator walks them. */
const walkRevert = async (s, label, transaction) => {
  const tx = { directory: s.project, transactionID: transaction.id };
  await s.call(`${label}:stopped`, 'updateTransaction', { ...tx, expectedPhase: 'prepared', phase: 'stopped', boundaries: transaction.targets.map((target) => ({ id: target.id, revert: null })) });
  await s.call(`${label}:conversation`, 'updateTransaction', { ...tx, expectedPhase: 'stopped', phase: 'conversation' });
  await s.call(`${label}:files`, 'updateTransaction', { ...tx, expectedPhase: 'conversation', phase: 'files' });
  await s.call(`${label}:settle`, 'settleRevert', { ...tx, commit: true });
};

/**
 * What a user does with a ledger another version left (plan package M1-U):
 * read the history, finish what was pending as startup recovery does, take
 * back the oldest edit, redo it, and edit on top.
 */
export const adoptScenario = ({ name, fixture }) => ({
  name, description: 'A ledger another version wrote, adopted: read, its pending transactions finished, its oldest edit reverted and redone, a new edit on top.', fixture,
  async script(s) {
    const directory = s.project;
    // Identifiers are seeded per process generation: the ledger's writer drew the first generation's.
    await s.restart();
    const pending = await s.call('pending', 'pendingTransactions', { directory });
    for (const session of ['s1', 's2']) await s.call(`captured-${session}`, 'capturedSessionState', { directory, sessionID: session });
    await s.call('leases', 'activeLeases', { directory });
    for (const [index, transaction] of pending.entries()) {
      const tx = { directory, transactionID: transaction.id };
      const settled = await s.attempt(`pending-${index}:settle`, 'settleRevert', { ...tx, commit: true });
      if (!settled.ok) await s.attempt(`pending-${index}:cancel`, 'settleRevert', { ...tx, commit: false });
    }
    await s.call('warm', 'warm', { directory, refresh: true });
    await s.call('outcomes', 'executionOutcomes', { directory, sessionID: 's1', calls: [{ messageID: 'u1-assistant', callID: 'c1' }, { messageID: 'u2-assistant', callID: 'c2' }] });
    const revert = await s.attempt('oldest:prepare', 'prepareRevert', { directory, sessionID: 's1', messageID: 'u1' });
    if (revert.ok) {
      await s.attempt('oldest:settle', 'settleRevert', { directory, transactionID: revert.value.id, commit: true });
      const redo = await s.attempt('oldest:redo', 'prepareRedo', { directory, sessionID: 's1' });
      if (redo.ok) await s.attempt('oldest:redo-settle', 'settleRevert', { directory, transactionID: redo.value.id, commit: true });
    }
    await leaseEdit(s, 'top', { session: 's3', user: 't1', call: 'tc1', change: (view) => s.fs.append(path.join(view, 'src/m1/f0.js'), '// on top\n') });
    await s.call('pending-after', 'pendingTransactions', { directory });
  },
});

export const SEGMENT_SCENARIOS = Object.freeze([
  {
    name: 'segment-release',
    description: 'What an installed copy holds (plan package M1-U): two sessions\' creates, edits, a move and a delete over names a locale and a code-unit sort order differently; a Revert walked through every phase and its redo; a file restore and its redo; a new edit on top; a lease left open across cuts, then published; the oldest edit reverted last.',
    fixture: async (stage) => { await writeProject(path.join(stage, 'project'), { size: 'tiny' }); },
    async script(s) {
      const directory = s.project;
      const call = (user, id) => ({ sessionID: 's1', messageID: `${user}-assistant`, callID: id });
      await leaseEdit(s, 'names', { user: 'u1', call: 'c1', change: async (view) => {
        for (const name of MIXED_NAMES) await s.fs.write(path.join(view, name), lines(`first ${name}`));
        await s.fs.append(path.join(view, 'src/m1/f0.js'), '// the oldest edit\n');
      } });
      await leaseEdit(s, 'moved', { session: 's2', user: 'o1', call: 'oc1', change: async (view) => {
        await s.fs.rename(path.join(view, 'src/m0/f0.js'), path.join(view, 'src/m0/Moved.js'));
        await s.fs.rm(path.join(view, 'src/m1/f1.js'));
        await s.fs.append(path.join(view, 'a.txt'), 'another session\n');
      } });
      await leaseEdit(s, 'again', { user: 'u2', call: 'c2', change: async (view) => {
        for (const name of MIXED_NAMES) await s.fs.write(path.join(view, name), `again\n${lines(`first ${name}`)}${name === 'a.txt' ? 'another session\n' : ''}`);
      } });
      const revert = await s.call('revert:prepare', 'prepareRevert', { directory, sessionID: 's1', messageID: 'u2' });
      await walkRevert(s, 'revert', revert);
      const redo = await s.call('redo:prepare', 'prepareRedo', { directory, sessionID: 's1' });
      await s.call('redo:settle', 'settleRevert', { directory, transactionID: redo.id, commit: true });
      const restore = async (label, revision, extra = {}) => {
        const selection = { directory, sessionID: 's1', revision, calls: [call('u2', 'c2')], ...extra };
        const proof = await s.call(`${label}:preview`, 'previewFileRestore', selection);
        const transaction = await s.call(`${label}:prepare`, 'prepareFileRestore', { ...selection, proof });
        await s.call(`${label}:settle`, 'settleRevert', { directory, transactionID: transaction.id, commit: true });
      };
      await restore('restore', 'r1');
      await restore('restore-redo', 'r1-redo', { redo: true });
      await leaseEdit(s, 'new', { user: 'u3', call: 'c3', change: (view) => s.fs.append(path.join(view, 'B.txt'), 'a new edit\n') });
      await leaseEdit(s, 'open', { session: 's2', user: 'o2', call: 'oc2', change: (view) => s.fs.append(path.join(view, '_x'), 'published later\n') });
      const oldest = await s.call('oldest:prepare', 'prepareRevert', { directory, sessionID: 's1', messageID: 'u1' });
      await s.call('oldest:settle', 'settleRevert', { directory, transactionID: oldest.id, commit: true });
      await s.call('outcomes', 'executionOutcomes', { directory, sessionID: 's1', calls: [{ messageID: 'u1-assistant', callID: 'c1' }, { messageID: 'u2-assistant', callID: 'c2' }] });
      await s.call('pending-after', 'pendingTransactions', { directory });
    },
  },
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
    description: 'File-restore proofs over confined edits the JavaScript published: a project with no ledger, every refusal of a selection (no calls, an unknown call, a message that is not the lease\'s), one call\'s proof (an append; a created and a deleted file; a binary write; files whose names mix case, `_` and characters beyond ASCII, inside and beyond the Basic Multilingual Plane, whose code-unit order is neither the locale\'s nor UTF-8\'s), a call a later edit built on, two calls together, a redo, and an outside edit not yet recorded (working_tree_changed).',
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
        for (const name of UNICODE_NAMES) await s.fs.write(path.join(view, 'src', name), `// ${name}, created by the third\n`);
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
    description: 'File restores (plan package L3h): every refusal of a selection and a proof; one call\'s restore by a valid proof (its paths mix case, `_` and characters beyond ASCII, so its rows are ordered by code unit) (again, with other calls, with another proof, another restore and a Revert refused while it is pending), read, settled, settled again, and its redo.',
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
        for (const name of UNICODE_NAMES) await s.fs.write(inView(view, `src/${name}`), `// ${name}, created by the second\n`);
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
    name: 'segment-native-admission',
    description: 'The native admission family (plan package L3h, second part): sessions registered and refused (invalid, unknown parent, held parent, new parent, another logical directory), holds taken, repeated and refused (unknown session, retention mismatch), the lineage held, releases refused and made, transient holds recovered (refused owners, two released, none left), continuations deferred (deduplicated) and acknowledged or refused (no admission, held, stale or missing revision, no shell job, an operation that is not a string).',
    fixture: async (stage) => { await writeProject(path.join(stage, 'project'), { size: 'tiny' }); },
    async script(s) {
      const directory = s.project, nested = path.join(s.project, 'src');
      const at = (extra) => ({ directory, ...extra });
      await s.attempt('register-null', 'registerNativeSession', null);
      await s.attempt('register-invalid', 'registerNativeSession', at({ sessionID: '' }));
      await s.attempt('register-bad-parent', 'registerNativeSession', at({ sessionID: 'a1', parentID: '' }));
      await s.call('register-a1', 'registerNativeSession', at({ sessionID: 'a1' }));
      await s.attempt('register-unknown-parent', 'registerNativeSession', at({ sessionID: 'a2', parentID: 'nobody' }));
      await s.call('register-a2', 'registerNativeSession', at({ sessionID: 'a2', parentID: 'a1' }));
      await s.call('register-a2-again', 'registerNativeSession', at({ sessionID: 'a2', parentID: 'a1' }));
      await s.attempt('register-a2-reparent', 'registerNativeSession', at({ sessionID: 'a2', parentID: 'other' }));
      await s.attempt('register-a1-nested', 'registerNativeSession', { directory: nested, sessionID: 'a1' });
      await s.attempt('assert-a1-nested', 'assertAdmission', { directory: nested, sessionID: 'a1' });
      await s.attempt('assert-invalid', 'assertAdmission', at({ sessionID: 7 }));
      await s.call('assert-a2', 'assertAdmission', at({ sessionID: 'a2' }));
      await s.attempt('hold-invalid', 'holdNativeAdmission', at({ sessionID: 'a1', ownerID: '' }));
      await s.attempt('hold-unknown', 'holdNativeAdmission', at({ sessionID: 'nobody', ownerID: 'o1' }));
      const hold = await s.call('hold-a1', 'holdNativeAdmission', at({ sessionID: 'a1', ownerID: 'o1' }));
      await s.call('hold-a1-again', 'holdNativeAdmission', at({ sessionID: 'a1', ownerID: 'o1' }));
      await s.attempt('hold-a1-retention-invalid', 'holdNativeAdmission', at({ sessionID: 'a1', ownerID: 'o1', retentionInstanceID: 'r'.repeat(1025) }));
      await s.attempt('hold-a1-retention-other', 'holdNativeAdmission', at({ sessionID: 'a1', ownerID: 'o1', retentionInstanceID: 'r9' }));
      await s.attempt('register-a3-held-parent', 'registerNativeSession', at({ sessionID: 'a3', parentID: 'a1' }));
      await s.attempt('assert-a2-held', 'assertAdmission', at({ sessionID: 'a2' }));
      await s.attempt('release-invalid', 'releaseNativeAdmission', at({ sessionID: 'a1', ownerID: 'o1', holdID: hold.id, expectedRevision: 1.5 }));
      await s.attempt('release-no-state', 'releaseNativeAdmission', at({ sessionID: 'a2', ownerID: 'o1', holdID: hold.id, expectedRevision: 0 }));
      await s.attempt('release-stale', 'releaseNativeAdmission', at({ sessionID: 'a1', ownerID: 'o1', holdID: hold.id, expectedRevision: hold.revision + 1 }));
      await s.attempt('release-other-hold', 'releaseNativeAdmission', at({ sessionID: 'a1', ownerID: 'o1', holdID: 'not-a-hold', expectedRevision: hold.revision }));
      await s.attempt('release-other-owner', 'releaseNativeAdmission', at({ sessionID: 'a1', ownerID: 'o2', holdID: hold.id, expectedRevision: hold.revision }));
      await s.call('release-a1', 'releaseNativeAdmission', at({ sessionID: 'a1', ownerID: 'o1', holdID: hold.id, expectedRevision: hold.revision }));
      await s.call('register-a3', 'registerNativeSession', at({ sessionID: 'a3', parentID: 'a1' }));
      await s.call('hold-a2-retention', 'holdNativeAdmission', at({ sessionID: 'a2', ownerID: 'keeper', retentionInstanceID: 'ret-1' }));
      await s.call('hold-a2-retention-again', 'holdNativeAdmission', at({ sessionID: 'a2', ownerID: 'keeper', retentionInstanceID: 'ret-1' }));
      await s.call('hold-a2-transient', 'holdNativeAdmission', at({ sessionID: 'a2', ownerID: 'tmp' }));
      await s.call('hold-a3-transient', 'holdNativeAdmission', at({ sessionID: 'a3', ownerID: 'tmp' }));
      await s.attempt('recover-transient-number', 'recoverNativeTransientHolds', at({ ownerID: 7 }));
      await s.attempt('recover-transient-pattern', 'recoverNativeTransientHolds', at({ ownerID: 'tmp!' }));
      await s.call('recover-transient', 'recoverNativeTransientHolds', at({ ownerID: 'tmp' }));
      await s.call('recover-transient-again', 'recoverNativeTransientHolds', at({ ownerID: 'tmp' }));
      await s.call('retention-holds', 'nativeRetentionHolds', at({ ownerID: 'keeper' }));
      await s.attempt('defer-invalid', 'deferNativeContinuation', at({ sessionID: 'a1', operation: '' }));
      await s.attempt('defer-unknown', 'deferNativeContinuation', at({ sessionID: 'nobody', operation: 'execution.wake' }));
      await s.call('defer-wake', 'deferNativeContinuation', at({ sessionID: 'a1', operation: 'execution.wake' }));
      await s.call('defer-wake-again', 'deferNativeContinuation', at({ sessionID: 'a1', operation: 'execution.wake' }));
      await s.call('defer-custom', 'deferNativeContinuation', at({ sessionID: 'a1', operation: 'custom.operation' }));
      await s.call('defer-a2', 'deferNativeContinuation', at({ sessionID: 'a2', operation: 'execution.wake' }));
      const { revision } = await s.call('state-a1', 'nativeAdmissionState', at({ sessionID: 'a1' }));
      await s.attempt('ack-no-session', 'acknowledgeNativeContinuation', at({ sessionID: 'nobody', operation: 'execution.wake', expectedRevision: 0 }));
      await s.attempt('ack-held', 'acknowledgeNativeContinuation', at({ sessionID: 'a2', operation: 'execution.wake', expectedRevision: 0 }));
      await s.attempt('ack-wake-stale', 'acknowledgeNativeContinuation', at({ sessionID: 'a1', operation: 'execution.wake', expectedRevision: revision + 1 }));
      await s.attempt('ack-wake-text-revision', 'acknowledgeNativeContinuation', at({ sessionID: 'a1', operation: 'execution.wake', expectedRevision: String(revision) }));
      await s.attempt('ack-shell-stale', 'acknowledgeNativeContinuation', at({ sessionID: 'a1', operation: 'shell.complete:j9', expectedRevision: revision + 1 }));
      await s.attempt('ack-shell-no-job', 'acknowledgeNativeContinuation', at({ sessionID: 'a1', operation: 'shell.complete:j9', expectedRevision: revision }));
      await s.attempt('ack-number-operation', 'acknowledgeNativeContinuation', at({ sessionID: 'a1', operation: 7, expectedRevision: revision }));
      await s.call('ack-custom', 'acknowledgeNativeContinuation', at({ sessionID: 'a1', operation: 'custom.operation' }));
      await s.call('ack-wake', 'acknowledgeNativeContinuation', at({ sessionID: 'a1', operation: 'execution.wake', expectedRevision: revision }));
      await s.call('continuations-a1', 'nativeContinuations', at({ sessionID: 'a1' }));
      await s.call('state-a2', 'nativeAdmissionState', at({ sessionID: 'a2' }));
    },
  },
  {
    name: 'segment-native-removal',
    description: 'The native removal family (plan package L3h, second part): intents begun and refused (invalid, unknown root, an ancestor of a live intent, another owner, the same owner answered again, a held root), every refused commit (unknown intent, another owner, members not an array, empty, duplicated, without the root, in another directory, an orphan, a cycle, a changed parent, a null member, a revoked grant, a beforeCommit that is not a function), members prepared, a commit, dispositions staged and acknowledged with every refusal, the removal completed early and in full; a quiet intent refused on a changed retention hold, abandoned and refused to abandon.',
    fixture: async (stage) => { await writeProject(path.join(stage, 'project'), { size: 'tiny' }); },
    async script(s) {
      const directory = s.project;
      const at = (extra) => ({ directory, ...extra });
      for (const [id, parentID] of [['r1'], ['r2', 'r1'], ['r3', 'r2'], ['r4', 'r1'], ['q1'], ['h1']]) {
        await s.call(`register-${id}`, 'registerNativeSession', at({ sessionID: id, ...(parentID ? { parentID } : {}) }));
      }
      await s.attempt('begin-null', 'beginNativeRemoval', null);
      await s.attempt('begin-invalid', 'beginNativeRemoval', at({ rootSessionID: '', ownerID: 'remover' }));
      await s.attempt('begin-unknown', 'beginNativeRemoval', at({ rootSessionID: 'nobody', ownerID: 'remover' }));
      await s.call('hold-h1', 'holdNativeAdmission', at({ sessionID: 'h1', ownerID: 'holder' }));
      await s.attempt('begin-held', 'beginNativeRemoval', at({ rootSessionID: 'h1', ownerID: 'remover' }));
      const intent = await s.call('begin-r2', 'beginNativeRemoval', at({ rootSessionID: 'r2', ownerID: 'remover' }));
      await s.call('begin-r2-again', 'beginNativeRemoval', at({ rootSessionID: 'r2', ownerID: 'remover' }));
      await s.attempt('begin-r2-other-owner', 'beginNativeRemoval', at({ rootSessionID: 'r2', ownerID: 'intruder' }));
      await s.attempt('begin-r1-ancestor', 'beginNativeRemoval', at({ rootSessionID: 'r1', ownerID: 'remover' }));
      const owner = at({ intentID: intent.id, ownerID: 'remover' });
      const member = (id, parentID, extra = {}) => ({ id, parentID, directory, ...extra });
      const members = [member('r2', 'r1'), member('r3', 'r2'), member('r5', 'r3')];
      await s.attempt('commit-unknown', 'commitNativeRemoval', at({ intentID: 'none', ownerID: 'remover', members }));
      await s.attempt('commit-other-owner', 'commitNativeRemoval', { ...owner, ownerID: 'intruder', members });
      await s.attempt('commit-object-members', 'commitNativeRemoval', { ...owner, members: {} });
      await s.attempt('commit-no-members', 'commitNativeRemoval', { ...owner, members: [] });
      await s.attempt('commit-duplicate', 'commitNativeRemoval', { ...owner, members: [member('r2', 'r1'), member('r2', 'r1')] });
      await s.attempt('commit-no-root', 'commitNativeRemoval', { ...owner, members: [member('r3', 'r2')] });
      await s.attempt('commit-elsewhere', 'commitNativeRemoval', { ...owner, members: [member('r2', 'r1', { directory: path.join(directory, 'src') })] });
      await s.attempt('commit-orphan', 'commitNativeRemoval', { ...owner, members: [member('r2', 'r1'), member('r3', 'zz')] });
      await s.attempt('commit-cycle', 'commitNativeRemoval', { ...owner, members: [member('r2', 'r1'), member('x1', 'x2'), member('x2', 'x1')] });
      await s.attempt('commit-changed-parent', 'commitNativeRemoval', { ...owner, members: [member('r2', 'r1'), member('r4', 'r2')] });
      await s.attempt('commit-null-member', 'commitNativeRemoval', { ...owner, members: [member('r2', 'r1'), null] });
      await s.attempt('commit-revoked', 'commitNativeRemoval', { ...owner, members, beforeCommit: { $fn: 'throw', code: 'grant_revoked' } });
      await s.attempt('commit-not-a-function', 'commitNativeRemoval', { ...owner, members, beforeCommit: 5 });
      await s.call('prepare-members', 'prepareNativeRemovalMembers', { ...owner, members });
      await s.call('read-prepared', 'nativeRemoval', owner);
      await s.attempt('stage-preparing', 'stageNativeRemovalMember', { ...owner, sessionID: 'r3', inboxIDs: [], pendingIDs: [] });
      await s.call('commit', 'commitNativeRemoval', { ...owner, members, beforeCommit: { $fn: 'noop' } });
      await s.attempt('commit-again', 'commitNativeRemoval', { ...owner, members, beforeCommit: { $fn: 'noop' } });
      await s.attempt('stage-other-owner', 'stageNativeRemovalMember', { ...owner, ownerID: 'intruder', sessionID: 'r3', inboxIDs: [], pendingIDs: [] });
      await s.attempt('stage-not-member', 'stageNativeRemovalMember', { ...owner, sessionID: 'r1', inboxIDs: [], pendingIDs: [] });
      await s.attempt('stage-ids-not-array', 'stageNativeRemovalMember', { ...owner, sessionID: 'r3', inboxIDs: 'm1', pendingIDs: [] });
      await s.attempt('stage-invalid-id', 'stageNativeRemovalMember', { ...owner, sessionID: 'r3', inboxIDs: [], pendingIDs: [''] });
      await s.attempt('ack-undisposed', 'acknowledgeNativeRemoval', { ...owner, sessionID: 'r3', inboxIDs: [], pendingIDs: [] });
      await s.call('stage-r3', 'stageNativeRemovalMember', { ...owner, sessionID: 'r3', inboxIDs: ['msg_in_r3'], pendingIDs: [] });
      await s.call('stage-r3-again', 'stageNativeRemovalMember', { ...owner, sessionID: 'r3', inboxIDs: ['msg_in_r3'], pendingIDs: [] });
      await s.attempt('stage-r3-changed', 'stageNativeRemovalMember', { ...owner, sessionID: 'r3', inboxIDs: [], pendingIDs: [] });
      await s.attempt('ack-r3-changed', 'acknowledgeNativeRemoval', { ...owner, sessionID: 'r3', inboxIDs: ['msg_in_r3'], pendingIDs: ['msg_pending'] });
      await s.call('ack-r3', 'acknowledgeNativeRemoval', { ...owner, sessionID: 'r3', inboxIDs: ['msg_in_r3'], pendingIDs: [] });
      await s.call('ack-r3-again', 'acknowledgeNativeRemoval', { ...owner, sessionID: 'r3', inboxIDs: ['msg_in_r3'], pendingIDs: [] });
      await s.attempt('complete-early', 'completeNativeRemoval', owner);
      await s.attempt('complete-other-owner', 'completeNativeRemoval', { ...owner, ownerID: 'intruder' });
      for (const id of ['r2', 'r5']) {
        await s.call(`stage-${id}`, 'stageNativeRemovalMember', { ...owner, sessionID: id, inboxIDs: [], pendingIDs: [] });
        await s.call(`ack-${id}`, 'acknowledgeNativeRemoval', { ...owner, sessionID: id, inboxIDs: [], pendingIDs: [] });
      }
      await s.call('complete', 'completeNativeRemoval', owner);
      await s.call('complete-again', 'completeNativeRemoval', owner);
      await s.call('removals', 'nativeRemovals', { directory });
      await s.attempt('abandon-completed', 'abandonQuietNativeRemoval', owner);
      // Quiet removal from a retention hold (`beginNativeRemoval`'s quietHold).
      const retention = await s.call('hold-q1-retention', 'holdNativeAdmission', at({ sessionID: 'q1', ownerID: 'keeper', retentionInstanceID: 'ret-q' }));
      const quiet = { id: retention.id, revision: retention.revision, retentionInstanceID: 'ret-q' };
      await s.attempt('quiet-stale-revision', 'beginNativeRemoval', at({ rootSessionID: 'q1', ownerID: 'keeper', quietHold: { ...quiet, revision: quiet.revision + 1 } }));
      await s.attempt('quiet-other-owner', 'beginNativeRemoval', at({ rootSessionID: 'q1', ownerID: 'stranger', quietHold: quiet }));
      await s.attempt('quiet-other-instance', 'beginNativeRemoval', at({ rootSessionID: 'q1', ownerID: 'keeper', quietHold: { ...quiet, retentionInstanceID: 'ret-other' } }));
      await s.attempt('quiet-unheld', 'beginNativeRemoval', at({ rootSessionID: 'r4', ownerID: 'keeper', quietHold: quiet }));
      const quietIntent = await s.call('quiet-begin', 'beginNativeRemoval', at({ rootSessionID: 'q1', ownerID: 'keeper', quietHold: quiet }));
      await s.attempt('abandon-other-owner', 'abandonQuietNativeRemoval', at({ intentID: quietIntent.id, ownerID: 'stranger' }));
      await s.call('abandon', 'abandonQuietNativeRemoval', at({ intentID: quietIntent.id, ownerID: 'keeper' }));
      await s.attempt('abandon-again', 'abandonQuietNativeRemoval', at({ intentID: quietIntent.id, ownerID: 'keeper' }));
      await s.call('state-q1', 'nativeAdmissionState', at({ sessionID: 'q1' }));
      await s.call('state-r3', 'nativeAdmissionState', at({ sessionID: 'r3' }));
    },
  },
  {
    name: 'segment-native-inherit',
    description: 'Removal ownership recovered from a checkpoint ref (plan package L3h, second part): every refused proof (owner, checkpoint, object ID, source owner), a checkpoint ref that does not exist (the Git error), another object ID, the caller\'s own intents (0); then checkpoints of the ledger\'s own state tree: a member holding another controller\'s plain hold refused unless that controller is the source owner, a foreign live intent the checkpoint does not hold refused, and both intents adopted (2) once the checkpoint holds them, the settled plain holds released.',
    fixture: async (stage) => { await writeProject(path.join(stage, 'project'), { size: 'tiny' }); },
    async script(s) {
      const directory = s.project;
      const at = (extra) => ({ directory, ...extra });
      const project = await s.call('project-directory', 'projectDirectory', { directory });
      const gitDir = path.join(s.storage, createHash('sha256').update(project).digest('hex'), 'git');
      // A checkpoint of the ledger's state tree as it stands (deterministic: no record of this ledger holds a time).
      const checkpoint = async (name) => {
        const tree = gitIn(gitDir, ['--git-dir', gitDir, 'rev-parse', 'refs/devryan/state^{tree}']).toString().trim();
        await s.fs.write(path.join(gitDir, `refs/devryan/migration/${name}/state`), `${tree}\n`);
        return tree;
      };
      await s.call('register-p1', 'registerNativeSession', at({ sessionID: 'p1' }));
      await s.call('register-p2', 'registerNativeSession', at({ sessionID: 'p2', parentID: 'p1' }));
      await s.call('register-p3', 'registerNativeSession', at({ sessionID: 'p3' }));
      const proof = (checkpointID, sourceOID, extra = {}) => at({ ownerID: 'adopter', checkpointID, sourceOID, ...extra });
      const zero = '0'.repeat(40);
      await s.attempt('recover-null', 'recoverNativeRemovalOwnership', null);
      await s.attempt('recover-bad-owner', 'recoverNativeRemovalOwnership', { ...proof('cp-0', zero), ownerID: '' });
      await s.attempt('recover-bad-checkpoint', 'recoverNativeRemovalOwnership', proof('', zero));
      await s.attempt('recover-bad-oid', 'recoverNativeRemovalOwnership', proof('cp-0', 'not-an-oid'));
      await s.attempt('recover-no-oid', 'recoverNativeRemovalOwnership', at({ ownerID: 'adopter', checkpointID: 'cp-0' }));
      await s.attempt('recover-bad-source-owner', 'recoverNativeRemovalOwnership', proof('cp-0', zero, { sourceOwnerID: '' }));
      await s.attempt('recover-missing-ref', 'recoverNativeRemovalOwnership', proof('cp-0', zero));
      // The previous owner's intent on p1 (with its child), two plain holds on p2 beside the removal hold.
      const intent = await s.call('begin-p1', 'beginNativeRemoval', at({ rootSessionID: 'p1', ownerID: 'previous' }));
      const members = [{ id: 'p1', parentID: null, directory }, { id: 'p2', parentID: 'p1', directory }];
      await s.call('commit-p1', 'commitNativeRemoval', at({ intentID: intent.id, ownerID: 'previous', members, beforeCommit: { $fn: 'noop' } }));
      await s.call('hold-p2-previous', 'holdNativeAdmission', at({ sessionID: 'p2', ownerID: 'previous' }));
      await s.call('hold-p2-stranger', 'holdNativeAdmission', at({ sessionID: 'p2', ownerID: 'stranger' }));
      const first = await checkpoint('cp-1');
      await s.attempt('recover-wrong-oid', 'recoverNativeRemovalOwnership', proof('cp-1', zero));
      await s.call('recover-own', 'recoverNativeRemovalOwnership', { ...proof('cp-1', first), ownerID: 'previous' });
      await s.attempt('recover-unsettled', 'recoverNativeRemovalOwnership', proof('cp-1', first));
      // p3's intent after the checkpoint: foreign and absent from it.
      await s.call('begin-p3', 'beginNativeRemoval', at({ rootSessionID: 'p3', ownerID: 'other' }));
      await s.attempt('recover-foreign-absent', 'recoverNativeRemovalOwnership', proof('cp-1', first, { sourceOwnerID: 'stranger' }));
      const second = await checkpoint('cp-2');
      await s.call('recover', 'recoverNativeRemovalOwnership', proof('cp-2', second, { sourceOwnerID: 'stranger' }));
      await s.call('read-p1-intent', 'nativeRemoval', at({ intentID: intent.id }));
      await s.call('removals', 'nativeRemovals', { directory });
      await s.call('state-p2', 'nativeAdmissionState', at({ sessionID: 'p2' }));
      await s.call('recover-again', 'recoverNativeRemovalOwnership', proof('cp-2', second, { sourceOwnerID: 'stranger' }));
    },
  },
  {
    name: 'segment-native-shell',
    description: 'Background shell jobs (plan package L3h, second part): a job bound to a claimed process lease and refused (invalid fields, an empty or oversized command, an unknown lease, a control lease, another call, a held session, a reverted generation, another command, a pointer of another lease), its notice bound and refused (no job, another notice, an item delivery without a hash, a hash that is not hex, a delivery that is neither queue nor steer, another hash), delivery refused before publication and made after it, then the shell continuation acknowledged after every refusal (no delivered notice, another generation, an invalid assistant ID, another user message).',
    fixture: async (stage) => { await writeProject(path.join(stage, 'project'), { size: 'tiny' }); },
    async script(s) {
      const directory = s.project;
      const at = (extra) => ({ directory, ...extra });
      await s.call('prompt', 'registerPrompt', at({ sessionID: 's1', userMessageID: 'u1' }));
      const lease = await s.call('begin', 'begin', at({ sessionID: 's1', userMessageID: 'u1', messageID: 'u1-assistant', callID: 'c1', kind: 'process' }));
      await s.call('claim', 'claimLease', at({ token: lease.token, kind: 'process' }));
      const control = await s.call('control:begin', 'begin', at({ sessionID: 's1', userMessageID: 'u1', messageID: 'u1-assistant', callID: 'c2', kind: 'control' }));
      await s.call('control:claim', 'claimLease', at({ token: control.token, kind: 'control' }));
      const job = at({ token: lease.token, jobID: 'job1', sessionID: 's1', messageID: 'u1-assistant', callID: 'c1' });
      await s.attempt('bind-null', 'bindNativeShellJob', null);
      await s.attempt('bind-invalid', 'bindNativeShellJob', { ...job, jobID: '', command: 'npm run dev' });
      await s.attempt('bind-no-command', 'bindNativeShellJob', { ...job, command: '' });
      await s.attempt('bind-number-command', 'bindNativeShellJob', { ...job, command: 7 });
      await s.attempt('bind-long-command', 'bindNativeShellJob', { ...job, command: 'x'.repeat(1024 * 1024 + 1) });
      await s.attempt('bind-unknown-lease', 'bindNativeShellJob', { ...job, token: 'no-such-lease', command: 'npm run dev' });
      await s.attempt('bind-control', 'bindNativeShellJob', { ...job, token: control.token, callID: 'c2', command: 'npm run dev' });
      await s.attempt('bind-other-call', 'bindNativeShellJob', { ...job, callID: 'c9', command: 'npm run dev' });
      const hold = await s.call('hold', 'holdNativeAdmission', at({ sessionID: 's1', ownerID: 'holder' }));
      await s.attempt('bind-held', 'bindNativeShellJob', { ...job, command: 'npm run dev' });
      await s.call('release', 'releaseNativeAdmission', at({ sessionID: 's1', ownerID: 'holder', holdID: hold.id, expectedRevision: hold.revision }));
      await s.call('bind', 'bindNativeShellJob', { ...job, command: 'npm run dev' });
      await s.call('bind-again', 'bindNativeShellJob', { ...job, command: 'npm run dev' });
      await s.attempt('bind-other-command', 'bindNativeShellJob', { ...job, command: 'npm test' });
      await s.attempt('bind-other-job', 'bindNativeShellJob', { ...job, jobID: 'job2', command: 'npm run dev' });
      const notice = at({ sessionID: 's1', jobID: 'job1', notificationID: 'msg_notice_1' });
      await s.attempt('notice-invalid', 'bindNativeShellNotification', { ...notice, notificationID: '' });
      await s.attempt('notice-no-job', 'bindNativeShellNotification', { ...notice, jobID: 'job9' });
      await s.attempt('notice-delivery-alone', 'bindNativeShellNotification', { ...notice, itemDelivery: 'queue' });
      await s.attempt('notice-hash-not-hex', 'bindNativeShellNotification', { ...notice, itemHash: 'z'.repeat(64), itemDelivery: 'queue' });
      await s.attempt('notice-hash-number', 'bindNativeShellNotification', { ...notice, itemHash: 7, itemDelivery: 'queue' });
      await s.attempt('notice-bad-delivery', 'bindNativeShellNotification', { ...notice, itemHash: 'c'.repeat(64), itemDelivery: 'later' });
      await s.call('notice', 'bindNativeShellNotification', { ...notice, itemHash: 'c'.repeat(64), itemDelivery: 'queue' });
      await s.call('notice-again', 'bindNativeShellNotification', { ...notice, itemHash: 'c'.repeat(64), itemDelivery: 'queue' });
      await s.call('notice-plain', 'bindNativeShellNotification', notice);
      await s.attempt('notice-other-hash', 'bindNativeShellNotification', { ...notice, itemHash: 'd'.repeat(64), itemDelivery: 'queue' });
      await s.attempt('notice-other-delivery', 'bindNativeShellNotification', { ...notice, itemHash: 'c'.repeat(64), itemDelivery: 'steer' });
      await s.attempt('notice-other', 'bindNativeShellNotification', { ...notice, notificationID: 'msg_notice_2' });
      await s.attempt('deliver-early', 'acknowledgeNativeShellCompletion', notice);
      await s.attempt('deliver-other-notice', 'acknowledgeNativeShellCompletion', { ...notice, notificationID: 'msg_notice_2' });
      await s.attempt('deliver-no-job', 'acknowledgeNativeShellCompletion', { ...notice, jobID: 'job9' });
      await s.call('defer-shell', 'deferNativeContinuation', at({ sessionID: 's1', operation: 'shell.complete:job1' }));
      const { revision } = await s.call('state', 'nativeAdmissionState', at({ sessionID: 's1' }));
      const continued = at({ sessionID: 's1', operation: 'shell.complete:job1', userMessageID: 'msg_notice_1', assistantMessageID: 'msg_assistant', expectedRevision: revision });
      await s.attempt('ack-shell-undelivered', 'acknowledgeNativeContinuation', continued);
      await s.fs.append(path.join(lease.workingDirectory, 'src/m0/f0.js'), '// shell output\n');
      await s.terminate(lease);
      await s.call('finish', 'finish', at({ token: lease.token }));
      await s.call('deliver', 'acknowledgeNativeShellCompletion', notice);
      await s.call('deliver-again', 'acknowledgeNativeShellCompletion', notice);
      await s.attempt('ack-shell-bad-assistant', 'acknowledgeNativeContinuation', { ...continued, assistantMessageID: '' });
      await s.attempt('ack-shell-other-message', 'acknowledgeNativeContinuation', { ...continued, userMessageID: 'msg_other' });
      await s.call('ack-shell', 'acknowledgeNativeContinuation', continued);
      await s.call('job', 'nativeShellJob', at({ sessionID: 's1', jobID: 'job1' }));
      await s.call('cleanup', 'cleanupLease', at({ token: lease.token }));
      await s.call('control:finish', 'finish', at({ token: control.token }));
      // Another lease of the session: the job's pointer names the first.
      const other = await s.call('other:begin', 'begin', at({ sessionID: 's1', userMessageID: 'u1', messageID: 'u1-assistant', callID: 'c3', kind: 'process' }));
      await s.call('other:claim', 'claimLease', at({ token: other.token, kind: 'process' }));
      await s.attempt('bind-pointer-other', 'bindNativeShellJob', { ...job, token: other.token, callID: 'c3', command: 'npm run dev' });
      await s.terminate(other);
      await s.call('other:finish', 'finish', at({ token: other.token }));
      await s.call('other:cleanup', 'cleanupLease', at({ token: other.token }));
      // Reverted: the session's generation moves past the published lease's.
      const revert = await s.call('revert:prepare', 'prepareRevert', at({ sessionID: 's1', messageID: 'u1' }));
      await s.call('revert:settle', 'settleRevert', at({ transactionID: revert.id, commit: true }));
      await s.attempt('bind-reverted', 'bindNativeShellJob', { ...job, jobID: 'job3', command: 'npm run dev' });
      await s.call('defer-shell-again', 'deferNativeContinuation', at({ sessionID: 's1', operation: 'shell.complete:job1' }));
      const after = await s.call('state-after', 'nativeAdmissionState', at({ sessionID: 's1' }));
      await s.attempt('ack-shell-reverted', 'acknowledgeNativeContinuation', { ...continued, expectedRevision: after.revision });
      await s.call('continuations', 'nativeContinuations', at({ sessionID: 's1' }));
    },
  },
  {
    name: 'segment-direct',
    description: 'Direct receipts one at a time (plan package L3h, second part): admission refused (invalid scope, a provisional boundary, a reverted boundary, a held session, a reverting session, a cancelled call, a call already started) and granted; finishes refused (invalid scope, token, generation and fingerprint, an untrusted effect, a cancelled call, another generation, a token already used by a lease, a reverting session), made with a reviewed effect, retried after a lost response (the same receipt), and refused for another fingerprint.',
    fixture: async (stage) => { await writeProject(path.join(stage, 'project'), { size: 'tiny' }); },
    async script(s) {
      const directory = s.project;
      const scope = (session, user, call, extra = {}) => ({ directory, sessionID: session, userMessageID: user, messageID: `${user}-assistant`, callID: call, ...extra });
      const token = (n) => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
      const finishOf = (base, n, extra = {}) => ({ ...base, token: token(n), generation: 0, executionFingerprint: 'd'.repeat(64), ...extra });
      await s.attempt('admit-null', 'admitDirect', null);
      await s.attempt('finish-null', 'finishDirect', null);
      await s.attempt('admit-invalid', 'admitDirect', scope('s1', 'u1', ''));
      await s.call('prompt-u1', 'registerPrompt', { directory, sessionID: 's1', userMessageID: 'u1' });
      const direct = scope('s1', 'u1', 'd1');
      const { generation } = await s.call('admit', 'admitDirect', direct);
      await s.attempt('finish-invalid-scope', 'finishDirect', finishOf(scope('s1', 'u1', ''), 1));
      await s.attempt('finish-invalid-token', 'finishDirect', finishOf(direct, 1, { token: 'not-a-token' }));
      await s.attempt('finish-invalid-generation', 'finishDirect', finishOf(direct, 1, { generation: 0.5 }));
      await s.attempt('finish-invalid-fingerprint', 'finishDirect', finishOf(direct, 1, { executionFingerprint: 'D'.repeat(64) }));
      await s.attempt('finish-untrusted-effect', 'finishDirect', finishOf(direct, 1, { effect: { tool: 'bash', origin: 'native' } }));
      await s.attempt('finish-other-generation', 'finishDirect', finishOf(direct, 1, { generation: generation + 1 }));
      const read = { kind: 'native', id: 'opencode.tool.read', manifestDigest: 'b'.repeat(64), capabilities: ['read'] };
      await s.call('finish', 'finishDirect', finishOf(direct, 1, { generation, effect: { tool: 'read', origin: read, reviewedOrigin: read } }));
      await s.call('finish-retried', 'finishDirect', finishOf(direct, 1, { generation, effect: { tool: 'read', origin: read, reviewedOrigin: read } }));
      await s.attempt('finish-other-fingerprint', 'finishDirect', finishOf(direct, 1, { generation, executionFingerprint: 'e'.repeat(64) }));
      await s.attempt('finish-other-token', 'finishDirect', finishOf(direct, 2, { generation }));
      await s.attempt('admit-started', 'admitDirect', direct);
      await s.call('lease', 'leaseForCall', { directory, sessionID: 's1', callID: 'd1' });
      await s.call('receipt', 'executionReceipt', { directory, token: token(1) });
      // A call whose lease exists (begun): the finish answers capture_identity_mismatch.
      await s.call('begin-c1', 'begin', scope('s1', 'u1', 'c1', { kind: 'control' }));
      await s.attempt('finish-leased', 'finishDirect', finishOf(scope('s1', 'u1', 'c1'), 3, { generation }));
      await s.call('cancel-d2', 'cancelUnstartedCall', { directory, sessionID: 's1', messageID: 'u1-assistant', callID: 'd2' });
      await s.attempt('admit-cancelled', 'admitDirect', scope('s1', 'u1', 'd2'));
      await s.attempt('finish-cancelled', 'finishDirect', finishOf(scope('s1', 'u1', 'd2'), 4, { generation }));
      await s.call('reserve-u2', 'reservePromptBoundary', { directory, sessionID: 's1', userMessageID: 'u2', fingerprint: 'a'.repeat(64), candidateHash: 'b'.repeat(64) });
      await s.attempt('admit-provisional', 'admitDirect', scope('s1', 'u2', 'd3'));
      const hold = await s.call('hold', 'holdNativeAdmission', { directory, sessionID: 's1', ownerID: 'holder' });
      await s.attempt('admit-held', 'admitDirect', scope('s1', 'u1', 'd4'));
      await s.call('release', 'releaseNativeAdmission', { directory, sessionID: 's1', ownerID: 'holder', holdID: hold.id, expectedRevision: hold.revision });
      // A child under a reverting parent: the lineage walk refuses it.
      await s.call('register-k1', 'registerChild', { directory, sessionID: 'k1', parentID: 's1', parentCallID: 'd1' });
      await s.call('prompt-k1', 'registerPrompt', { directory, sessionID: 'k1', userMessageID: 'ku1', parentID: 's1' });
      await s.call('direct-k1', 'finishDirect', finishOf(scope('k1', 'ku1', 'kd1'), 5));
      await s.call('admit-k1', 'admitDirect', scope('k1', 'ku1', 'kd2'));
      const revert = await s.call('revert-k1:prepare', 'prepareRevert', { directory, sessionID: 'k1', messageID: 'ku1' });
      await s.attempt('admit-k1-reverting', 'admitDirect', scope('k1', 'ku1', 'kd2'));
      await s.attempt('finish-k1-reverting', 'finishDirect', finishOf(scope('k1', 'ku1', 'kd2'), 6));
      await s.call('revert-k1:settle', 'settleRevert', { directory, transactionID: revert.id, commit: true });
      await s.attempt('admit-k1-reverted', 'admitDirect', scope('k1', 'ku1', 'kd3'));
      await s.attempt('finish-k1-reverted', 'finishDirect', finishOf(scope('k1', 'ku1', 'kd3'), 7));
      await s.call('outcomes', 'executionOutcomes', { directory, sessionID: 's1', calls: [{ messageID: 'u1-assistant', callID: 'd1' }] });
    },
  },
  {
    name: 'segment-direct-batch',
    description: 'Direct finishes issued together (plan package L3h, second part): one batch per signal, committed once, each member staged in its own call\'s context, a refused member leaving the others committed (its staged rows and sequence rolled back), and a batch behind a locked call.',
    concurrent: true,
    fixture: async (stage) => { await writeProject(path.join(stage, 'project'), { size: 'tiny' }); },
    async script(s) {
      const directory = s.project;
      const scope = (call) => ({ directory, sessionID: 's1', userMessageID: 'u1', messageID: 'u1-assistant', callID: call });
      const token = (n) => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
      const finishOf = (call, n, extra = {}) => ({ ...scope(call), token: token(n), generation: 0, executionFingerprint: 'd'.repeat(64), ...extra });
      await s.call('prompt', 'registerPrompt', { directory, sessionID: 's1', userMessageID: 'u1' });
      const grep = { kind: 'native', id: 'opencode.tool.grep', manifestDigest: 'c'.repeat(64), capabilities: ['read'] };
      await s.parallel([['finish-a', 'finishDirect', finishOf('a', 1)], ['finish-b', 'finishDirect', finishOf('b', 2)], ['finish-c', 'finishDirect', finishOf('c', 3, { effect: { tool: 'grep', origin: grep, reviewedOrigin: grep } })]]);
      await s.parallel([['finish-d', 'finishDirect', finishOf('d', 4)], ['finish-bad', 'finishDirect', finishOf('e', 5, { effect: { tool: 'bash', origin: 'native' } })], ['finish-f', 'finishDirect', finishOf('f', 6)]]);
      await s.parallel([['finish-a-again', 'finishDirect', finishOf('a', 1)], ['finish-b-other', 'finishDirect', finishOf('b', 9)]]);
      await s.call('outcomes', 'executionOutcomes', { directory, sessionID: 's1', calls: ['a', 'b', 'c', 'd', 'e', 'f'].map((call) => ({ messageID: 'u1-assistant', callID: call })) });
      await s.call('leases', 'activeLeases', { directory });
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
 *
 * `concurrent` (a recording whose calls are issued together): a whole-tree
 * listing (`ls-tree -r -l -z <tree>`, no pathspec) of a tree the same run
 * already listed is not counted; every other command, and each tree's first
 * listing, still is. The store keeps a process-wide cache of the last two
 * whole listings (`session-changes-store.js` `indexed`, `store.rs`
 * `LISTINGS`); whether a tree's second read finds it there depends on
 * which listings of the calls in flight came in between, an I/O completion
 * order both implementations leave free (D30). JavaScript against itself
 * after the cut, no native process involved: 13 against 12 and 12 against
 * 13 at cut 1, 10 against 9 at cut 8, in 3 of 12 replays, every extra
 * listing a tree that run had listed before (L3h report, part 2, section 0).
 */
export function gitCommands(census, { concurrent = false } = {}) {
  const counts = new Map(), listed = new Set();
  for (const args of census) {
    if (args.includes('cat-file')) continue;
    if (concurrent && wholeListing(args)) {
      if (listed.has(args.at(-1))) continue;
      listed.add(args.at(-1));
    }
    const key = args.filter((word) => !word.startsWith('/') && !/^[0-9a-f]{40}([0-9a-f]{24})?$/.test(word)).map((word) => word.replace(/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/g, '<id>')).join(' ');
    counts.set(key, (counts.get(key) ?? 0) + 1);
  }
  return Object.fromEntries([...counts].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)));
}

/** Whether `args` is a whole-tree listing: `ls-tree -r -l -z <tree>` with no pathspec (the store's `indexed` and `records`). */
export function wholeListing(args) {
  const at = args.indexOf('ls-tree');
  return at >= 0 && args.length === at + 5 && args[at + 1] === '-r' && args[at + 2] === '-l' && args[at + 3] === '-z' && /^[0-9a-f]{40}([0-9a-f]{24})?$/.test(args[at + 4]);
}

/** The mutation ledger's intended differences against the previous release, one judge for the process's run. */
export const ledgerRules = createRuleJudge(LEDGER_RULES, { log: (line) => console.log(line) });

/** The state ref's history of a run, as the commits it made (for concurrent scenarios). */
const signatureOf = (log, stage, storage, dir) => commitSignature({ moves: refMoves(readGitLog(log), path.join(stage, storage)), storageDir: path.join(dir, storage), runGit });

/**
 * One cut of one recording: the reference (the product's worker on both
 * sides of the cut) and the implementation after the cut, each on its own
 * fresh twin of the fixture, compared. Returns a row: `passed` only when
 * nothing differs and every call after the cut was judged; `inconclusive`
 * when a call was not judged or a concurrent prefix never committed in the
 * same order in both runs (its differences still listed); `failed`
 * otherwise. `before`: an implementation that writes the candidate's prefix
 * instead of the product, so `implementation` reads what `before` wrote (the
 * way back to an older version, plan package M1-U).
 *
 * Against the previous release (`LEDGER_REFERENCE_SELECT=release`) a row that
 * differs is judged again by the order rule (release-rules.mjs), the side the
 * native ledger stands on replayed by the code-unit release: `intended`, with
 * its `rules`, when nothing differs then. A scenario of `SAME_PLACE_CASES` is
 * judged again so against either reference, by the same-place rule.
 */
export async function segmentReplay({ workspace, recording, fixture, cut, implementation, before = null, label, concurrent = false, attempts = concurrent ? SERIAL_ATTEMPTS : 1 }) {
  const plan = segmentPlan(recording, cut);
  const storage = path.relative(recording.stage, decodeValue(recording.options).directory);
  const audit = path.join(workspace.dir, 'audit');
  await fs.mkdir(audit, { recursive: true });
  const derived = { ...recording, steps: plan.steps };
  const run = async (name, after, { draws, prefix = { kind: 'worker' }, prefixLib = referenceLib() } = {}) => {
    const log = path.join(audit, `${label}-${name}.git`), census = path.join(audit, `${label}-${name}.census`), idCensus = path.join(audit, `${label}-${name}.ids`);
    for (const file of [log, census, `${census}.after`, idCensus]) await fs.rm(file, { force: true });
    const stage = await freshStage(workspace);
    await fixture.place(stage);
    const replayed = await replayRecording({ stage, recording: derived, libDir: prefixLib, implementation: prefix, shim: { bin: workspace.bin, log, census },
      ...(draws ? { env: { LEDGER_DUAL_RUN_ID_CENSUS: idCensus } } : {}),
      segment: { from: plan.from, workerData: plan.workerData, implementation: after.endpoint, libDir: after.libDir ?? referenceLib() } });
    const dir = await parkStage(workspace, `${label}-${name}`);
    // Only the generations from the cut on: before it both runs are the product's worker (see gitCommands).
    return { run: replayed, dir, log, census: readGitCensus(`${census}.after`), draws: draws ? seededDraws(idCensus, plan.from) : null };
  };
  let reference, candidate, orderMatched = true, attempt = 0;
  for (;;) {
    attempt += 1;
    reference = await run('reference', { endpoint: { kind: 'worker' } }, { draws: implementation.identifiers === 'random' });
    candidate = await run(`${before ? 'back-' : ''}${implementation.name.replace(/[^a-z0-9.-]+/gi, '_')}`, implementation, before ? { prefix: before.endpoint } : {});
    if (!concurrent) break;
    const a = await signatureOf(reference.log, recording.stage, storage, reference.dir);
    const b = await signatureOf(candidate.log, recording.stage, storage, candidate.dir);
    orderMatched = a.join('\n') === b.join('\n');
    if (orderMatched || attempt >= attempts) break;
  }
  const refused = refusedCalls(candidate.run, plan.after);
  // A refused call is not judged: its result, effects and journal are left out.
  const compareWith = async (reference, candidate) => {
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
    const commandsA = gitCommands(reference.census, { concurrent }), commandsB = gitCommands(candidate.census, { concurrent });
    for (const key of new Set([...Object.keys(commandsA), ...Object.keys(commandsB)])) {
      if ((commandsA[key] ?? 0) !== (commandsB[key] ?? 0)) differences.push({ category: 'git', where: `git ${key}`, detail: `${commandsA[key] ?? 0} in the reference run, ${commandsB[key] ?? 0} in run B` });
    }
    if (JSON.stringify(candidate.run.crashed) !== JSON.stringify(reference.run.crashed)) differences.push({ category: 'protocol', where: `run ${implementation.name}`, detail: `ended early: ${JSON.stringify(candidate.run.crashed)} (reference: ${JSON.stringify(reference.run.crashed)})` });
    return { differences, notes: compared.notes, reproduced };
  };
  const { differences: first, notes, reproduced } = await compareWith(reference, candidate);
  const changed = new Map();
  const compare = async ({ ordered = false, named = false, plant }) => {
    if (!ordered && !named && !plant) return first;
    const undo = plant?.({ run: candidate.run, after: plan.after, dir: candidate.dir });
    try { return (await compareWith(ordered || named ? await changedReference({ ordered, named }) : reference, candidate)).differences; } finally { undo?.(); }
  };
  /** The reference with only what a rule names changed, on the side the native ledger stands on. */
  const changedReference = async ({ ordered, named }) => {
    const key = `${ordered ? 'ordered' : ''}${named ? 'named' : ''}`;
    if (!changed.has(key)) {
      let lib = ordered ? codeUnitRelease(workspace, referenceLib()) : referenceLib();
      if (named) lib = namedConflictReference(workspace, lib, SAME_PLACE_CASES[recording.scenario]);
      changed.set(key, await run(`${before ? 'back-' : ''}${key}`, { endpoint: { kind: 'worker' }, ...(before ? {} : { libDir: lib }) }, before ? { prefixLib: lib } : {}));
    }
    return changed.get(key);
  };
  compare.referencesDiffer = async (which) => (await compareWith(reference, await changedReference(which))).differences.length > 0;
  const { rules, differences } = await ledgerRules.judge({ name: label, scenario: recording.scenario, concurrent }, compare);
  // A refused call leaves out what the reference did (its result, its effects on disk): the row is not judged
  // as a whole, its differences still listed, and it never passes.
  // A candidate that draws its identifiers at random (the product build) cannot match the reference where the calls after
  // the cut draw identifiers that reach disk (the reference's own draw census says so): the row is not judged, never
  // failed and never passed, its differences still listed.
  const unseeded = implementation.identifiers === 'random' && reference.draws > 0;
  const notJudgedReason = unseeded ? UNSEEDED_DRAWS : null;
  const outcome = !orderMatched || refused.length || unseeded ? 'inconclusive' : differences.length ? 'failed' : rules.length ? 'intended' : 'passed';
  // Each judged call's answer in the implementation's run (`null` for a failure), for checks of its own.
  const results = Object.fromEntries(plan.after.map((name) => {
    const call = candidate.run.calls[name];
    const message = call && candidate.run.generations[call.generation] ? resultMessage(candidate.run.generations[call.generation].entries, call.seamID) : null;
    return [name, message && !message.failed ? decodeValue(message.value ?? null) : null];
  }));
  return { outcome, notJudgedReason, seededDraws: reference.draws, rules, differences, results, notes, reproduced, census: { reference: reference.census, candidate: candidate.census }, cut, compared: plan.after.length - refused.length, notJudged: refused, skipped: plan.skipped.length, attempts: attempt,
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
      log(`[segment] ${row.notJudgedReason ? 'NOT JUDGED' : { passed: 'ok  ', intended: 'INTENDED', failed: 'FAIL', inconclusive: 'INCONCLUSIVE' }[row.outcome]}${row.notJudgedReason ? ` (${row.notJudgedReason}: ${row.seededDraws} seeded draws after the cut)` : ''} ${name} / ${implementation.name}: ${row.compared} calls compared after the cut, ${row.notJudged.length} not judged${row.notJudged.length ? ` (${row.notJudged.join(', ')})` : ''}, ${row.skipped} unported calls left out, ${row.differences.length} differences${row.rules?.length ? ` beyond ${row.rules.join(', ')}` : ''}${row.reproduced?.length ? `; JavaScript oracle findings reproduced by both runs: ${row.reproduced.join('; ')}` : ''}`);
      for (const difference of row.differences.slice(0, 8)) log(`    ${difference.category} | ${difference.where} | ${JSON.stringify(difference.detail).slice(0, 600)}`);
    }
  }
  const totals = { cuts: rows.length, passed: rows.filter((row) => row.outcome === 'passed').length, failed: rows.filter((row) => row.outcome === 'failed').length,
    intended: rows.filter((row) => row.outcome === 'intended').length, inconclusive: rows.filter((row) => row.outcome === 'inconclusive').length, compared: rows.reduce((sum, row) => sum + row.compared, 0),
    notJudged: rows.reduce((sum, row) => sum + row.notJudged.length, 0), scenarios: scenarios.length };
  return { rows, totals };
}

/**
 * A crashed ledger (`spec`: a crash point of dual-run-suites.mjs
 * `CRASH_POINTS`), made by the product (the worker for the git shim's
 * points, the stdio process for the preload's) replaying `base`, then the
 * probe recording that reads it back (recorded through the product host,
 * whose first locked call recovers it). Resolves `{ reached, probe,
 * recorded }`; a point not reached is `{ reached: false }`. `by`: the
 * endpoint crashed instead of the product's; `probeOf` the scenario that reads
 * the crashed ledger.
 */
export async function crashedLedger({ workspace, base, spec, index, by = null, probeOf = ({ name, fixture }) => probeScenario({ name, fixture, sessions: ['s1'] }) }) {
  const marker = path.join(workspace.dir, `segment-crash-${index}.marker`), armFile = path.join(workspace.dir, `segment-crash-${index}.armed`);
  for (const file of [marker, `${marker}.count`, armFile]) await fs.rm(file, { force: true });
  const stage = await freshStage(workspace);
  await base.fixture.place(stage);
  const crash = spec.via === 'preload' ? { point: spec.point, nth: spec.nth, action: 'kill', marker, armFile, label: spec.label } : undefined;
  const shimCrash = spec.via === 'shim' ? { phase: spec.phase, nth: spec.nth, action: 'kill', marker, armFile, label: spec.label } : undefined;
  await fs.mkdir(path.join(workspace.dir, 'audit'), { recursive: true });
  await replayRecording({ stage, recording: base.recording, implementation: by ?? (spec.via === 'preload' ? { kind: 'process' } : { kind: 'worker' }), crash,
    shim: { bin: workspace.bin, log: path.join(workspace.dir, 'audit', `segment-crash-${index}.git`), crash: shimCrash } });
  const dir = await parkStage(workspace, `segment-crash-${index}`);
  const reached = await fs.access(marker).then(() => true, () => false);
  if (!reached) return { reached: false };
  const probe = probeOf({ name: `crash-${index}-${(spec.point ?? `update-ref-${spec.phase}`).replace(/[^a-z0-9-]+/gi, '-')}-${spec.nth}`, fixture: copyOf(dir) });
  const recorded = await dualRun({ workspace, scenario: probe, implementations: [] });
  return { reached: true, probe, recorded };
}
