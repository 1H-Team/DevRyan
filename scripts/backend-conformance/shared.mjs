// A folder a scenario shares between its arms (BH17). Every arm of a scenario has its own data root and HOME, so a
// path under either differs by arm, and so does anything a group derives from such a path that rule S cannot write
// back: the project icons group's deterministic project id is the base64url of the project's path and its icon file
// is named by that id's SHA-1. A scenario that needs one path on every arm declares `shared(dir)`, which builds a
// tree in a folder of the run, once per run and scenario (`shared/<scenario id>`), before any arm starts; every arm's
// fixture and steps are given the same path (`{ shared }`), so a group reads the same tree by the same path on R,
// R', J and a candidate. The arms may only read it: its digest (names, types, modes, sizes, bytes and link targets)
// is taken when it is built and again at the end of each arm's recording (`recording.shared`), and the comparer
// (rule shared, compare.mjs) holds both sides to the same path and to no change. Node built-ins only (scripted.test.mjs runs a
// copy of it alone).
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';

/** A file's bytes as a hash; a file the harness cannot read (a mode the scenario gave it) as the error's code. */
function fileHash(file) {
  try { return crypto.createHash('sha256').update(fs.readFileSync(file)).digest('hex'); } catch (error) { return `unreadable: ${error.code ?? error.message}`; }
}

/** The digest of the tree at `dir`: every entry below it, by name in byte order, with its type, mode, size, bytes and link target. */
export function sharedDigest(dir) {
  const hash = crypto.createHash('sha256');
  const walk = (absolute, relative) => {
    const names = fs.readdirSync(absolute).sort((a, b) => Buffer.compare(Buffer.from(a), Buffer.from(b)));
    for (const name of names) {
      const full = path.join(absolute, name);
      const rel = relative ? `${relative}/${name}` : name;
      const stat = fs.lstatSync(full);
      const type = stat.isSymbolicLink() ? 'link' : stat.isDirectory() ? 'dir' : stat.isFile() ? 'file' : 'other';
      const content = type === 'file' ? fileHash(full) : type === 'link' ? fs.readlinkSync(full) : '';
      hash.update(`${JSON.stringify([rel, type, stat.mode & 0o7777, type === 'file' ? stat.size : 0, content])}\n`);
      if (type === 'dir') walk(full, rel);
    }
  };
  walk(dir, '');
  return hash.digest('hex');
}

/**
 * The shared folder of `scenario` in `run` (run-scratch.mjs): built by `scenario.shared(dir)` the first time it is
 * asked for in the run, the same path every later time. Returns `{ path, digest }`, or null when the scenario shares
 * nothing.
 */
export function sharedFolder({ run, scenario }) {
  if (typeof scenario.shared !== 'function') return null;
  const relative = `shared/${scenario.id}`;
  const existing = run.pathOf(relative);
  if (fs.existsSync(existing)) return { path: existing, digest: sharedDigest(existing) };
  const dir = run.makeDirectory(relative);
  scenario.shared(dir);
  return { path: dir, digest: sharedDigest(dir) };
}

/** What a recording keeps of the shared folder at the arm's end: its path, the digest it was built with, and its digest now. */
export function sharedRecord(shared) {
  if (!shared) return null;
  let after;
  try { after = sharedDigest(shared.path); } catch (error) { after = `unreadable: ${error.code ?? error.message}`; }
  return { path: shared.path, before: shared.digest, after };
}
