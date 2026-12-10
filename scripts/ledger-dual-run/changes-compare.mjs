// Comparison of two runs of a change-runtime recording, and the census.
// Each run is a parked stage (`<run root>/runs/<label>`): the change store
// (`store/`), the projects, `tmp/` and the git shim's logs. Every check has a
// name, and every difference carries the check that found it:
//
//   call-result    a call's success and its result (the codec's JSON, byte for byte)
//   call-error     a refusal's name, message, code and status
//   steps          summary step names and counts
//   callbacks      every host observer call of a call, in order, with arguments and answer
//   input-stream   how far each input stream was read, and whether it was returned
//   store-records  the store's state tree, flattened: every key and its JSON bytes
//   git-objects    every object of each store repository (loose or packed), by masked content
//   git-refs       every ref of each store repository, by name and masked target
//   git-fsck       `git fsck --strict` of each store repository: exit code and report equal in both runs
//   storage-files  every file under the store outside Git's objects and refs (stat-cache pages, diff cache, records, locks),
//                  and the order each repository's stat-cache pages were last written in (their mtimes, pairs tied in either run left out)
//   project-files  every file under each project (type, mode, bytes)
//   ref-moves      each repository's ordered ref moves from the git shim (ref, deletion, exit code, masked target)
//   lock-oracle    every move made while locks/<key>.lock names the moving process
//   git-census     Git commands by subcommand: the second run may not run more of one than the first
//   temporaries    a leftover temporary (`<uuid>.index`, `<patch>.<uuid>`, `tmp_obj_*`, lock temporaries, `tmp/`)
//
// Volatile values (file 36 §3.2): `ownerPID` and a lock's `pid` become the
// run's service process (`<service N>`, N its process generation) when they
// name one; a lock's `ownerToken` is random. A stat-cache signature
// `dev:ino:mode:size:mtimeNs:ctimeNs` keeps its mode and size. Times need no
// rule: the clock of every call is the recorded one (changes-service.mjs).
import { createHash } from 'node:crypto';
import fs from 'node:fs/promises';
import path from 'node:path';
import { readGitCensus, readGitLog } from './dual-run-git-shim.mjs';
import { runGit } from './dual-run-snapshot.mjs';
import { STORE } from './changes-scenarios.mjs';

export const CHECKS = Object.freeze(['call-result', 'call-error', 'steps', 'callbacks', 'input-stream', 'store-records', 'git-objects', 'git-refs', 'git-fsck',
  'storage-files', 'project-files', 'ref-moves', 'lock-oracle', 'git-census', 'temporaries']);
const digest = (data) => createHash('sha256').update(data).digest('hex');
const TEMPORARY = /(^|\/)[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\.(index|metadata-index)(\.lock|\.blobs|\.tree)?($|\/)|\.patch\.[0-9a-f-]{36}$|(^|\/)tmp_obj_|\.lock\.tmp-|\.devryan-[0-9a-f-]{36}$/;

/** Masks volatile values in text: pids by `pidName`, lock tokens, stat signatures. */
export function maskText(text, pidName) {
  return text
    .replace(/"ownerPID":(\d+)/g, (_, pid) => `"ownerPID":"<${pidName(Number(pid))}>"`)
    .replace(/"pid":(\d+)/g, (_, pid) => `"pid":"<${pidName(Number(pid))}>"`)
    .replace(/"ownerToken":"[0-9a-f]+"/g, '"ownerToken":"<token>"')
    .replace(/"signature":"(\d+):(\d+):(\d+):(\d+):(\d+):(\d+)"/g, (_, dev, ino, mode, size) => `"signature":"<stat mode=${mode} size=${size}>"`);
}
/** The names of a run's pids: its service processes by generation, pid 1, else the number (a fixture's own pid is the same in every twin). */
export const pidNamer = (pids) => (pid) => {
  const index = pids.indexOf(pid);
  return index >= 0 ? `service ${index + 1}` : pid === 1 ? 'pid 1' : `pid ${pid}`;
};
const asText = (data) => {
  const text = data.toString('utf8');
  return Buffer.from(text, 'utf8').equals(data) ? text : null;
};

// ------------------------------------------------------------ snapshot
const STAT_CACHE_PAGE = /^store\/[0-9a-f]{64}\/stat-cache\/[0-9a-f]{2}\.json$/;
async function walk(root, relative, entries, { skip }) {
  const absolute = path.join(root, relative);
  let stat;
  try { stat = await fs.lstat(absolute); } catch { return; }
  const mode = stat.mode & 0o7777;
  if (stat.isSymbolicLink()) { entries.set(relative, { type: 'symlink', mode, target: await fs.readlink(absolute) }); return; }
  if (stat.isDirectory()) {
    if (relative) entries.set(relative, { type: 'dir', mode });
    if (relative && skip(relative)) return;
    for (const name of (await fs.readdir(absolute)).sort()) await walk(root, relative ? `${relative}/${name}` : name, entries, { skip });
    return;
  }
  if (!stat.isFile()) { entries.set(relative, { type: 'other', mode }); return; }
  const data = await fs.readFile(absolute);
  // A stat-cache page's last write: the cache flushes its pages in its map's order.
  const written = STAT_CACHE_PAGE.test(relative) ? (await fs.lstat(absolute, { bigint: true })).mtimeNs : undefined;
  entries.set(relative, { type: 'file', mode, size: data.length, sha256: digest(data), ...(data.length <= 1024 * 1024 ? { text: asText(data) } : {}), ...(written === undefined ? {} : { written }) });
}

/** Every object of a repository by masked digest (`<type>:<sha256>`), recursively for trees. */
async function readObjects(gitDir, pidName) {
  const { stdout } = await runGit(['--git-dir', gitDir, 'cat-file', '--batch-all-objects', '--batch', '--unordered']);
  const raw = new Map();
  for (let offset = 0; offset < stdout.length;) {
    const end = stdout.indexOf(10, offset);
    const [oid, type, size] = stdout.subarray(offset, end).toString().split(' ');
    const content = stdout.subarray(end + 1, end + 1 + Number(size));
    raw.set(oid, { type, content });
    offset = end + 1 + Number(size) + 1;
  }
  const masked = new Map();
  const mask = (oid) => {
    if (masked.has(oid)) return masked.get(oid);
    const object = raw.get(oid);
    // Pruned since (gc): its bytes, and so its masked digest, are gone in this run.
    if (!object) return '<pruned>';
    let value;
    if (object.type === 'blob') {
      const text = asText(object.content);
      value = `blob:${digest(text === null ? object.content : maskText(text, pidName))}`;
    } else if (object.type === 'tree') {
      const parts = [];
      for (let offset = 0; offset < object.content.length;) {
        const nul = object.content.indexOf(0, offset);
        const [mode, ...name] = object.content.subarray(offset, nul).toString().split(' ');
        const child = object.content.subarray(nul + 1, nul + 21).toString('hex');
        parts.push(`${mode} ${name.join(' ')} ${mode === '160000' ? child : mask(child)}`);
        offset = nul + 21;
      }
      value = `tree:${digest(parts.join('\n'))}`;
    } else value = `${object.type}:${digest(object.content)}`;
    masked.set(oid, value);
    return value;
  };
  for (const oid of raw.keys()) mask(oid);
  return { raw, masked, mask };
}

/** The store's state tree, flattened: key → masked JSON text. */
function flattenState(objects, tree, pidName, prefix = '', out = new Map()) {
  const object = objects.raw.get(tree);
  if (!object) { out.set(`${prefix}<absent tree>`, tree); return out; }
  for (let offset = 0; offset < object.content.length;) {
    const nul = object.content.indexOf(0, offset);
    const [mode, ...name] = object.content.subarray(offset, nul).toString().split(' ');
    const child = object.content.subarray(nul + 1, nul + 21).toString('hex');
    const key = `${prefix}${name.join(' ')}`;
    if (mode === '40000') flattenState(objects, child, pidName, `${key}/`, out);
    else {
      const blob = objects.raw.get(child);
      const text = blob ? asText(blob.content) : null;
      out.set(key, blob ? (text === null ? `<binary ${digest(blob.content)}>` : maskText(text, pidName)) : '<absent blob>');
    }
    offset = nul + 21;
  }
  return out;
}

/** What a parked run left: files, and each store repository through Git. */
export async function snapshotRun(dir, { pids }) {
  const pidName = pidNamer(pids);
  const files = new Map();
  await walk(dir, '', files, { skip: (relative) => relative === 'home' || relative === 'audit' || /(^|\/)\.git$/.test(relative)
    || /^store\/[0-9a-f]{64}\/git\/(objects|refs)$/.test(relative) });
  for (const [relative, entry] of files) {
    if (relative === 'home' || relative.startsWith('home/') || /^store\/[0-9a-f]{64}\/git\/packed-refs$/.test(relative)) files.delete(relative);
    else if (entry.text != null) entry.text = maskText(entry.text, pidName);
  }
  const repositories = new Map();
  const store = path.join(dir, STORE);
  for (const name of (await fs.readdir(store).catch(() => [])).sort()) {
    const gitDir = path.join(store, name, 'git');
    if (!/^[0-9a-f]{64}$/.test(name) || !(await fs.stat(path.join(gitDir, 'HEAD')).catch(() => null))) continue;
    const objects = await readObjects(gitDir, pidName);
    const refs = new Map();
    const listed = (await runGit(['--git-dir', gitDir, 'for-each-ref', '--format=%(refname) %(objectname)'])).stdout.toString().trim();
    for (const line of listed ? listed.split('\n') : []) { const [ref, oid] = line.split(' '); refs.set(ref, { oid, masked: objects.mask(oid) }); }
    const state = refs.get('refs/devryan/state');
    const fsck = await runGit(['--git-dir', gitDir, 'fsck', '--strict', '--no-progress', '--no-dangling']);
    // `info/refs` (written by gc) names ref targets: compared by their masked digests.
    const infoRefs = files.get(`${STORE}/${name}/git/info/refs`);
    if (infoRefs?.text != null) infoRefs.text = infoRefs.text.replace(/^([0-9a-f]{40,64})\t/gm, (_, oid) => `${objects.mask(oid)}\t`);
    repositories.set(name, { objects: [...objects.masked.values()].sort(), refs, state: state ? flattenState(objects, state.oid, pidName) : new Map(),
      fsck: { code: fsck.code, output: `${fsck.stdout.toString()}${fsck.stderr}`.trim() }, mask: objects.mask });
  }
  return { dir, files, repositories, pidName };
}

// ------------------------------------------------------------ the shim's logs
const subcommand = (words) => {
  for (let index = 0; index < words.length; index += 1) {
    if (['--git-dir', '-C', '-c', '--work-tree'].includes(words[index])) { index += 1; continue; }
    if (words[index].startsWith('-')) continue;
    return words[index];
  }
  return 'unknown';
};
/** Git commands by subcommand from a census file. */
export const gitCensus = (file) => {
  const counts = {};
  for (const words of readGitCensus(file)) { const name = subcommand(words); counts[name] = (counts[name] ?? 0) + 1; }
  return counts;
};
/** Ref moves of the store's repositories (`after` lines), keyed by repository folder, and the lock oracle's findings. */
export function refMovesOf(logFile, stage, snapshot) {
  const moves = new Map(), oracle = [];
  const storeDir = `${path.join(stage, STORE)}${path.sep}`;
  for (const line of readGitLog(logFile)) {
    if (!line.gitDir?.startsWith(storeDir)) continue;
    const repository = path.basename(path.dirname(line.gitDir));
    if (!line.lock || line.lock.pid !== line.pid) oracle.push(`${repository} ${line.phase} ${line.ref}${line.deleting ? ' (delete)' : ''}: lock ${line.lock ? `names ${snapshot.pidName(line.lock.pid)}` : 'absent'}, mover ${snapshot.pidName(line.pid)}`);
    if (line.phase !== 'after') continue;
    const mask = snapshot.repositories.get(repository)?.mask ?? ((oid) => `<repository gone> ${oid}`);
    const list = moves.get(repository) ?? [];
    list.push(`${line.ref}${line.deleting ? ' -d' : ''} code=${line.code} -> ${line.deleting ? '' : mask(line.values[0])}`);
    moves.set(repository, list);
  }
  return { moves, oracle };
}

// ------------------------------------------------------------ comparison
export function createDifferences() {
  const list = [];
  return { list, add: (check, where, detail) => list.push({ check, where, detail }) };
}
const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);

/** Compares the calls of two runs (`{ seq: outcome }`; outcomes of the recording are its call records). */
export function compareCalls(a, b, differences, { label = (seq) => `call ${seq}` } = {}) {
  for (const seq of new Set([...Object.keys(a), ...Object.keys(b)])) {
    const x = a[seq], y = b[seq], where = label(seq);
    if (!x || !y) { differences.add('call-result', where, `${x ? 'second' : 'first'} run has no such call`); continue; }
    if (x.ok !== y.ok) differences.add('call-result', where, { ok: [x.ok, y.ok], first: x.ok ? x.value : x.error, second: y.ok ? y.value : y.error });
    else if (x.ok && !same(x.value, y.value)) differences.add('call-result', where, { first: x.value, second: y.value });
    else if (!x.ok && !same(x.error, y.error)) differences.add('call-error', where, { first: x.error, second: y.error });
    if (!same(x.steps ?? [], y.steps ?? [])) differences.add('steps', where, { first: x.steps, second: y.steps });
    if (!same(x.callbacks ?? [], y.callbacks ?? [])) differences.add('callbacks', where, { first: x.callbacks, second: y.callbacks });
    if (!same(x.streams ?? {}, y.streams ?? {})) differences.add('input-stream', where, { first: x.streams, second: y.streams });
  }
}

/**
 * A diff cache temporary (`<key>.patch.<uuid>`) named without its random
 * part: after a crash point that kills the service while Git writes it
 * (C11), both runs leave one, which is compared by this name.
 */
const crashTemporary = (relative) => relative.replace(/\.patch\.[0-9a-f-]{36}$/, '.patch.<temporary>');
/**
 * Compares two snapshots, their shim logs and censuses. `crashed`: the runs
 * recovered from a crash point, so a diff cache temporary the killed process
 * left is compared by its name without the random part (a temporary left in
 * one run only, or with other content, is still a difference); every other
 * temporary is a difference wherever it is left.
 */
export function compareRuns({ a, b, logs, differences, crashed = false }) {
  const kindOf = (relative) => relative.startsWith(`${STORE}/`) || relative === STORE ? 'storage-files' : relative === 'tmp' || relative.startsWith('tmp/') ? 'temporaries' : 'project-files';
  const named = (files) => (crashed ? new Map([...files].map(([relative, entry]) => [crashTemporary(relative), entry])) : files);
  const filesA = named(a.files), filesB = named(b.files);
  for (const relative of new Set([...filesA.keys(), ...filesB.keys()])) {
    if (relative === 'tmp') continue;
    const x = filesA.get(relative), y = filesB.get(relative);
    const strip = (entry) => entry && { type: entry.type, mode: entry.mode, target: entry.target, size: entry.size, content: entry.text ?? entry.sha256 };
    if (!same(strip(x), strip(y))) differences.add(kindOf(relative), relative, { first: strip(x), second: strip(y) });
  }
  for (const [label, snapshot] of [['first', a], ['second', b]]) {
    for (const relative of snapshot.files.keys()) {
      if (crashed && crashTemporary(relative) !== relative) continue;
      if (TEMPORARY.test(relative) || relative.startsWith('tmp/')) differences.add('temporaries', relative, `left in the ${label} run`);
    }
  }
  // The order of the stat-cache pages' last writes, per repository: every pair of pages both runs left,
  // whose mtimes differ in both, ordered the same way.
  const pagesOf = (files) => {
    const byRepository = new Map();
    for (const [relative, entry] of files) {
      if (entry.written === undefined) continue;
      const repository = relative.split('/')[1];
      byRepository.set(repository, [...(byRepository.get(repository) ?? []), [relative, entry.written]]);
    }
    return byRepository;
  };
  const pagesA = pagesOf(a.files), pagesB = pagesOf(b.files);
  for (const [repository, pages] of pagesA) {
    const second = new Map(pagesB.get(repository) ?? []);
    const shared = pages.filter(([relative]) => second.has(relative));
    const sign = (p, q) => (p < q ? -1 : p > q ? 1 : 0);
    let crossed = null;
    for (let i = 0; i < shared.length && !crossed; i += 1) {
      for (let j = i + 1; j < shared.length; j += 1) {
        const first = sign(shared[i][1], shared[j][1]), other = sign(second.get(shared[i][0]), second.get(shared[j][0]));
        if (first && other && first !== other) { crossed = [shared[i][0], shared[j][0], first < 0 ? 'before' : 'after']; break; }
      }
    }
    if (crossed) {
      const order = (entries) => [...entries].sort((p, q) => sign(p[1], q[1])).map(([relative]) => path.basename(relative));
      differences.add('storage-files', `${STORE}/${repository}/stat-cache (write order)`, { pages: crossed.slice(0, 2).map((relative) => path.basename(relative)),
        first: `written ${crossed[2]}`, second: `written ${crossed[2] === 'before' ? 'after' : 'before'}`,
        orderFirst: order(shared), orderSecond: order(shared.map(([relative]) => [relative, second.get(relative)])) });
    }
  }
  for (const name of new Set([...a.repositories.keys(), ...b.repositories.keys()])) {
    const x = a.repositories.get(name), y = b.repositories.get(name);
    if (!x || !y) { differences.add('git-refs', name, `repository only in the ${x ? 'first' : 'second'} run`); continue; }
    for (const key of new Set([...x.state.keys(), ...y.state.keys()])) {
      if (x.state.get(key) !== y.state.get(key)) differences.add('store-records', `${name.slice(0, 12)}…/${key}`, { first: x.state.get(key), second: y.state.get(key) });
    }
    if (!same(x.objects, y.objects)) {
      const only = (p, q) => p.filter((value) => !q.includes(value));
      differences.add('git-objects', name, { onlyFirst: only(x.objects, y.objects).slice(0, 8), onlySecond: only(y.objects, x.objects).slice(0, 8), counts: [x.objects.length, y.objects.length] });
    }
    for (const ref of new Set([...x.refs.keys(), ...y.refs.keys()])) {
      if (x.refs.get(ref)?.masked !== y.refs.get(ref)?.masked) differences.add('git-refs', `${name.slice(0, 12)}… ${ref}`, { first: x.refs.get(ref)?.masked, second: y.refs.get(ref)?.masked });
    }
    // Both runs' fsck must agree; what it reports is a finding about the store (the reference pins the empty tree without writing it).
    if (x.fsck.code !== y.fsck.code || x.fsck.output !== y.fsck.output) differences.add('git-fsck', name, { first: x.fsck, second: y.fsck });
  }
  if (logs) {
    const movesA = refMovesOf(logs.a.git, logs.stage, a), movesB = refMovesOf(logs.b.git, logs.stage, b);
    for (const repository of new Set([...movesA.moves.keys(), ...movesB.moves.keys()])) {
      const x = movesA.moves.get(repository) ?? [], y = movesB.moves.get(repository) ?? [];
      if (!same(x, y)) {
        const at = x.findIndex((move, index) => move !== y[index]);
        differences.add('ref-moves', repository, { counts: [x.length, y.length], at, first: x[at === -1 ? y.length : at], second: y[at === -1 ? x.length : at] });
      }
    }
    for (const [label, oracle] of [['first', movesA.oracle], ['second', movesB.oracle]]) for (const finding of oracle) differences.add('lock-oracle', label, finding);
    const censusA = gitCensus(logs.a.census), censusB = gitCensus(logs.b.census);
    for (const command of new Set([...Object.keys(censusA), ...Object.keys(censusB)])) {
      if ((censusB[command] ?? 0) > (censusA[command] ?? 0)) differences.add('git-census', command, { first: censusA[command] ?? 0, second: censusB[command] ?? 0 });
    }
    return { censusA, censusB, movesA, movesB };
  }
  return {};
}
