import { spawn } from 'node:child_process';
import fs from 'node:fs/promises';
import { assertTestIsolation } from '../../../scripts/test-isolation-check.mjs';
import path from 'node:path';
import { git } from '../lib/session-changes-git.js';
import { changeKey, readLedgerStore } from './ledger-store-reader.js';
import { changedEntries } from '../lib/session-changes-snapshot.js';

// A `bun test` started inside a source subfolder reads no bunfig.toml, so the
// test isolation preload never ran there: this shared setup stops such a run
// with the same explanation (scripts/test-isolation-check.mjs).
assertTestIsolation({ selectors: false });

// Storage/restore stress tests execute every mutation themselves in disposable
// repositories. Their fixture executor can therefore attest those raw blobs,
// including binaries and modes, without copying giant contents into JS.
// Attribution tests do NOT use this helper: they independently supply actual
// per-call receipts and prove that ordinary snapshots cannot establish ownership.
// The operation is read by Git plumbing (ledger-store-reader.js); the change
// walk is session-changes-snapshot.js, which stays until X2d.
export async function finishFixtureMutation(runtime, input, storage) {
  await runtime.finish(input);
  const directory = await fs.realpath((await git(input.directory, ['rev-parse', '--show-toplevel'])).toString().trim());
  const gitDir = path.join(storage, changeKey(directory), 'git');
  const db = await readLedgerStore(storage, gitDir);
  const op = await db.get(`operations/${changeKey(`${input.sessionID}\0${input.callID}`)}.json`);
  if (!op || op.state !== 'complete' || !op.hasChanges || op.evidence === 'exact') return;
  if (op.overlap && !op.paths) throw new Error('Fixture executor cannot attest an overlapping whole-worktree observation');
  const repo = { storage, gitDir };
  const files = async function* () {
    for await (const change of changedEntries(repo, op.before, op.after)) yield { path: change.file, before: change.before, after: change.after };
  };
  await runtime.recordReceipt({ ...input, source: 'fixture-executor', files: files() });
}

// Undo and Redo of the change runtime go through its owner (`previewOwned`,
// `restoreOwned`), the mutation ledger in the product. This test owner stands
// in for it: its proof names the summary's revision and direction, and its
// restore writes the summary's recorded trees (read by Git plumbing) into the
// project, so a test still sees the bytes, modes and links the runtime kept.
// Blobs stream from Git to the file, never through a JavaScript buffer.
const treeEntries = async (storage, gitDir, tree) => {
  const rows = (await git(storage, ['--git-dir', gitDir, 'ls-tree', '-r', '-z', tree])).toString().split('\0').filter(Boolean);
  return new Map(rows.map((row) => { const tab = row.indexOf('\t'); const [mode, , oid] = row.slice(0, tab).split(' '); return [row.slice(tab + 1), { mode, oid }]; }));
};
const blobToFile = async (storage, gitDir, oid, file, mode) => {
  const handle = await fs.open(file, 'w', mode);
  try {
    await new Promise((resolve, reject) => {
      const child = spawn('git', ['--git-dir', gitDir, 'cat-file', 'blob', oid], { cwd: storage, stdio: ['ignore', handle.fd, 'ignore'] });
      child.on('error', reject);
      child.on('close', (code) => code === 0 ? resolve() : reject(new Error(`git cat-file blob ${oid} exited ${code}`)));
    });
  } finally { await handle.close(); }
  await fs.chmod(file, mode);
};
export function fixtureRestoreOwner(storage) {
  return {
    previewOwned: async ({ sessionID, revision, redo }) => ({ version: 1, digest: changeKey(`${sessionID}\0${revision}\0${redo}`) }),
    restoreOwned: async ({ directory: requested, sessionID, revision, redo }) => {
      const directory = await fs.realpath((await git(requested, ['rev-parse', '--show-toplevel'])).toString().trim());
      const gitDir = path.join(storage, changeKey(directory), 'git');
      const stored = await (await readLedgerStore(storage, gitDir)).get(`summaries/${changeKey(sessionID)}.json`);
      if (stored?.summary.revision !== revision) throw new Error('fixture owner: not the stored revision');
      const from = await treeEntries(storage, gitDir, redo ? stored.before : stored.after);
      const to = await treeEntries(storage, gitDir, redo ? stored.after : stored.before);
      for (const file of new Set([...from.keys(), ...to.keys()])) {
        const target = path.join(directory, file), entry = to.get(file);
        await fs.rm(target, { force: true });
        if (!entry) continue;
        await fs.mkdir(path.dirname(target), { recursive: true });
        if (entry.mode === '120000') await fs.symlink((await git(storage, ['--git-dir', gitDir, 'cat-file', 'blob', entry.oid])).toString(), target);
        else await blobToFile(storage, gitDir, entry.oid, target, entry.mode === '100755' ? 0o755 : 0o644);
      }
    },
  };
}

/** Undo (or Redo) `summary` the way the host does: preview for a proof, then restore with it. */
export async function restoreFixtureChanges(runtime, { directory, rootSessionID, summary, redo = false }) {
  const preview = await runtime.previewRestore({ directory, rootSessionID, summary });
  return runtime.restore({ directory, rootSessionID, revision: summary.revision, redo, restoreProof: preview.restoreProof });
}
