// The frozen reference for the ledger's text diff. `mutationDiff`
// (packages/harness-runtime/lib/session-mutation-text.js) answers from the Rust
// core only; the JavaScript diff it replaced, `javascriptMutationDiff`, lives on
// at LEDGER_DIFF_REFERENCE_COMMIT, the last commit that had it. Tools that
// still judge the Rust against it (the vector generators, the random-pair
// differential, the history replay, the diff benchmark) take it from there: a
// detached `git worktree` of that commit under the OS temp dir, removed when
// the caller closes it, on failure and on interruption. No copy of the
// JavaScript diff is kept in the tree.
//
// The commit must be in the local history (it is on refactor/2026-11 and,
// once merged, on main); a shallow or foreign clone fails loudly.
import { execFileSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createRunRoot, scratchParent } from '../qa/run-root.mjs';

export const LEDGER_DIFF_REFERENCE_COMMIT = 'bfc6a6b11719a2b0c393b67c096998db359f84b2';
const repositoryRoot = fileURLToPath(new URL('../../', import.meta.url));
const TEXT_MODULE = 'packages/harness-runtime/lib/session-mutation-text.js';

/** Throws unless `commit` is a commit object in `repo`'s local history. */
export function assertReferenceCommit({ commit = LEDGER_DIFF_REFERENCE_COMMIT, repo = repositoryRoot } = {}) {
  try {
    execFileSync('git', ['-C', repo, 'cat-file', '-e', `${commit}^{commit}`], { stdio: 'ignore' });
  } catch {
    throw new Error(`The ledger diff reference ${commit} is not in the local history of ${repo}. `
      + 'Fetch the branch that holds it (refactor/2026-11, or main once merged) into a full clone; nothing else can judge the Rust diff.');
  }
  return commit;
}

/**
 * Checks out the reference commit and imports its text module. Returns
 * `{ commit, root, lib, text, javascriptMutationDiff, close }`; `close()`
 * removes the worktree and its directory. `reference` names an existing
 * checkout to use instead (nothing is created or removed then).
 */
export async function openLedgerDiffReference({ commit = LEDGER_DIFF_REFERENCE_COMMIT, repo = repositoryRoot, reference = null, owner = 'scripts/perf/ledger-diff-reference.mjs' } = {}) {
  if (reference) {
    const root = path.resolve(reference);
    let head = null;
    try { head = execFileSync('git', ['-C', root, 'rev-parse', 'HEAD'], { stdio: ['ignore', 'pipe', 'ignore'] }).toString().trim(); } catch { /* not a Git checkout */ }
    if (head !== commit) throw new Error(`${root} is at ${head ?? 'no commit'}, not the ledger diff reference ${commit}`);
    return importReference({ commit, root, close: () => {} });
  }
  assertReferenceCommit({ commit, repo });
  let worktree = null;
  const remove = () => {
    if (!worktree) return;
    const target = worktree;
    worktree = null;
    try { execFileSync('git', ['-C', repo, 'worktree', 'remove', '--force', target], { stdio: 'ignore' }); } catch { /* the run root removes the directory */ }
  };
  const run = createRunRoot({ parent: scratchParent('perf'), prefix: 'ledger-diff-reference-', owner, onInterrupt: remove });
  try {
    const root = path.join(run.dir, 'tree');
    execFileSync('git', ['-C', repo, 'worktree', 'add', '--detach', '--quiet', root, commit], { stdio: ['ignore', 'ignore', 'pipe'] });
    worktree = root;
    const close = () => { remove(); run.finish('passed'); };
    return await importReference({ commit, root, close });
  } catch (error) {
    remove();
    run.finish('failed');
    throw error;
  }
}

async function importReference({ commit, root, close }) {
  const file = path.join(root, TEXT_MODULE);
  if (!existsSync(file)) { close(); throw new Error(`${root} has no ${TEXT_MODULE}`); }
  const text = await import(pathToFileURL(file).href);
  if (typeof text.javascriptMutationDiff !== 'function') { close(); throw new Error(`${file} has no javascriptMutationDiff: not a ledger diff reference`); }
  return { commit, root, lib: path.dirname(file), text, javascriptMutationDiff: text.javascriptMutationDiff, close };
}
