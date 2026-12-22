// The frozen reference of the client engine conformance harness (plan section
// 0c, bar point 4; design file 37 §4; package X6b-r). When a client-engine
// family's TypeScript is cut over to the Rust engine and deleted, the harness
// still records and replays that family's TypeScript arm: from the commit
// `client-reference.json` pins for it (the parent of its cutover commit), never
// from the working tree. Families with no pin stay on the working tree.
//
// A pinned commit is checked out as a detached `git worktree` under the OS temp
// dir (`<tmp>/devryan-client-reference/reference-*`), holding only the part of
// the tree the product's tests and the families reach (CLIENT_REFERENCE_PATHS:
// packages/ui, the two workspace packages it imports, the web code its tests
// import, the test isolation scripts its bunfig preloads), with:
// - `node_modules`: the working tree's, linked (the root one as a link; each
//   checked-out package's as a directory of the working tree's links, relative
//   links kept as they are, so a workspace package resolves to the pin's copy
//   and a third-party one to the working tree's install). The working tree's
//   install can drift from the pin's lockfile (design §4.4): the closure check
//   and the pass-set parity catch it, and DEVRYAN_CLIENT_REFERENCE_INSTALL=1
//   installs the pin's own lockfile offline instead (`bun install
//   --frozen-lockfile --offline`, from Bun's cache).
// - the working tree's product port map, copied to its own path in the
//   checkout (same bytes, same digest), so its module paths resolve into the
//   reference.
// One checkout per commit per process: the first process that asks creates it
// and names it in CLIENT_REFERENCE_VARIABLE (`{ commit: root }`, JSON), so the
// processes it starts reuse it; it is removed when that process exits, fails or
// is interrupted (an interrupt first stops the children the harness started,
// record.mjs createScratch). Bun's test runner runs no exit hooks: a `bun test`
// file closes its references itself (closeClientReferences), as a node:test
// file may.
//
// A pin's commit must be in the local history. CI's checkout is shallow, so on
// CI (CI=true) it is fetched on first use; elsewhere a missing commit fails
// loudly (`node scripts/client-conformance/client-reference.mjs` prints the
// pinned commits, one per line, for `git fetch --no-tags --depth=1 origin`).
//
//   client-reference.json: {"version":1,"pins":{"<family>":"<40-hex commit>"}}
//
// DEVRYAN_CLIENT_REFERENCE_FILE names another pin file of that form, read on
// top of the tracked one: it may add pins (a test pins a family at HEAD), never
// drop or move a tracked one.
import { execFileSync } from 'node:child_process';
import { copyFileSync, existsSync, lstatSync, mkdirSync, readdirSync, readFileSync, readlinkSync, symlinkSync } from 'node:fs';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';
import { scratchParent } from '../qa/run-root.mjs';
import { createScratch } from './record.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
export const REPOSITORY_ROOT = path.resolve(HERE, '../..');
/** The tracked pin file: `{ version: 1, pins: { family: commit } }`. */
export const CLIENT_REFERENCE_FILE = path.join(HERE, 'client-reference.json');
/** Another pin file read on top of the tracked one (it may only add pins). */
export const CLIENT_REFERENCE_FILE_VARIABLE = 'DEVRYAN_CLIENT_REFERENCE_FILE';
/** The checkouts a parent process made, `{ commit: root }` (JSON); its children reuse them. */
export const CLIENT_REFERENCE_VARIABLE = 'DEVRYAN_CLIENT_REFERENCES';
/** Set to 1: a new checkout installs the pin's own lockfile offline instead of linking the working tree's node_modules. */
export const CLIENT_REFERENCE_INSTALL_VARIABLE = 'DEVRYAN_CLIENT_REFERENCE_INSTALL';
/** The product port map, repository-relative: copied into each checkout at this path. */
export const PRODUCT_PORT_MAP_PATH = 'scripts/client-conformance/product/product-port-map.json';
/**
 * What a checkout holds: packages/ui whole (its tests and bunfig, whose preload
 * is `../../scripts/test-isolation-preload.mjs`), the workspace packages it
 * imports, the web and Electron code its tests and the browser graph's entries
 * reach, every package manifest and the lockfile (the browser graph reads the
 * manifests, an install all of them), and the isolation and QA scripts
 * the preload, the isolation canary and the mounted tests load.
 */
export const CLIENT_REFERENCE_PATHS = Object.freeze([
  'package.json', 'bun.lock', 'tsconfig.json', 'packages/*/package.json',
  'packages/ui', 'packages/shared-runtime', 'packages/orchestration-runtime',
  'packages/web/package.json', 'packages/web/src', 'packages/web/server/lib', 'packages/web/vite.config.ts',
  // A mounted test drives the UI with scripts/qa/ui-driver.mjs, which resolves Electron through its manifest; another
  // reads the Electron main process's source.
  'packages/electron',
  'scripts/test-isolation-preload.mjs', 'scripts/test-isolation-check.mjs', 'scripts/test-isolation-guard.mjs', 'scripts/qa',
]);
const COMMIT = /^[0-9a-f]{40}$/;

const git = (args, options = {}) => execFileSync('git', args, { stdio: ['ignore', 'pipe', 'pipe'], ...options }).toString().trim();
const present = (repo, commit) => {
  try { execFileSync('git', ['-C', repo, 'cat-file', '-e', `${commit}^{commit}`], { stdio: 'ignore' }); return true; } catch { return false; }
};

/** The pins of one pin file, checked: `{ family: commit }`. */
export function readPinFile(file) {
  let document;
  try { document = JSON.parse(readFileSync(file, 'utf8')); } catch (error) { throw new Error(`${file}: not a pin file (${error.message})`); }
  if (!document || typeof document !== 'object' || document.version !== 1 || !document.pins || typeof document.pins !== 'object' || Array.isArray(document.pins)) {
    throw new Error(`${file}: a pin file is {"version":1,"pins":{"<family>":"<commit>"}}`);
  }
  for (const [family, commit] of Object.entries(document.pins)) {
    if (typeof commit !== 'string' || !COMMIT.test(commit)) throw new Error(`${file}: the pin of ${family} must be a full 40-character commit, not ${JSON.stringify(commit)}`);
  }
  return { ...document.pins };
}

/**
 * The pins in force: the tracked file's, and those of the file
 * CLIENT_REFERENCE_FILE_VARIABLE names on top (it may add a pin; a tracked
 * family it names must keep its commit). Frozen `{ family: commit }`.
 */
export function clientPins({ env = process.env, file = CLIENT_REFERENCE_FILE } = {}) {
  const pins = readPinFile(file);
  const extra = env[CLIENT_REFERENCE_FILE_VARIABLE];
  if (typeof extra === 'string' && extra !== '') {
    for (const [family, commit] of Object.entries(readPinFile(path.resolve(extra)))) {
      if (Object.hasOwn(pins, family) && pins[family] !== commit) throw new Error(`${extra}: pins ${family} at ${commit}, which the tracked pin file pins at ${pins[family]}: a test pin may add a family, never move one`);
      pins[family] = commit;
    }
  }
  return Object.freeze(pins);
}

/**
 * Throws unless `commit` is a commit object in `repo`'s local history. On CI
 * (CI=true), whose checkout is shallow, it is fetched first, with a retry for
 * processes fetching at the same time.
 */
export function assertClientReference({ commit, repo = REPOSITORY_ROOT, env = process.env }) {
  for (let attempt = 0; !present(repo, commit) && env.CI === 'true' && attempt < 3; attempt += 1) {
    try { execFileSync('git', ['-C', repo, 'fetch', '--no-tags', '--depth=1', 'origin', commit], { stdio: 'ignore' }); } catch { /* another process holds the shallow lock: retry */ }
  }
  if (!present(repo, commit)) {
    throw new Error(`The client reference ${commit} is not in the local history of ${repo}. Fetch it (git fetch --no-tags --depth=1 origin ${commit}) `
      + 'or the branch that holds it; nothing else can judge the families pinned to it.');
  }
  return commit;
}

/**
 * Links the working tree's dependencies into a checkout: `node_modules` at the
 * root as one link, and for each package the checkout holds, its
 * `node_modules` as a directory of links, each the working tree's link text
 * (relative: a workspace package then resolves to the checkout's copy, a
 * third-party one through the root link to the working tree's store) or, for
 * an entry that is no link, a link to the working tree's entry. Entries whose
 * name starts with a dot (`.bin`, caches) are left out. A relative link whose
 * target the checkout does not hold is left out too, so an import of it fails
 * loudly instead of reaching the working tree.
 */
export function linkDependencies(root, { repo = REPOSITORY_ROOT } = {}) {
  symlinkSync(path.join(repo, 'node_modules'), path.join(root, 'node_modules'));
  const packagesDir = path.join(repo, 'packages');
  for (const name of readdirSync(packagesDir).sort()) {
    const from = path.join(packagesDir, name, 'node_modules');
    const into = path.join(root, 'packages', name);
    if (!existsSync(from) || !existsSync(into)) continue;
    const mirror = (source, target) => {
      mkdirSync(target, { recursive: true });
      for (const entry of readdirSync(source).sort()) {
        if (entry.startsWith('.')) continue;
        const item = path.join(source, entry);
        const link = path.join(target, entry);
        const stat = lstatSync(item);
        if (stat.isSymbolicLink()) {
          const text = readlinkSync(item);
          if (!path.isAbsolute(text) && !existsSync(path.resolve(target, text))) continue;
          symlinkSync(text, link);
        } else if (stat.isDirectory() && entry.startsWith('@')) mirror(item, link);
        else symlinkSync(item, link);
      }
    };
    mirror(from, path.join(into, 'node_modules'));
  }
}

/**
 * Installs the pin's own lockfile into a checkout, offline (design §4.4's
 * remedy when the working tree's install no longer runs the pin's code).
 */
export function installDependencies(root) {
  execFileSync(process.env.DEVRYAN_BUN ?? 'bun', ['install', '--frozen-lockfile', '--offline', '--ignore-scripts'], { cwd: root, stdio: ['ignore', 'pipe', 'pipe'], timeout: 600000 });
}

/** The places of a checkout at `root`. */
const placesOf = (root) => ({ root, uiDir: path.join(root, 'packages', 'ui'), portMapFile: path.join(root, PRODUCT_PORT_MAP_PATH) });

/**
 * Creates a reference checkout of `commit`: `{ commit, root, uiDir,
 * portMapFile, owned: true, close }`. `close(status)` removes the worktree and
 * its directory; an exit or an interruption of this process removes them too.
 */
export function openClientReference({ commit, repo = REPOSITORY_ROOT, install = process.env[CLIENT_REFERENCE_INSTALL_VARIABLE] === '1', owner = 'scripts/client-conformance/client-reference.mjs' }) {
  if (typeof commit !== 'string' || !COMMIT.test(commit)) throw new Error(`a client reference is a full 40-character commit, not ${JSON.stringify(commit)}`);
  assertClientReference({ commit, repo });
  let worktree = null;
  const remove = () => {
    if (!worktree) return;
    const target = worktree;
    worktree = null;
    try { execFileSync('git', ['-C', repo, 'worktree', 'remove', '--force', target], { stdio: 'ignore' }); } catch { /* the run root removes the directory */ }
    try { execFileSync('git', ['-C', repo, 'worktree', 'prune'], { stdio: 'ignore' }); } catch { /* a later prune does it */ }
  };
  // Registered before the run root's own exit hook, so the worktree is unregistered before its directory goes. The
  // checkout is no artifact of the run that used it: it goes whatever that run's outcome.
  let closed = false;
  let run = null;
  const close = (status = 'passed') => {
    if (closed) return;
    closed = true;
    remove();
    process.removeListener('exit', onExit);
    run?.finish(status);
  };
  const onExit = () => close('passed');
  process.on('exit', onExit);
  // A scratch root of the harness's own (record.mjs createScratch): an interrupt stops the `bun test` runs and
  // engines working in the checkout before this root's finish, which removes the worktree first, runs.
  // Never kept (`--keep-artifacts` and DEVRYAN_KEEP_ARTIFACTS keep a run's own files, not its reference).
  run = createScratch(owner, { parent: scratchParent('client-reference'), prefix: 'reference-', keepArtifacts: false, argv: [], env: {} });
  const finish = run.finish;
  run.finish = (status, options) => { remove(); return finish(status, options); };
  // A name of its own under .git/worktrees for every checkout, so concurrent runs never collide.
  const root = path.join(run.dir, path.basename(run.dir));
  try {
    git(['-C', repo, 'worktree', 'add', '--detach', '--no-checkout', '--quiet', root, commit]);
    worktree = root;
    git(['-C', root, 'checkout', commit, '--', ...CLIENT_REFERENCE_PATHS]);
    mkdirSync(path.dirname(path.join(root, PRODUCT_PORT_MAP_PATH)), { recursive: true });
    copyFileSync(path.join(repo, PRODUCT_PORT_MAP_PATH), path.join(root, PRODUCT_PORT_MAP_PATH));
    if (install) installDependencies(root); else linkDependencies(root, { repo });
  } catch (error) {
    close('failed');
    throw error;
  }
  return { commit, ...placesOf(root), owned: true, close };
}

/** `{ commit, root, ... }` of a checkout a parent made, after checking it is `commit`'s. */
function adopt(root, commit) {
  let head = null;
  try { head = git(['-C', root, 'rev-parse', 'HEAD']); } catch { /* not a Git checkout */ }
  if (head !== commit) throw new Error(`${CLIENT_REFERENCE_VARIABLE} names ${root} for ${commit}, but it is at ${head ?? 'no commit'}`);
  const places = placesOf(root);
  if (!existsSync(path.join(places.uiDir, 'package.json')) || !existsSync(places.portMapFile)) throw new Error(`${root} holds no packages/ui or no product port map: not a client reference checkout`);
  return { commit, ...places, owned: false, close: () => {} };
}

const opened = new Map(); // commit -> reference

const namedReferences = (env) => {
  const text = env[CLIENT_REFERENCE_VARIABLE];
  if (typeof text !== 'string' || text === '') return {};
  try { const named = JSON.parse(text); if (named && typeof named === 'object' && !Array.isArray(named)) return named; } catch { /* reported below */ }
  throw new Error(`${CLIENT_REFERENCE_VARIABLE} is not a JSON object of commits to checkouts: ${text.slice(0, 200)}`);
};

/**
 * The checkout of `commit` for this run, opened once per process: the one
 * CLIENT_REFERENCE_VARIABLE names when a parent made it, else a new one, which
 * this process then names in its own environment so the processes it starts
 * reuse it. Removed when this process exits (or by closeClientReferences).
 */
export function clientReference(commit, { env = process.env } = {}) {
  if (opened.has(commit)) return opened.get(commit);
  const named = namedReferences(env);
  let reference;
  if (typeof named[commit] === 'string' && named[commit] !== '') reference = adopt(path.resolve(named[commit]), commit);
  else {
    reference = openClientReference({ commit });
    env[CLIENT_REFERENCE_VARIABLE] = JSON.stringify({ ...named, [commit]: reference.root });
  }
  opened.set(commit, reference);
  return reference;
}

/**
 * Closes every checkout this process opened (a Bun test file calls it in
 * `afterAll`, since Bun runs no exit hooks) and forgets the ones it adopted;
 * drops them from this process's CLIENT_REFERENCE_VARIABLE.
 */
export function closeClientReferences({ env = process.env } = {}) {
  const named = namedReferences(env);
  for (const [commit, reference] of opened) {
    if (reference.owned) { reference.close('passed'); delete named[commit]; }
  }
  opened.clear();
  if (Object.keys(named).length) env[CLIENT_REFERENCE_VARIABLE] = JSON.stringify(named); else delete env[CLIENT_REFERENCE_VARIABLE];
}

/** Where the working tree keeps what a reference checkout holds. */
export const WORKING_TREE = Object.freeze({ commit: null, ...placesOf(REPOSITORY_ROOT), owned: false, close: () => {} });

/**
 * The families asked for (`families`, or `all`), grouped by where their
 * TypeScript is taken from: `[{ commit: null, families }]` for the working
 * tree first (when any family has no pin), then one group per pinned commit,
 * in commit order. A pin of a family not in `all` is an error.
 */
export function pinGroups(all, { families = null, pins = clientPins() } = {}) {
  for (const family of Object.keys(pins)) if (!all.includes(family)) throw new Error(`client-reference.json pins ${family}, which is not a family of the product port map`);
  const asked = families ?? all;
  const groups = new Map();
  for (const family of asked) {
    const commit = Object.hasOwn(pins, family) ? pins[family] : null;
    if (!groups.has(commit)) groups.set(commit, []);
    groups.get(commit).push(family);
  }
  const ordered = [...groups.keys()].sort((a, b) => (a === null ? -1 : b === null ? 1 : a < b ? -1 : a > b ? 1 : 0));
  return ordered.map((commit) => ({ commit, families: groups.get(commit) }));
}

/** Where a group's TypeScript is: the working tree, or the group's checkout (opened on first use). */
export const placeOf = (commit) => (commit === null ? WORKING_TREE : clientReference(commit));

// `node scripts/client-conformance/client-reference.mjs` prints the pinned commits, one per line (CI fetches them).
if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  for (const commit of [...new Set(Object.values(clientPins()))].sort()) console.log(commit);
}
