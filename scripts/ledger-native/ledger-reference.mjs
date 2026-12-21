// The frozen JavaScript reference of the mutation ledger (plan package X2c).
// The product runs the ledger in `devryan-ledger` only; the JavaScript
// mutation runtime (`session-mutations.js` and its private modules) is kept
// as a reference the native ledger is still judged against: the dual-run
// harness's reference arm, the segment replay's JavaScript prefix writer, the
// mutants (which patch its source), the crash-point and contention suites,
// the JavaScript arms of the native differentials and the perf scripts all
// take it from LEDGER_REFERENCE_COMMIT, never from the working tree.
//
// The reference is a detached `git worktree` of that commit under the OS
// temp dir, holding only `packages/harness-runtime/lib` (the ledger's whole
// import closure lives there; the checkout takes about 0.2 s). One per run:
// the first process that asks creates it and names it in
// LEDGER_REFERENCE_VARIABLE, so the processes it starts reuse it; it is
// removed when that process exits, fails or is interrupted.
// Bun's test runner runs no exit hooks: a `bun test` file opens its own
// checkout (openLedgerReference) and closes it in `afterAll`.
//
// The commit must be in the local history. CI's checkout is shallow, so on
// CI it is fetched on first use; elsewhere a missing commit fails loudly
// (`git fetch --no-tags --depth=1 origin "$(node
// scripts/ledger-native/ledger-reference.mjs)"` fetches it).
import { execFileSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createRunRoot, scratchParent } from '../qa/run-root.mjs';

/** The last program commit whose JavaScript mutation runtime the native ledger is judged against (refactor/2026-11 before X2c). */
export const LEDGER_REFERENCE_COMMIT = '396bc2610f99d4b5df01eb9e8c9889276a976210';
/** An existing checkout of the reference a parent run made; its children reuse it. */
export const LEDGER_REFERENCE_VARIABLE = 'LEDGER_REFERENCE_ROOT';
/**
 * The last program commit whose JavaScript session change runtime
 * (`session-changes.js` and its private modules) the native change service is
 * judged against (refactor/2026-11 after plan package X2d-0). The change-runtime
 * mode of the dual run (`--service=changes`) takes it from here, never from the
 * working tree; `changesReference()` checks it out like the ledger's.
 */
export const CHANGES_REFERENCE_COMMIT = '0da49dfd01ba0e3a16d4fdb1885c4c445fc9582f';
/** An existing checkout of the change reference a parent run made; its children reuse it. */
export const CHANGES_REFERENCE_VARIABLE = 'CHANGES_REFERENCE_ROOT';
/**
 * v2.0.14, the last release whose ledger and change store were JavaScript:
 * what installed copies wrote before the native ledger opened the same
 * folders. `LEDGER_REFERENCE_SELECT=release` makes it both references of a
 * run (plan package M1-U), so every harness that writes with one side and
 * reads with the other runs previous release against this build.
 */
export const RELEASE_REFERENCE_COMMIT = '8236902dc9b509a97d938b587fdda0aec894ffa0';
export const REFERENCE_SELECT_VARIABLE = 'LEDGER_REFERENCE_SELECT';
/** Whether this run's reference is the previous release. */
export function releaseSelected(env = process.env) {
  const selected = env[REFERENCE_SELECT_VARIABLE];
  if (selected === undefined || selected === '') return false;
  if (selected !== 'release') throw new TypeError(`${REFERENCE_SELECT_VARIABLE}=${selected}: the only selection is release`);
  return true;
}
/** The part of the tree a reference checkout holds. */
export const LEDGER_REFERENCE_PATHS = Object.freeze(['packages/harness-runtime/package.json', 'packages/harness-runtime/lib']);
const LIB = 'packages/harness-runtime/lib';
export const repositoryRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');

const git = (args, options = {}) => execFileSync('git', args, { stdio: ['ignore', 'pipe', 'pipe'], ...options }).toString().trim();

const present = (repo, commit) => {
  try { execFileSync('git', ['-C', repo, 'cat-file', '-e', `${commit}^{commit}`], { stdio: 'ignore' }); return true; } catch { return false; }
};

/**
 * Throws unless `commit` is a commit object in `repo`'s local history. On CI
 * (CI=true), whose checkout is shallow, the commit is fetched first, with a
 * retry for test processes fetching at the same time.
 */
export function assertLedgerReference({ commit = LEDGER_REFERENCE_COMMIT, repo = repositoryRoot, env = process.env } = {}) {
  for (let attempt = 0; !present(repo, commit) && env.CI === 'true' && attempt < 3; attempt += 1) {
    try { execFileSync('git', ['-C', repo, 'fetch', '--no-tags', '--depth=1', 'origin', commit], { stdio: 'ignore' }); } catch { /* another process holds the shallow lock: retry */ }
  }
  if (!present(repo, commit)) {
    throw new Error(`The ledger reference ${commit} is not in the local history of ${repo}. Fetch it (git fetch --no-tags --depth=1 origin ${commit}) `
      + 'or the branch that holds it (refactor/2026-11, or main once merged); nothing else can judge the native ledger.');
  }
  return commit;
}

/** `{ commit, root, lib }` of an existing checkout at `root`, after checking it is the reference. */
function adopt(root, commit, { variable = LEDGER_REFERENCE_VARIABLE, entry = 'session-mutations.js' } = {}) {
  let head = null;
  try { head = git(['-C', root, 'rev-parse', 'HEAD']); } catch { /* not a Git checkout */ }
  if (head !== commit) throw new Error(`${variable}=${root} is at ${head ?? 'no commit'}, not the reference ${commit}`);
  const lib = path.join(root, LIB);
  if (!existsSync(path.join(lib, entry))) throw new Error(`${root} holds no ${LIB}/${entry}: not a reference checkout`);
  return { commit, root, lib, owned: false, close: () => {} };
}

/**
 * Creates a reference checkout: `{ commit, root, lib, owned: true, close }`.
 * `close(status)` removes the worktree and its directory; an exit or an
 * interruption of this process removes them too.
 */
export function openLedgerReference({ commit = LEDGER_REFERENCE_COMMIT, repo = repositoryRoot, owner = 'scripts/ledger-native/ledger-reference.mjs' } = {}) {
  assertLedgerReference({ commit, repo });
  let worktree = null;
  const remove = () => {
    if (!worktree) return;
    const target = worktree;
    worktree = null;
    try { execFileSync('git', ['-C', repo, 'worktree', 'remove', '--force', target], { stdio: 'ignore' }); } catch { /* the run root removes the directory */ }
    try { execFileSync('git', ['-C', repo, 'worktree', 'prune'], { stdio: 'ignore' }); } catch { /* a later prune does it */ }
  };
  // Registered before the run root's own exit hook, so the worktree is
  // unregistered before its directory goes. The checkout is no artifact of
  // the run that used it: it goes whatever that run's outcome.
  let closed = false;
  const close = (status = 'passed') => {
    if (closed) return;
    closed = true;
    remove();
    process.removeListener('exit', onExit);
    run.finish(status);
  };
  const onExit = () => close('passed');
  process.on('exit', onExit);
  const run = createRunRoot({ parent: scratchParent('ledger-reference'), prefix: 'reference-', owner, onInterrupt: remove });
  // A name of its own under .git/worktrees for every checkout, so concurrent runs never collide.
  const root = path.join(run.dir, path.basename(run.dir));
  try {
    git(['-C', repo, 'worktree', 'add', '--detach', '--no-checkout', '--quiet', root, commit]);
    worktree = root;
    git(['-C', root, 'checkout', commit, '--', ...LEDGER_REFERENCE_PATHS]);
  } catch (error) {
    close('failed');
    throw error;
  }
  return { commit, root, lib: path.join(root, LIB), owned: true, close };
}

let current = null;

/**
 * The reference of this run, opened once per process: the checkout named in
 * LEDGER_REFERENCE_VARIABLE when a parent made one, else a new one, which
 * this process then names in its own environment so the processes it starts
 * reuse it. Removed when this process exits.
 */
export function ledgerReference({ env = process.env } = {}) {
  if (current) return current;
  const named = env[LEDGER_REFERENCE_VARIABLE], commit = releaseSelected(env) ? RELEASE_REFERENCE_COMMIT : LEDGER_REFERENCE_COMMIT;
  if (typeof named === 'string' && named !== '') current = adopt(path.resolve(named), commit);
  else {
    current = openLedgerReference({ commit });
    env[LEDGER_REFERENCE_VARIABLE] = current.root;
  }
  return current;
}

let currentChanges = null;

/**
 * The change runtime's reference of this run (CHANGES_REFERENCE_COMMIT),
 * opened once per process as `ledgerReference()` is: the checkout named in
 * CHANGES_REFERENCE_VARIABLE when a parent made one, else a new one, which
 * this process names in its own environment for the processes it starts.
 */
export function changesReference({ env = process.env } = {}) {
  if (currentChanges) return currentChanges;
  const named = env[CHANGES_REFERENCE_VARIABLE], commit = releaseSelected(env) ? RELEASE_REFERENCE_COMMIT : CHANGES_REFERENCE_COMMIT;
  if (typeof named === 'string' && named !== '') {
    currentChanges = adopt(path.resolve(named), commit, { variable: CHANGES_REFERENCE_VARIABLE, entry: 'session-changes.js' });
  } else {
    currentChanges = openLedgerReference({ commit, owner: 'scripts/ledger-native/ledger-reference.mjs (changes)' });
    env[CHANGES_REFERENCE_VARIABLE] = currentChanges.root;
  }
  return currentChanges;
}
/** `packages/harness-runtime/lib` of the run's change reference checkout. */
export const changesReferenceLib = () => changesReference().lib;

/** `packages/harness-runtime/lib` of the run's reference checkout. */
export const referenceLib = () => ledgerReference().lib;
/** A module of the reference's `packages/harness-runtime/lib`, imported. */
export const referenceModule = (name) => import(pathToFileURL(path.join(referenceLib(), name)).href);

// `node scripts/ledger-native/ledger-reference.mjs` prints the commit (CI fetches it into its shallow clone);
// `--changes` prints the change runtime's.
if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  console.log(process.argv.includes('--changes') ? CHANGES_REFERENCE_COMMIT : LEDGER_REFERENCE_COMMIT);
}
