// Test-only reader of a mutation ledger's store, by Git plumbing alone. The
// ledger runs in `devryan-ledger`; tests that check what it left on disk read
// its state ref (`refs/devryan/state`, or a lease's snapshot ref) the way any
// Git client can, never through the JavaScript ledger or its store module.
//
// The store is a Git tree of JSON blobs, one per key
// (`<prefix>/<name>.json`); a list is a run of page blobs under its prefix,
// each a JSON array, in key order. Reading needs `ls-tree` and `cat-file`.
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import path from 'node:path';

/** The key a ledger stores a value under (the store's `changeKey`): SHA-256 hex. */
export const changeKey = (value) => createHash('sha256').update(value).digest('hex');

const STATE_REF = 'refs/devryan/state';

/**
 * Git's stdout as a Buffer; rejects with stderr on a non-zero exit. A command
 * without `input` gets no stdin pipe at all, so nothing is written to a Git that
 * may already have exited; with `input`, a broken pipe (Git exited before
 * reading it all) is left to the exit code, which `close` reports.
 */
function gitBytes(cwd, args, input) {
  return new Promise((resolve, reject) => {
    const child = spawn('git', args, { cwd, stdio: [input === undefined ? 'ignore' : 'pipe', 'pipe', 'pipe'] });
    const out = [], err = [];
    child.stdout.on('data', (chunk) => out.push(chunk));
    child.stderr.on('data', (chunk) => err.push(chunk));
    child.on('error', reject);
    child.on('close', (code) => {
      if (code === 0) resolve(Buffer.concat(out));
      else reject(new Error(`git ${args.join(' ')} exited ${code}: ${Buffer.concat(err).toString().trim()}`));
    });
    if (input === undefined) return;
    child.stdin.on('error', (error) => { if (error.code !== 'EPIPE') reject(error); });
    child.stdin.end(input);
  });
}

/** `git cat-file --batch` over `names`: each name's blob text, or null where Git says it is missing. */
async function readBlobs(cwd, gitDir, names) {
  if (!names.length) return [];
  const data = await gitBytes(cwd, ['--git-dir', gitDir, 'cat-file', '--batch'], `${names.join('\n')}\n`);
  const values = [];
  let at = 0;
  for (const name of names) {
    const end = data.indexOf(10, at);
    const header = data.subarray(at, end).toString().split(' ');
    if (header.at(-1) === 'missing') { values.push(null); at = end + 1; continue; }
    const [, type, size] = header;
    if (type !== 'blob') throw new Error(`${name} is a ${type}, not a stored value`);
    values.push(data.subarray(end + 1, end + 1 + Number(size)).toString());
    at = end + 1 + Number(size) + 1;
  }
  return values;
}

/**
 * A read-only view of the ledger store rooted at `root` (its Git directory
 * `gitDir`, `<root>/git` by default), at `ref` (the state ref by default, or
 * a lease's snapshot ref) as it is when opened. `tree` is the commit the ref
 * names, or null for a ledger that has none yet.
 *
 * - `get(key)`: the parsed value, or null.
 * - `entries(prefix)`: `{ key, value }` under `prefix/`, in key order.
 * - `list(prefix)`: the values of the list pages under `prefix/`, in order.
 * - `keys(prefix)`: the keys under `prefix/` (every key when omitted).
 */
export async function readLedgerStore(root, gitDir = path.join(root, 'git'), { ref = STATE_REF } = {}) {
  const run = (args, input) => gitBytes(root, ['--git-dir', gitDir, ...args], input);
  const named = (await run(['for-each-ref', '--format=%(objectname)', ref])).toString().trim();
  const tree = named || null;
  // The commit is fixed once opened, so its whole listing is read once and filtered per prefix (Git's tree order kept).
  let listing = null;
  const rows = async (prefix) => {
    if (!tree) return [];
    listing ??= run(['ls-tree', '-r', '-z', tree]).then((bytes) => bytes.toString().split('\0').filter(Boolean).map((row) => {
      const tab = row.indexOf('\t');
      return { key: row.slice(tab + 1), oid: row.slice(0, tab).split(' ')[2] };
    }));
    const all = await listing;
    return prefix ? all.filter((row) => row.key.startsWith(`${prefix}/`)) : all;
  };
  const keys = async (prefix) => (await rows(prefix)).map((row) => row.key);
  const get = async (key) => {
    if (!tree) return null;
    const [value] = await readBlobs(root, gitDir, [`${tree}:${key}`]);
    return value === null ? null : JSON.parse(value);
  };
  // Every value of the commit, read in one `cat-file --batch` the first time any is listed.
  let blobs = null;
  const entries = async function* (prefix) {
    const listed = await rows(prefix);
    blobs ??= rows('').then(async (all) => {
      const texts = await readBlobs(root, gitDir, all.map((row) => row.oid));
      return new Map(all.map((row, index) => [row.oid, texts[index]]));
    });
    const values = await blobs;
    for (const row of listed) yield { key: row.key, value: JSON.parse(values.get(row.oid)) };
  };
  const list = async function* (prefix) {
    for await (const { key, value } of entries(prefix)) {
      if (!Array.isArray(value)) throw new Error(`${key} is not a list page`);
      yield* value;
    }
  };
  return { tree, get, entries, list, keys };
}

/** The ledger root of `directory` (a real path) under a ledger's storage folder. */
export const ledgerRootOf = (storage, directory) => path.join(storage, changeKey(directory));
