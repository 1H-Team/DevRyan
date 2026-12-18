// The scenarios of the evidence group (BH18): the five routes of packages/web/server/lib/evidence/routes.js over the
// web evidence runtime (lib/evidence/runtime.js), composed by evidence-composition.mjs as application.js composes it.
//
// What the group does:
//   - GET, PUT, DELETE /api/evidence/project (directory from the query, else the body; trimmed; 400 when empty): the
//     primary repository of the directory (`git rev-parse --git-common-dir` in it, cached per process), its project id
//     (`path_` and the base64url of the primary repository's path), and the project config's evidenceCheckpoints
//     (<HOME>/.config/devryan/projects/<id>.json): GET reads it, PUT writes `enabled === true` under the config's lock
//     (the scheduled tasks normalized and written back), DELETE removes every record of the primary repository from
//     the ledger (each capture's ref deleted with `git update-ref -d`, then the record file) and answers how many;
//   - GET /api/evidence/turns/:sessionID: the ledger's records of the session (and directory and userMessageID when
//     given), sorted by createdAt, in their public form;
//   - GET /api/evidence/checkpoints/:checkpointID/diff: the checkpoint's `git diff --numstat -z` between its before
//     and after commits, parsed; with `file`, that file's metadata (cat-file, rev-parse, the blob's SHA-256) and its
//     patch (git diff --binary), or its metadata alone when binary or larger than 1 MiB.
// The ledger is loaded once, when the server composes (harnessRuntime.initialize(): records read, invalid ones moved
// to quarantine, those still capturing kept active, those older than seven days or beyond 200 per repository pruned).
//
// Git is the installed git, on repositories the harness makes with fixed names and dates and no global or system
// configuration (so every arm has the same commits). A directory a request names is in the scenario's shared folder
// (BH17, shared.mjs: the same path on every arm, so the project id, the base64url of that path, is the same too, and
// the config file it names stays under the 255-byte name limit); the repositories the ledger's records name, whose
// refs DELETE and the start's prune remove, are each arm's own, in its HOME.
//
// Principal classes: as for the other groups.
import { execFileSync } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import zlib from 'node:zlib';
import { PRINCIPALS, defineScenario, jsonBody, rawBody, step } from '../scenario.mjs';

const principals = Object.fromEntries(['local-admin', 'managed-admin', 'managed-developer', 'remote-unauthenticated'].map((name) => [name, PRINCIPALS[name]]));
export const MANAGED_WAIVER = { outcome: 'inconclusive', checks: ['principal-unavailable'], reason: 'managed principals need the Supabase-backed runtime, which the reference group host does not run (design §6, pilot scope; inventory B12)' };
const EDGE_WAIVER = { outcome: 'inconclusive', checks: ['edge-exchange'], reason: 'an edge exchange: the edge answers it before the group (design §2.1); it is compared reference against reference only, and no candidate is sent it' };
const TAIL_WAIVER = { outcome: 'inconclusive', checks: ['tail-exchange'], reason: 'a tail exchange: a method or spelling no route of the group takes, answered by what the server composes after the group (the group host\'s stand-in); compared reference against reference only, and no candidate is sent it' };

// ------------------------------------------------------------------ time
/** A time a few hours before the run, the same on every arm (records younger than the seven-day retention). */
export const T0 = Math.floor((Date.now() - 6 * 3_600_000) / 60_000) * 60_000;

// ------------------------------------------------------------------ git
const GIT_ENV = Object.freeze({
  GIT_AUTHOR_NAME: 'Harness', GIT_AUTHOR_EMAIL: 'harness@devryan.invalid', GIT_COMMITTER_NAME: 'Harness', GIT_COMMITTER_EMAIL: 'harness@devryan.invalid',
  GIT_AUTHOR_DATE: '2026-01-01T00:00:00Z', GIT_COMMITTER_DATE: '2026-01-01T00:00:00Z', GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: '/dev/null', GIT_TERMINAL_PROMPT: '0',
});
/** Runs the installed git in `cwd` (a folder of the arm's scratch) with fixed names and dates; answers its stdout. */
export const git = (cwd, args, input = undefined) => execFileSync('git', args, { cwd, env: { ...process.env, ...GIT_ENV }, input, encoding: 'utf8', stdio: ['pipe', 'pipe', 'pipe'] }).trim();
/** A repository at `dir` (made), no hook templates, branch main. */
export const initRepository = (dir) => { fs.mkdirSync(dir, { recursive: true }); git(dir, ['-c', 'init.defaultBranch=main', 'init', '--quiet', '--template=']); return dir; };
const writeTree = (dir, files) => {
  for (const [name, data] of Object.entries(files)) {
    const file = path.join(dir, ...name.split('/'));
    if (data === null) { fs.rmSync(file, { force: true }); continue; }
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, data);
  }
};
/**
 * Commits `files` (name → bytes or text, null removes) on top of HEAD; answers `{ commit, tree }`. The index is
 * removed afterwards: it holds each file's inode and change time, which differ between two arms' fixtures (the
 * group's git commands compare commits and never read or write it; the next commit's `add -A` makes it again).
 */
export const commit = (dir, files, message = 'harness') => {
  writeTree(dir, files);
  git(dir, ['add', '-A']);
  git(dir, ['commit', '--quiet', '--allow-empty', '-m', message]);
  const made = { commit: git(dir, ['rev-parse', 'HEAD']), tree: git(dir, ['rev-parse', 'HEAD^{tree}']) };
  fs.rmSync(path.join(dir, '.git', 'index'), { force: true });
  return made;
};
/** A detached commit of `files` over `parent` (the working tree of `dir` left as it was): what a capture makes. */
export const captureCommit = (dir, parent, files, message = 'DevRyan turn evidence after') => {
  const index = path.join(dir, '.git', `harness-${process.pid}-${Math.random().toString(36).slice(2)}.index`);
  const env = { ...process.env, ...GIT_ENV, GIT_INDEX_FILE: index };
  const run = (args, input) => execFileSync('git', args, { cwd: dir, env, input, encoding: 'utf8', stdio: ['pipe', 'pipe', 'pipe'] }).trim();
  try {
    if (parent) run(['read-tree', parent]); else run(['read-tree', '--empty']);
    for (const [name, data] of Object.entries(files)) {
      if (data === null) { run(['rm', '--cached', '--quiet', '--', name]); continue; }
      // A gitlink (a submodule's commit, which this repository does not hold).
      if (data?.gitlink) { run(['update-index', '--add', '--cacheinfo', `160000,${data.gitlink},${name}`]); continue; }
      const blob = run(['hash-object', '-w', '--stdin'], Buffer.isBuffer(data) ? data : Buffer.from(data));
      run(['update-index', '--add', '--cacheinfo', `100644,${blob},${name}`]);
    }
    const tree = run(['write-tree']);
    const made = run(['commit-tree', tree, ...(parent ? ['-p', parent] : []), '-m', message]);
    return { commit: made, tree };
  } finally { fs.rmSync(index, { force: true }); }
};
/** A ref `refs/devryan/evidence/...` naming `commit`. */
export const setRef = (dir, ref, target) => git(dir, ['update-ref', ref, target]);

// ------------------------------------------------------------------ the ledger's records
export const recordsDir = (root) => path.join(root, 'harness', 'evidence', 'records');
/** Writes a record file as the record store writes it (`{ version, key, record }`, two-space JSON and a newline). */
export const writeRecord = (root, key, record, { envelope = {} } = {}) => {
  const dir = recordsDir(root);
  fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
  fs.writeFileSync(path.join(dir, `${key}.json`), `${JSON.stringify({ version: 1, key, record, ...envelope }, null, 2)}\n`, { mode: 0o600 });
};
/** A capture as the git runtime records it. */
export const capture = (phase, dir, { commit: made, tree }, { sessionID, turnID, head = null, parent = null, contended = false, reusedTree = false, createdAt = T0 } = {}) => ({
  phase, directory: dir, ref: `refs/devryan/evidence/${sessionID}/${turnID}/${phase}`, commit: made, tree, head, parent, contended, reusedTree, createdAt,
});
/** A complete record (status complete, before and after captures). */
export const completeRecord = ({ checkpointID, dir, project = dir, sessionID, turnID, userMessageID = null, before, after, createdAt = T0, contended = false, status = 'complete', gapReason = null }) => ({
  version: 1, checkpointID, directory: dir, projectDirectory: project, sessionID, turnID, userMessageID, status, before, after, contended, gapReason, createdAt, updatedAt: createdAt + 1000,
});

// ------------------------------------------------------------------ requests
const JSON_TYPE = [['Content-Type', 'application/json']];
const q = (value) => encodeURIComponent(value);
export const PROJECT = '/api/evidence/project';
const get = (target, extra = {}) => ({ method: 'GET', target, headers: [], body: null, principal: 'local-admin', ...extra });
const put = (target, body, extra = {}) => ({ method: 'PUT', target, headers: JSON_TYPE, body: body === null ? null : (typeof body === 'string' || Buffer.isBuffer(body) ? rawBody(body) : jsonBody(body)), principal: 'local-admin', ...extra });
const del = (target, body = null, extra = {}) => ({ method: 'DELETE', target, headers: body === null ? [] : JSON_TYPE, body: body === null ? null : jsonBody(body), principal: 'local-admin', ...extra });
const projectQuery = (dir) => `${PROJECT}?directory=${q(dir)}`;
const turns = (session, query = '') => `/api/evidence/turns/${session}${query}`;
const diff = (checkpoint, query = '') => `/api/evidence/checkpoints/${checkpoint}/diff${query}`;

// ------------------------------------------------------------------ repositories
/**
 * The scenario's repository with a turn's two commits and refs: `base` (a.txt, b.txt) and the capture `after` over it
 * (a.txt changed, c.txt added). Built the same way on every arm and in the shared folder (fixed names and dates: the
 * same commits); the index is removed (its stat data differ by arm, and no route reads it).
 */
export function turnRepository(dir, ids = { sessionID: 'ses_one', turnID: 'turn_one' }) {
  initRepository(dir);
  const base = commit(dir, { 'a.txt': 'one\ntwo\n', 'b.txt': 'bee\n' });
  const after = captureCommit(dir, base.commit, { 'a.txt': 'one\nthree\n', 'c.txt': 'new\n' });
  setRef(dir, `refs/devryan/evidence/${ids.sessionID}/${ids.turnID}/before`, base.commit);
  setRef(dir, `refs/devryan/evidence/${ids.sessionID}/${ids.turnID}/after`, after.commit);
  fs.rmSync(path.join(dir, '.git', 'index'), { force: true });
  return { base, after };
}

// ------------------------------------------------------------------ probe
export const PROBE = defineScenario({
  id: 'evidence.probe',
  group: 'evidence',
  description: 'a repository, a project read and written, a checkpoint listed and diffed',
  principals,
  // The project: the same path on every arm (its id names the project config file).
  shared: (dir) => { turnRepository(path.join(dir, 'p')); fs.mkdirSync(path.join(dir, 'plain')); },
  fixture(root, _values, { home, shared }) {
    // The records' own repository, the arm's (DELETE removes its refs).
    const repo = path.join(home, 'r');
    const ids = { sessionID: 'ses_one', turnID: 'turn_one' };
    const { base, after } = turnRepository(repo, ids);
    writeRecord(root, 'ev_one', completeRecord({ checkpointID: 'ev_one', dir: repo, project: path.join(shared, 'p'), ...ids, userMessageID: 'msg_one',
      before: capture('before', repo, base, { ...ids, head: base.commit, parent: base.commit }),
      after: capture('after', repo, after, { ...ids, head: base.commit, parent: base.commit }) }));
  },
  steps: (_v, { shared }) => [
    step.exchange('get-project', get(projectQuery(path.join(shared, 'p')))),
    step.exchange('get-plain', get(projectQuery(path.join(shared, 'plain')))),
    step.exchange('put-project', put(PROJECT, null, { target: projectQuery(path.join(shared, 'p')), body: jsonBody({ enabled: true }) })),
    step.exchange('get-turns', get(turns('ses_one'))),
    step.exchange('get-diff', get(diff('ev_one'))),
    step.exchange('get-diff-file', get(diff('ev_one', '?file=a.txt'))),
    step.exchange('delete-project', del(projectQuery(path.join(shared, 'p')))),
    step.exchange('get-turns-after', get(turns('ses_one'))),
  ],
  waivers: {},
});


// ------------------------------------------------------------------ shared helpers
const remote = { principal: 'remote-unauthenticated', edge: true };
const waiversOf = (steps, extra = {}) => ({ ...Object.fromEntries(steps.filter((item) => item.kind === 'exchange' && (item.request.edge || item.request.tail)).map((item) => [item.id, item.request.tail ? TAIL_WAIVER : EDGE_WAIVER])), ...extra });
/** The project id project-id.js derives from a primary repository's path. */
export const projectIdOf = (dir) => `path_${Buffer.from(dir.replace(/\\/g, '/').replace(/\/+$/g, '') || dir, 'utf8').toString('base64url')}`;
/** The project config file of `dir`'s project under an arm's HOME. */
export const configFile = (home, dir) => path.join(home, '.config', 'devryan', 'projects', `${projectIdOf(dir)}.json`);
const writeFile = (file, data, mtime = null) => { fs.mkdirSync(path.dirname(file), { recursive: true }); fs.writeFileSync(file, data); if (mtime !== null) fs.utimesSync(file, mtime / 1000, mtime / 1000); };
const writeConfig = (home, dir, value) => writeFile(configFile(home, dir), typeof value === 'string' || Buffer.isBuffer(value) ? value : `${JSON.stringify(value, null, 2)}\n`);
/** Express's weak ETag of a JSON answer (`W/"<length hex>-<SHA-1 base64, 27>"`). */
const etagOf = (text) => `W/"${Buffer.byteLength(text).toString(16)}-${crypto.createHash('sha1').update(text).digest('base64').slice(0, 27)}"`;
const DAY = 24 * 3_600_000;

// ------------------------------------------------------------------ projects: the directory a request names
/**
 * The project routes on every kind of directory (in the shared folder): a repository, a folder inside it, a linked
 * worktree, a bare repository (its common directory is itself, so its project is the folder holding it), a repository
 * with no commit, one whose name is not ASCII, a folder that is no repository (git fails), a file and a missing path
 * (the spawn fails), a repository whose project config name passes 255 bytes; the directory from the query (trimmed,
 * spelt with a trailing slash or dot segments) or the body, none, empty or blank (400), twice (an array: the body's);
 * the project cache (a repository already resolved through a folder in it starts no git).
 */
const projectsShared = (dir) => {
  const repo = path.join(dir, 'p');
  turnRepository(repo);
  fs.mkdirSync(path.join(repo, 'deep', 'er'), { recursive: true });
  git(repo, ['worktree', 'add', '--quiet', '--detach', path.join(dir, 'wt')]);
  fs.mkdirSync(path.join(dir, 'bare.git'));
  git(path.join(dir, 'bare.git'), ['-c', 'init.defaultBranch=main', 'init', '--quiet', '--bare', '--template=']);
  initRepository(path.join(dir, 'empty'));
  initRepository(path.join(dir, 'ü n'));
  initRepository(path.join(dir, 'l'.repeat(140)));
  fs.mkdirSync(path.join(dir, 'plain'));
  fs.writeFileSync(path.join(dir, 'afile'), 'not a folder\n');
};
export const PROJECTS = defineScenario({
  id: 'evidence.projects',
  group: 'evidence',
  description: 'the project routes on every kind of directory, from the query or the body, and the project cache',
  principals,
  shared: projectsShared,
  fixture(_root, _values, { home, shared }) {
    writeConfig(home, path.join(shared, 'p'), { evidenceCheckpoints: { enabled: true } });
  },
  steps: (_v, { shared }) => {
    const at = (name) => path.join(shared, name);
    const query = (dir) => projectQuery(dir);
    return [
      // A folder inside the repository first: its project is resolved (and cached) through it.
      step.exchange('get-deep', get(query(at('p/deep/er')))),
      step.exchange('get-repository', get(query(at('p')))),
      step.exchange('get-trailing-slash', get(query(`${at('p')}/`))),
      step.exchange('get-dot-segments', get(query(`${at('p')}/deep/../deep/er`))),
      step.exchange('get-blanks', get(query(`  ${at('p')}\t`))),
      step.exchange('get-worktree', get(query(at('wt')))),
      step.exchange('get-bare', get(query(at('bare.git')))),
      step.exchange('get-no-commit', get(query(at('empty')))),
      step.exchange('get-unicode', get(query(at('ü n')))),
      step.exchange('get-long', get(query(at('l'.repeat(140))))),
      step.exchange('get-plain', get(query(at('plain')))),
      step.exchange('get-file', get(query(at('afile')))),
      step.exchange('get-missing', get(query(at('missing')))),
      step.exchange('get-none', get(PROJECT)),
      step.exchange('get-empty', get(`${PROJECT}?directory=`)),
      step.exchange('get-blank', get(`${PROJECT}?directory=%20%09`)),
      step.exchange('get-twice', get(`${PROJECT}?directory=${q(at('p'))}&directory=${q(at('empty'))}`)),
      step.exchange('get-body', get(PROJECT, { headers: JSON_TYPE, body: jsonBody({ directory: at('empty') }) })),
      step.exchange('get-query-over-body', get(query(at('p')), { headers: JSON_TYPE, body: jsonBody({ directory: at('empty') }) })),
      step.exchange('get-body-not-string', get(PROJECT, { headers: JSON_TYPE, body: jsonBody({ directory: ['x'] }) })),
      step.exchange('put-enable', put(query(at('empty')), { enabled: true })),
      step.exchange('get-enabled', get(query(at('empty')))),
      step.exchange('put-body-directory', put(PROJECT, { directory: ` ${at('empty')} `, enabled: false })),
      step.exchange('put-enabled-truthy', put(query(at('empty')), { enabled: 'true' })),
      step.exchange('put-enabled-one', put(query(at('empty')), { enabled: 1 })),
      step.exchange('put-no-body', put(query(at('ü n')), null)),
      step.exchange('put-unicode', put(query(at('ü n')), { enabled: true })),
      step.exchange('put-worktree', put(query(at('wt')), { enabled: false })),
      step.exchange('put-plain', put(query(at('plain')), { enabled: true })),
      step.exchange('put-none', put(PROJECT, { enabled: true })),
      step.exchange('delete-repository', del(query(at('p')))),
      step.exchange('delete-body', del(PROJECT, { directory: at('wt') })),
      step.exchange('delete-long', del(query(at('l'.repeat(140))))),
      step.exchange('delete-plain', del(query(at('plain')))),
      step.exchange('delete-none', del(PROJECT)),
    ];
  },
});

// ------------------------------------------------------------------ the project config file
const CONFIG_CASES = Object.freeze([
  ['none', null],
  ['enabled', { evidenceCheckpoints: { enabled: true } }],
  ['truthy', { evidenceCheckpoints: { enabled: 'yes' } }],
  ['keys', '{"zeta":1,"2":"two","version":7,"evidenceCheckpoints":{"enabled":true,"extra":1},"__proto__":{"polluted":true},"1":"one","alpha":[1,{"b":2}],"scheduledTasks":"not a list"}\n'],
  ['array', '[{"evidenceCheckpoints":{"enabled":true}}]\n'],
  ['null', 'null\n'],
  ['string', '"text"\n'],
  ['empty', ''],
  ['malformed', '{"evidenceCheckpoints":'],
  ['unterminated', '{"evidenceCheckpoints":"abc'],
  ['bare-word', `${'nottrue'.repeat(12)}\n`],
  ['bom', `\uFEFF${JSON.stringify({ evidenceCheckpoints: { enabled: true } })}\n`],
  ['numbers', '{"a":1e400,"b":-0,"c":0.1,"d":123456789012345678901234567890,"e":"\\ud800","evidenceCheckpoints":{"enabled":true}}\n'],
]);
/** Scheduled tasks as a config may hold them: every task is normalized again (and kept, fixed or dropped) when PUT writes the config back. */
const TASKS = Object.freeze([
  { id: 'daily', name: 'Daily', schedule: { kind: 'daily', times: ['09:00', '07:30', '09:00'], timezone: 'UTC' }, execution: { prompt: 'p', providerID: 'x', modelID: 'm' }, state: { createdAt: 1, updatedAt: 2, lastStatus: 'success', lastRunAt: 3.6, nextRunAt: -5, lastError: ' e ' } },
  { id: 'legacy-time', name: ' Legacy ', enabled: false, schedule: { kind: 'daily', time: '23:59' }, execution: { prompt: ' p ', providerID: 'x', modelID: 'm', variant: 'v', agent: ' ' }, state: { createdAt: 10, updatedAt: 20, lastStatus: 'unknown' } },
  { id: 'weekly', name: 'Weekly', schedule: { kind: 'weekly', times: ['10:00'], weekdays: [6, 0, 6], timezone: 'America/New_York' }, execution: { prompt: 'p', providerID: 'x', modelID: 'm' }, target: { branchName: ' main ' }, ownerUserId: 'u1' },
  { id: 'weekly-bad-day', name: 'W', schedule: { kind: 'weekly', times: ['10:00'], weekdays: [7] }, execution: { prompt: 'p', providerID: 'x', modelID: 'm' } },
  { id: 'once', name: 'Once', schedule: { kind: 'once', date: '2000-02-29', time: '00:00', timezone: 'us/pacific' }, execution: { prompt: 'p', providerID: 'x', modelID: 'm' }, state: { createdAt: 5 } },
  { id: 'once-1900', name: 'Once', schedule: { kind: 'once', date: '1900-02-29', time: '00:00' }, execution: { prompt: 'p', providerID: 'x', modelID: 'm' } },
  { id: 'hour-24', name: 'H', schedule: { kind: 'daily', times: ['24:00'] }, execution: { prompt: 'p', providerID: 'x', modelID: 'm' } },
  ...[['cron', '*/15 * * * *', 'UTC'], ['cron-invalid', 'x * * * *', 'UTC'], ['cron-seconds', '0 0 * * * *', 'UTC'], ['cron-names', '* * * JAN MON', 'Etc/GMT+5'],
    ['cron-names-lower', '* * * jan mon', 'UTC'], ['cron-tab', '0\t9 * * *', 'UTC'], ['cron-spaces', '0  9  * * *', 'UTC'], ['cron-weekday-seven', '* * * * 7', 'UTC'],
    ['cron-april-31', '0 0 31 4 *', 'UTC'], ['cron-loop', '0 0 31 2,4 *', 'UTC'], ['cron-leap-monday', '0 0 29 2 1', 'UTC'], ['cron-step-range', '* * * * 2-7/2', 'UTC'],
    ['cron-macro', '@daily', 'UTC'], ['cron-last', '0 0 L * *', 'UTC'], ['cron-nth', '0 0 ? * MON#2', 'UTC'], ['cron-range', '61 * * * *', 'UTC'],
    ['zone-offset', '0 9 * * *', '+05:00'], ['zone-offset-short', '0 9 * * *', '+0530'], ['zone-unknown', '0 9 * * *', 'Mars/Phobos'], ['zone-case', '0 9 * * *', 'utc'],
  ].map(([id, cron, timezone]) => ({ id, name: id, schedule: { kind: 'cron', cron, timezone }, execution: { prompt: 'p', providerID: 'x', modelID: 'm' } })),
  { name: 'No id', schedule: { kind: 'daily', times: ['08:00'] }, execution: { prompt: 'p', providerID: 'x', modelID: 'm' } },
  { id: 'long-name', name: 'n'.repeat(100), schedule: { kind: 'cron', cron: 'c'.repeat(250) }, execution: { prompt: 'p', providerID: 'x', modelID: 'm' } },
  { id: 'no-execution', name: 'N', schedule: { kind: 'daily', times: ['08:00'] } },
  { id: 'no-kind', name: 'N', schedule: { kind: 'hourly' }, execution: { prompt: 'p', providerID: 'x', modelID: 'm' } },
  'not a task',
// Every task carries its own createdAt: a task without one gets Date.now() from normalizeState, called once per task
// at its own moment, and rule W ranks a window's distinct times, so how many milliseconds a PUT's normalization
// spans would decide the labels (the census waives that branch). Every written updatedAt is the PUT's one `now`.
].map((task) => (task && typeof task === 'object' && typeof task.state?.createdAt !== 'number' ? { ...task, state: { ...(task.state ?? {}), createdAt: 7 } } : task)));
/** A lock owner whose process is gone (pid 99999999: no process has it; nothing is ever signalled but that number). */
const DEAD_OWNER = '{"ownerToken":"harness","pid":99999999,"createdAt":1}\n';
const configShared = (dir) => {
  for (const [name] of CONFIG_CASES) initRepository(path.join(dir, name));
  for (const name of ['tasks', 'lock-dead', 'lock-malformed-old', 'lock-pid-zero', 'lock-fresh', 'stale-tmp', 'config-folder']) initRepository(path.join(dir, name));
};
export const CONFIG = defineScenario({
  id: 'evidence.config',
  group: 'evidence',
  description: 'the project config read and written back: its keys and values kept, the scheduled tasks normalized again, the config lock and stale temporary files',
  principals,
  shared: configShared,
  fixture(_root, _values, { home, shared }) {
    for (const [name, value] of CONFIG_CASES) if (value !== null) writeConfig(home, path.join(shared, name), value);
    writeConfig(home, path.join(shared, 'tasks'), { scheduledTasks: TASKS, evidenceCheckpoints: { enabled: false } });
    const lock = (name, text, mtime = null) => writeFile(`${configFile(home, path.join(shared, name))}.lock`, text, mtime);
    lock('lock-dead', DEAD_OWNER);
    lock('lock-malformed-old', 'garbage\n', Date.now() - 3_600_000);
    lock('lock-pid-zero', '{"ownerToken":"harness","pid":0,"createdAt":1}\n', Date.now() - 3_600_000);
    lock('lock-fresh', 'garbage\n', Date.now() + 3_600_000);
    const stale = configFile(home, path.join(shared, 'stale-tmp'));
    writeFile(`${stale}.tmp-1-1-old`, 'old', Date.now() - 2 * DAY);
    writeFile(`${stale}.tmp-2-2-new`, 'new', Date.now() + 3_600_000);
    writeFile(`${stale}.tmpx`, 'other', Date.now() - 2 * DAY);
    fs.mkdirSync(configFile(home, path.join(shared, 'config-folder')), { recursive: true });
  },
  steps: (_v, { shared }) => {
    const query = (name) => projectQuery(path.join(shared, name));
    const steps = [];
    for (const [name] of CONFIG_CASES) {
      steps.push(step.exchange(`get-${name}`, get(query(name))));
      steps.push(step.exchange(`put-${name}`, put(query(name), { enabled: name !== 'enabled' })));
    }
    steps.push(
      step.exchange('get-tasks', get(query('tasks'))),
      step.exchange('put-tasks', put(query('tasks'), { enabled: true })),
      step.exchange('put-tasks-again', put(query('tasks'), { enabled: false })),
      step.exchange('put-lock-dead', put(query('lock-dead'), { enabled: true })),
      step.exchange('put-lock-malformed-old', put(query('lock-malformed-old'), { enabled: true })),
      step.exchange('put-lock-pid-zero', put(query('lock-pid-zero'), { enabled: true })),
      step.exchange('get-lock-fresh', get(query('lock-fresh'))),
      step.exchange('put-lock-fresh', put(query('lock-fresh'), { enabled: true })),
      step.exchange('put-stale-tmp', put(query('stale-tmp'), { enabled: true })),
      step.exchange('get-config-folder', get(query('config-folder'))),
      step.exchange('put-config-folder', put(query('config-folder'), { enabled: true })),
    );
    return steps;
  },
});

/**
 * The legacy OpenChamber config root in place (a real ~/.config/openchamber): the composition resolves the user config
 * root once, at the start (shared-runtime data-root.js resolveDevRyanDataRoot), and while the legacy folder holds the
 * data every project config is read and written there; the DevRyan root's file for the same project is not read. Its
 * own scenario: in evidence.config it would move every other case's config to the legacy root.
 */
export const CONFIG_LEGACY = defineScenario({
  id: 'evidence.config-legacy',
  group: 'evidence',
  description: 'the legacy OpenChamber config root still in place: the project config read and written there, the DevRyan root left alone',
  principals,
  shared: (dir) => { initRepository(path.join(dir, 'legacy')); initRepository(path.join(dir, 'fresh')); },
  fixture(_root, _values, { home, shared }) {
    const id = projectIdOf(path.join(shared, 'legacy'));
    writeFile(path.join(home, '.config', 'openchamber', 'projects', `${id}.json`), '{"evidenceCheckpoints":{"enabled":true},"note":"legacy"}\n');
    writeConfig(home, path.join(shared, 'legacy'), { evidenceCheckpoints: { enabled: false }, note: 'devryan' });
  },
  steps: (_v, { shared }) => [
    step.exchange('get-legacy', get(projectQuery(path.join(shared, 'legacy')))),
    step.exchange('put-legacy', put(projectQuery(path.join(shared, 'legacy')), { enabled: false })),
    step.exchange('get-legacy-again', get(projectQuery(path.join(shared, 'legacy')))),
    step.exchange('put-fresh', put(projectQuery(path.join(shared, 'fresh')), { enabled: true })),
    step.exchange('get-fresh', get(projectQuery(path.join(shared, 'fresh')))),
  ],
  waivers: {},
});

// ------------------------------------------------------------------ the ledger's records, listed
const SESSION = 'ses_list';
const listRecord = (checkpointID, over = {}) => ({ version: 1, checkpointID, directory: '/work/a', projectDirectory: '/work/a', sessionID: SESSION, turnID: `turn_${checkpointID}`, userMessageID: null, status: 'complete', before: null, after: null, contended: false, gapReason: null, createdAt: T0, updatedAt: T0 + 1000, ...over });
/**
 * Record files as the store loads them: in localeCompare order of their names (which code-unit order differs from),
 * each validated (an invalid one moved to quarantine at the start), a file of another name or kind skipped, a record
 * named by another key, two with one checkpoint id (the later file's record in the earlier one's place), and
 * createdAt values the sort compares by subtraction (numeric strings, ties, a non-finite difference).
 */
const listingFixture = (root) => {
  const dir = recordsDir(root);
  const rec = (key, over = {}, envelope = {}) => writeRecord(root, key, listRecord(key, over), { envelope });
  rec('ev_b', { createdAt: T0 + 5 });
  rec('ev_B', { createdAt: T0 + 5, userMessageID: 'msg_1' });
  rec('ev_a', { createdAt: T0 + 5, directory: '/work/b' });
  rec('ev-1', { createdAt: T0 + 1, directory: '/work/a ', userMessageID: 'msg_1' });
  rec('ev.1', { createdAt: T0 + 2, status: 'gap', gapReason: 'capture_failed' });
  rec('ev_1', { createdAt: `${T0 + 3}`, contended: true });
  rec('ev_inf1', { createdAt: 'Infinity' });
  rec('ev_inf2', { createdAt: '1e400' });
  rec('ev_list', { createdAt: [T0 + 4] });
  rec('ev_float', { createdAt: T0 + 0.5, updatedAt: -0 });
  rec('ev_capturing', { createdAt: T0 + 6, status: 'capturing_before' });
  rec('ev_after', { createdAt: T0 + 7, status: 'capturing_after', extra: 'not public', gapReason: { why: 1 } });
  rec('ev_sparse', { createdAt: T0 + 8, userMessageID: undefined, contended: undefined, updatedAt: undefined });
  rec('ev_other_session', { sessionID: 'ses_other' });
  rec('ev_trimmed', { sessionID: ` ${SESSION} ` });
  // Named by another key: loaded all the same.
  writeRecord(root, 'ev_named', listRecord('ev_named', { createdAt: T0 + 9 }), { envelope: { key: 'ev_other_key' } });
  // Two files, one checkpoint id: the later file's record, in the earlier one's place.
  writeRecord(root, 'ev_dup_1', listRecord('ev_dup', { createdAt: T0 + 10, turnID: 'first' }));
  // Its createdAt ties with ev_dup_1x's, which loads between the two files: the place it keeps decides their order.
  writeRecord(root, 'ev_dup_2', listRecord('ev_dup', { createdAt: T0 + 11, turnID: 'second' }));
  rec('ev_dup_1x', { createdAt: T0 + 11 });
  // Names whose localeCompare order (_ before - before .) is not their code-unit order (- before . before _), with
  // one createdAt: the load order decides their order in the listing.
  for (const key of ['ev_t-x', 'ev_t.x', 'ev_t_x']) rec(key, { createdAt: T0 + 12 });
  // Invalid: moved to quarantine at the start.
  rec('ev_bad_version', { version: 2 });
  rec('ev_bad_status', { status: 'done' });
  rec('ev_no_session', { sessionID: '  ' });
  rec('ev_envelope_version', {}, { version: 2 });
  rec('ev_envelope_key', {}, { key: 'bad key' });
  writeFile(path.join(dir, 'ev_not_json.json'), '{"version":1,');
  writeFile(path.join(dir, 'ev_array.json'), '[]');
  // Skipped: a name that is not a safe key, another extension, a folder, a symbolic link.
  writeFile(path.join(dir, 'bad key.json'), `${JSON.stringify({ version: 1, key: 'bad', record: listRecord('bad') })}\n`);
  writeFile(path.join(dir, 'ev_upper.JSON'), `${JSON.stringify({ version: 1, key: 'ev_upper', record: listRecord('ev_upper') })}\n`);
  writeFile(path.join(dir, 'notes.txt'), 'notes\n');
  fs.mkdirSync(path.join(dir, 'ev_folder.json'));
  // A link to a valid record of the session that no other file holds (outside the folder): skipped, never listed.
  writeFile(path.join(dir, '..', 'ev_linked_target.json'), `${JSON.stringify({ version: 1, key: 'ev_linked', record: listRecord('ev_linked', { createdAt: T0 + 13 }) })}\n`);
  fs.symlinkSync('ev_b.json', path.join(dir, 'ev_link.json'));
  fs.symlinkSync(path.join('..', 'ev_linked_target.json'), path.join(dir, 'ev_linked.json'));
};
export const LISTING = defineScenario({
  id: 'evidence.listing',
  group: 'evidence',
  description: 'the ledger loaded at the start (order, quarantine, skipped files, keys and duplicates) and listed by session, directory and user message',
  principals,
  fixture: (root) => listingFixture(root),
  steps: () => [
    step.exchange('turns', get(turns(SESSION))),
    step.exchange('turns-directory', get(turns(SESSION, '?directory=/work/a'))),
    step.exchange('turns-directory-trimmed', get(turns(SESSION, '?directory=%20/work/a%20'))),
    step.exchange('turns-directory-empty', get(turns(SESSION, '?directory='))),
    step.exchange('turns-directory-twice', get(turns(SESSION, '?directory=/work/a&directory=/work/b'))),
    step.exchange('turns-message', get(turns(SESSION, '?userMessageID=msg_1'))),
    step.exchange('turns-message-directory', get(turns(SESSION, '?userMessageID=msg_1&directory=/work/a'))),
    step.exchange('turns-other', get(turns('ses_other'))),
    step.exchange('turns-untrimmed', get(turns(`%20${SESSION}%20`))),
    step.exchange('turns-none', get(turns('ses_none'))),
  ],
  waivers: {},
});

// ------------------------------------------------------------------ the start: reconcile and prune
const pruneRecord = (checkpointID, repo, over = {}) => ({ ...completeRecord({ checkpointID, dir: repo, sessionID: 'ses_prune', turnID: `turn_${checkpointID}`, before: null, after: null }), ...over });
/**
 * What the start does to the ledger: records older than seven days and those beyond the newest 200 of a repository
 * (grouped by projectDirectory, else directory) are pruned (each capture's ref deleted with `git update-ref -d` in the
 * record's own directory, then its file); records still capturing are kept as they are (the session's state is
 * unknown). A restart prunes again (nothing left to prune).
 */
export const STARTUP = defineScenario({
  id: 'evidence.startup',
  group: 'evidence',
  description: 'the start reconciles the records still capturing and prunes old ones and those beyond 200 per repository, deleting their refs',
  principals,
  fixture(root, _values, { home }) {
    const repo = path.join(home, 'r');
    const ids = { sessionID: 'ses_prune', turnID: 'turn_old' };
    const { base, after } = turnRepository(repo, ids);
    const captures = (turnID) => ({ before: capture('before', repo, base, { sessionID: 'ses_prune', turnID }), after: capture('after', repo, after, { sessionID: 'ses_prune', turnID }) });
    setRef(repo, 'refs/devryan/evidence/ses_prune/turn_many/before', base.commit);
    setRef(repo, 'refs/devryan/evidence/ses_prune/turn_capturing/before', base.commit);
    // Old: pruned (both refs deleted).
    writeRecord(root, 'ev_old', pruneRecord('ev_old', repo, { ...captures('turn_old'), createdAt: T0 - 8 * DAY }));
    // Old and still capturing: pruned all the same.
    writeRecord(root, 'ev_old_capturing', pruneRecord('ev_old_capturing', repo, { status: 'capturing_before', createdAt: T0 - 9 * DAY }));
    // Still capturing: kept.
    writeRecord(root, 'ev_capturing', pruneRecord('ev_capturing', repo, { status: 'capturing_after', before: capture('before', repo, base, { sessionID: 'ses_prune', turnID: 'turn_capturing' }), createdAt: T0 }));
    // createdAt that is not a time: never at or after the cutoff, so pruned.
    writeRecord(root, 'ev_text_time', pruneRecord('ev_text_time', repo, { createdAt: 'yesterday' }));
    writeRecord(root, 'ev_no_time', pruneRecord('ev_no_time', repo, { createdAt: undefined }));
    writeRecord(root, 'ev_null_time', pruneRecord('ev_null_time', repo, { createdAt: null }));
    writeRecord(root, 'ev_future_text', pruneRecord('ev_future_text', repo, { createdAt: `${T0 + DAY}` }));
    // 201 records of one project whose directory is another (grouped by projectDirectory): the oldest is pruned, its ref
    // deleted in its own directory.
    for (let index = 0; index < 201; index += 1) {
      const id = `ev_many_${String(index).padStart(3, '0')}`;
      const first = index === 0;
      writeRecord(root, id, pruneRecord(id, path.join(home, 'elsewhere'), { projectDirectory: path.join(home, 'many'), createdAt: T0 + index, ...(first ? { directory: repo, before: capture('before', repo, base, { sessionID: 'ses_prune', turnID: 'turn_many' }) } : {}) }));
    }
    // Three of another repository (no projectDirectory: grouped by directory): none pruned.
    for (let index = 0; index < 3; index += 1) writeRecord(root, `ev_few_${index}`, pruneRecord(`ev_few_${index}`, path.join(home, 'few'), { projectDirectory: '', createdAt: T0 - index }));
  },
  steps: () => [
    step.exchange('turns', get(turns('ses_prune'))),
    step.restart('restart'),
    step.exchange('turns-after-restart', get(turns('ses_prune'))),
  ],
  waivers: {},
});

// ------------------------------------------------------------------ a checkpoint's diff
const MIB = 1024 * 1024;
const RENAMED = Array.from({ length: 20 }, (_, index) => `line ${index}\n`).join('');
/** The diff's command as the git runtime runs it (evidence-git.js diffFile). */
const patchOf = (dir, before, after, file) => execFileSync('git', ['diff', '--find-renames', '--binary', '--no-ext-diff', before, after, '--', file], { cwd: dir, env: { ...process.env, ...GIT_ENV }, maxBuffer: 64 * MIB });
/**
 * A repository with a turn whose after commit changes every kind of file: modified, added, deleted, renamed (with a
 * change), binary (changed and deleted), a file over 1 MiB, one under 1 MiB whose patch is over it, one whose patch is
 * exactly 1 MiB (the limit is exclusive), names with a space and a non-ASCII letter, a gitlink (a submodule commit the
 * repository lacks), and one file unchanged.
 */
export function diffRepository(dir) {
  initRepository(dir);
  const base = commit(dir, {
    'a.txt': 'one\ntwo\n', 'del.txt': 'gone\n', 'ren-src.txt': RENAMED, 'bin.dat': Buffer.from(Array.from({ length: 256 }, (_, index) => index)),
    'gone.bin': Buffer.from([0, 1, 2, 3, 0]), 'big.txt': 'small\n', 'sp ace.txt': 'space\n', 'ü.txt': 'umlaut\n', 'keep.txt': 'same\n',
    // A file of exactly 1 MiB on both sides, one line changed: its size is at the limit (not over), its patch small.
    'limit.txt': `a\n${'x\n'.repeat(MIB / 2 - 1)}`,
  });
  const files = (last) => ({
    'a.txt': 'one\nthree\n', 'del.txt': null, 'ren-src.txt': null, 'ren-dst.txt': `${RENAMED}line 20\n`, 'bin.dat': Buffer.from(Array.from({ length: 256 }, (_, index) => 255 - index)),
    'gone.bin': null, 'big.txt': 'y'.repeat(MIB + 1), 'c.txt': 'new\n', 'sp ace.txt': 'spaces\n', 'ü.txt': 'umlauts\n', 'over.txt': 'a\n'.repeat(400_000),
    'exact.txt': `${`${'e'.repeat(79)}\n`.repeat(12_900)}${'z'.repeat(last)}\n`, sub: { gitlink: '2'.repeat(40) },
    'limit.txt': `b\n${'x\n'.repeat(MIB / 2 - 1)}`,
  });
  // exact.txt's last line is sized so its patch is 1 MiB to the byte (the hunk header stays the same).
  let last = 100;
  let after = captureCommit(dir, base.commit, files(last));
  for (let attempt = 0; attempt < 6; attempt += 1) {
    const size = patchOf(dir, base.commit, after.commit, 'exact.txt').length;
    if (size === MIB) return { base, after };
    last += MIB - size;
    after = captureCommit(dir, base.commit, files(last));
  }
  throw new Error('evidence fixture: exact.txt\'s patch could not be made 1 MiB');
}
const DIFF_SESSION = 'ses_diff';
export const DIFF = defineScenario({
  id: 'evidence.diff',
  group: 'evidence',
  description: 'a checkpoint\'s diff: its summary, each kind of file as a patch or as metadata, incomplete and failing checkpoints, the file and checkpoint as given',
  principals,
  fixture(root, _values, { home }) {
    const repo = path.join(home, 'r');
    const { base, after } = diffRepository(repo);
    fs.writeFileSync(path.join(home, 'afile'), 'not a folder\n');
    const ids = (turnID) => ({ sessionID: DIFF_SESSION, turnID });
    const both = (turnID, dir = repo) => ({ before: capture('before', dir, base, ids(turnID)), after: capture('after', dir, after, ids(turnID)) });
    const record = (checkpointID, over = {}) => writeRecord(root, checkpointID, { ...completeRecord({ checkpointID, dir: repo, ...ids(`turn_${checkpointID}`), ...both(`turn_${checkpointID}`) }), ...over });
    record('ev_full', { contended: true, userMessageID: 'msg_full' });
    record('ev_same', { after: capture('after', repo, base, ids('turn_same')) });
    record('ev_gap', { status: 'gap', after: null, gapReason: 'before_capture_failed' });
    record('ev_gap_object', { status: 'gap', after: null, gapReason: { why: 1 } });
    record('ev_gap_zero', { status: 'gap', before: null, gapReason: 0 });
    // An empty list is truthy, and its text is empty: an error with no message (the route's own fallback answers).
    record('ev_gap_list', { status: 'gap', after: null, gapReason: [] });
    record('ev_capturing', { status: 'capturing_after', after: null });
    record('ev_no_commit', { after: { ...capture('after', repo, after, ids('turn_no_commit')), commit: '' } });
    record('ev_bad_commit', { after: { ...capture('after', repo, after, ids('turn_bad_commit')), commit: '1'.repeat(40) } });
    record('ev_no_repository', { directory: path.join(home, 'missing') });
    record('ev_not_folder', { directory: path.join(home, 'afile') });
  },
  steps: () => {
    const file = (name) => diff('ev_full', `?file=${q(name)}`);
    return [
      step.exchange('turns', get(turns(DIFF_SESSION))),
      step.exchange('summary', get(diff('ev_full'))),
      step.exchange('summary-same', get(diff('ev_same'))),
      step.exchange('summary-trimmed', get(diff('%20ev_full%09'))),
      step.exchange('unknown', get(diff('ev_unknown'))),
      step.exchange('gap', get(diff('ev_gap'))),
      step.exchange('gap-object', get(diff('ev_gap_object'))),
      step.exchange('gap-zero', get(diff('ev_gap_zero'))),
      step.exchange('gap-list', get(diff('ev_gap_list'))),
      step.exchange('capturing', get(diff('ev_capturing'))),
      step.exchange('no-commit', get(diff('ev_no_commit'))),
      step.exchange('bad-commit', get(diff('ev_bad_commit'))),
      step.exchange('no-repository', get(diff('ev_no_repository'))),
      step.exchange('not-folder', get(diff('ev_not_folder'))),
      step.exchange('file-modified', get(file('a.txt'))),
      step.exchange('file-added', get(file('c.txt'))),
      step.exchange('file-deleted', get(file('del.txt'))),
      step.exchange('file-renamed', get(file('ren-dst.txt'))),
      step.exchange('file-renamed-old-name', get(file('ren-src.txt'))),
      step.exchange('file-binary', get(file('bin.dat'))),
      step.exchange('file-binary-deleted', get(file('gone.bin'))),
      step.exchange('file-over-limit', get(file('big.txt'))),
      step.exchange('file-patch-over-limit', get(file('over.txt'))),
      step.exchange('file-patch-at-limit', get(file('exact.txt'))),
      step.exchange('file-size-at-limit', get(file('limit.txt'))),
      step.exchange('file-space', get(file('sp ace.txt'))),
      step.exchange('file-non-ascii', get(file('ü.txt'))),
      step.exchange('file-gitlink', get(file('sub'))),
      step.exchange('file-unchanged', get(file('keep.txt'))),
      step.exchange('file-unknown', get(file('zzz'))),
      step.exchange('file-trimmed', get(file(' a.txt\t'))),
      step.exchange('file-empty', get(diff('ev_full', '?file='))),
      step.exchange('file-twice', get(diff('ev_full', '?file=a.txt&file=c.txt'))),
      step.exchange('file-of-gap', get(diff('ev_gap', '?file=a.txt'))),
      step.exchange('file-of-bad-commit', get(diff('ev_bad_commit', '?file=a.txt'))),
    ];
  },
  waivers: {},
});

// ------------------------------------------------------------------ a project's records cleared
const CLEAR_SESSION = 'ses_clear';
/**
 * DELETE /api/evidence/project on records of the project (by projectDirectory, else directory): each capture's ref
 * deleted in the record's own repository (a ref outside refs/devryan/evidence/ refused without git, one with blanks
 * around it given to git as it is, a missing one: each failure ignored), then its file (named by its checkpoint id,
 * not by the file it was loaded from); a checkpoint id that is no safe key stops the clearing part way (500), the
 * records before it gone, those after it left for the next DELETE.
 */
export const CLEAR = defineScenario({
  id: 'evidence.clear',
  group: 'evidence',
  description: 'a project\'s records cleared: refs deleted in each record\'s repository, record files removed, a failure part way',
  principals,
  shared: (dir) => { turnRepository(path.join(dir, 'p'), { sessionID: CLEAR_SESSION, turnID: 'shared' }); },
  fixture(root, _values, { home, shared }) {
    const repo = path.join(home, 'r');
    const project = path.join(shared, 'p');
    const { base, after } = turnRepository(repo, { sessionID: CLEAR_SESSION, turnID: 'turn_1' });
    setRef(repo, `refs/devryan/evidence/${CLEAR_SESSION}/turn_5/before`, base.commit);
    setRef(repo, `refs/devryan/evidence/${CLEAR_SESSION}/turn_8/before`, base.commit);
    const ids = (turnID) => ({ sessionID: CLEAR_SESSION, turnID });
    const both = (turnID) => ({ before: capture('before', repo, base, ids(turnID)), after: capture('after', repo, after, ids(turnID)) });
    const record = (key, over = {}) => writeRecord(root, key, { ...completeRecord({ checkpointID: key, dir: repo, project, ...ids(`turn_${key.slice(-1)}`), ...both(`turn_${key.slice(-1)}`) }), ...over });
    record('ev_c1', { createdAt: T0 + 1 });
    record('ev_c2', { createdAt: T0 + 2 });
    record('ev_c3', { createdAt: T0 + 3, before: { ...capture('before', repo, base, ids('turn_3')), ref: 'refs/heads/main' }, after: { ...capture('after', repo, after, ids('turn_3')), ref: ` refs/devryan/evidence/${CLEAR_SESSION}/turn_1/after ` } });
    record('ev_c4', { createdAt: T0 + 4, checkpointID: 'bad key', before: null, after: null });
    record('ev_c5', { createdAt: T0 + 5, after: null });
    record('ev_c6', { createdAt: T0 + 6, checkpointID: 'ev_c6_named', before: null, after: null });
    record('ev_c7', { createdAt: T0 + 7, projectDirectory: '', directory: project, before: null, after: null });
    record('ev_c8', { createdAt: T0 + 8, projectDirectory: path.join(home, 'other') });
    record('ev_c9', { createdAt: T0 + 9, projectDirectory: `${project}/`, before: null, after: null });
  },
  steps: (_v, { shared }) => [
    step.exchange('turns', get(turns(CLEAR_SESSION))),
    step.exchange('clear', del(projectQuery(path.join(shared, 'p')))),
    step.exchange('turns-after-failure', get(turns(CLEAR_SESSION))),
    step.exchange('clear-again', del(projectQuery(path.join(shared, 'p')))),
    step.exchange('turns-after-clear', get(turns(CLEAR_SESSION))),
    step.exchange('clear-nothing', del(PROJECT, { directory: path.join(shared, 'p') })),
  ],
  waivers: {},
});

// ------------------------------------------------------------------ request forms
/**
 * The request forms of the census (coverage-census.mjs FORMS) on the five routes: spellings, percent escapes,
 * queries, conditionals, the body forms of the three project routes (they read the directory from the body when the
 * query has none), HEAD, the unauthenticated remote principal (the edge answers), and the methods no route registers.
 */
function formSteps(shared) {
  const steps = [];
  const add = (name, spec) => steps.push(step.exchange(name, spec));
  const dir = path.join(shared, 'e');
  const raw = (method, target, bytes, headers = JSON_TYPE, extra = {}) => ({ method, target, headers, body: rawBody(bytes), principal: 'local-admin', ...extra });
  const getBody = JSON.stringify({ directory: dir });
  const putBody = JSON.stringify({ directory: dir, enabled: true });
  const projectAnswer = (enabled) => JSON.stringify({ enabled, projectID: projectIdOf(dir), directory: dir });
  for (const [method, body] of [['GET', getBody], ['PUT', putBody], ['DELETE', getBody]]) {
    const m = method.toLowerCase();
    const send = (name, bytes, headers = JSON_TYPE, extra = {}) => add(`${m}-${name}`, raw(method, PROJECT, bytes, headers, extra));
    send('json', body);
    add(`${m}-trailing-slash`, raw(method, `${PROJECT}/`, body));
    add(`${m}-letter-case-api`, raw(method, '/api/Evidence/Project', body));
    add(`${m}-letter-case-all`, raw(method, '/API/EVIDENCE/PROJECT', body));
    add(`${m}-literal-encoded`, raw(method, '/api/evidence/proj%65ct', body, JSON_TYPE, { tail: true }));
    add(`${m}-empty-segment`, raw(method, '/api//evidence/project', body, JSON_TYPE, { tail: true }));
    send('malformed', '{"directory":', JSON_TYPE, { edge: true });
    send('array', `[${body}]`);
    send('primitive', '"text"', JSON_TYPE, { edge: true });
    send('wrong-type', JSON.stringify({ directory: 5, enabled: 1 }));
    send('duplicate-key', `{"directory":"/nowhere",${body.slice(1)}`);
    send('lone-surrogate', `${body.slice(0, -1)},"note":"\\ud800"}`);
    send('big-integer', `${body.slice(0, -1)},"n":17000000000000000000}`);
    send('not-utf8', Buffer.concat([Buffer.from(`${body.slice(0, -1)},"note":"`), Buffer.from([0xff, 0xfe]), Buffer.from('"}')]));
    send('bom', Buffer.concat([Buffer.from([0xef, 0xbb, 0xbf]), Buffer.from(body)]));
    send('empty', '');
    send('charset-utf8', body, [['Content-Type', 'application/json; charset=utf-8']]);
    send('charset-other', body, [['Content-Type', 'application/json; charset=latin1']], { edge: true });
    send('plus-json', body, [['Content-Type', 'application/merge-patch+json']]);
    send('text', body, [['Content-Type', 'text/plain']]);
    send('no-type', body, []);
    send('urlencoded', `directory=${q(dir)}&enabled=true`, [['Content-Type', 'application/x-www-form-urlencoded']]);
    for (const [encoding, pack] of [['gzip', zlib.gzipSync], ['deflate', zlib.deflateSync], ['br', zlib.brotliCompressSync]]) send(encoding, pack(Buffer.from(body)), [...JSON_TYPE, ['Content-Encoding', encoding]]);
    send('encoding-unknown', body, [...JSON_TYPE, ['Content-Encoding', 'compress']], { edge: true });
    if (method !== 'GET') send('if-none-match', body, [...JSON_TYPE, ['If-None-Match', '*']]);
    add(`${m}-remote`, raw(method, PROJECT, body, JSON_TYPE, remote));
  }
  // GET project: conditionals, HEAD.
  const answer = projectAnswer(true);
  add('get-project-etag', get(projectQuery(dir)));
  add('get-project-fresh', get(projectQuery(dir), { headers: [['If-None-Match', etagOf(answer)]] }));
  add('get-project-stale', get(projectQuery(dir), { headers: [['If-None-Match', 'W/"stale"']] }));
  add('get-project-no-cache', get(projectQuery(dir), { headers: [['If-None-Match', etagOf(answer)], ['Cache-Control', 'no-cache']] }));
  add('get-project-modified-since', get(projectQuery(dir), { headers: [['If-Modified-Since', 'Tue, 01 Jan 2030 00:00:00 GMT']] }));
  add('get-project-gzip', get(projectQuery(dir), { headers: [['Accept-Encoding', 'gzip']] }));
  add('head-project', { ...get(projectQuery(dir)), method: 'HEAD' });
  // Turns and diff: spellings, escapes, conditionals, HEAD, the remote principal.
  const sameAnswer = JSON.stringify({ checkpointID: 'ev_same', contended: false, files: [] });
  for (const [name, base, parameter, encodedParameter, fresh] of [
    ['turns', '/api/evidence/turns', 'ses_one', 'ses%5Fone', '[]'],
    ['diff', '/api/evidence/checkpoints', 'ev_same', 'ev%5Fsame', sameAnswer],
  ]) {
    const target = (value) => (name === 'turns' ? `${base}/${value}` : `${base}/${value}/diff`);
    const freshTarget = name === 'turns' ? target('ses_none') : target(parameter);
    add(`${name}-trailing-slash`, get(`${target(parameter)}/`));
    add(`${name}-letter-case`, get(name === 'turns' ? `/API/Evidence/TURNS/${parameter}` : `/api/Evidence/Checkpoints/${parameter}/DIFF`));
    add(`${name}-param-encoded`, get(target(encodedParameter)));
    add(`${name}-param-slash`, get(target('ses%2Fone')));
    add(`${name}-param-malformed`, get(target('%zz'), { edge: true }));
    add(`${name}-literal-encoded`, get(name === 'turns' ? `/api/evidence/turn%73/${parameter}` : `/api/evidence/checkpoints/${parameter}/dif%66`, { tail: true }));
    add(`${name}-empty-segment`, get(name === 'turns' ? `/api/evidence//turns/${parameter}` : `/api/evidence/checkpoints//${parameter}/diff`, { tail: true }));
    add(`${name}-malformed-body`, { ...get(target(parameter)), headers: JSON_TYPE, body: rawBody('{"x":'), edge: true });
    add(`${name}-json-body`, { ...get(target(parameter)), headers: JSON_TYPE, body: rawBody('{"file":"a.txt","directory":"/x"}') });
    add(`${name}-fresh`, get(freshTarget, { headers: [['If-None-Match', etagOf(fresh)]] }));
    add(`${name}-stale`, get(freshTarget, { headers: [['If-None-Match', 'W/"stale"']] }));
    add(`${name}-no-cache`, get(freshTarget, { headers: [['If-None-Match', etagOf(fresh)], ['Cache-Control', 'no-cache']] }));
    add(`${name}-modified-since`, get(freshTarget, { headers: [['If-Modified-Since', 'Tue, 01 Jan 2030 00:00:00 GMT']] }));
    add(`${name}-gzip`, get(target(parameter), { headers: [['Accept-Encoding', 'gzip']] }));
    add(`${name}-query`, get(`${target(parameter)}?x=1`));
    add(`head-${name}`, { ...get(target(parameter)), method: 'HEAD' });
    add(`${name}-remote`, get(target(parameter), remote));
  }
  // What the tail answers: methods no route registers.
  for (const [name, path_] of [['project', PROJECT], ['turns', '/api/evidence/turns/ses_one'], ['diff', '/api/evidence/checkpoints/ev_same/diff']]) {
    for (const method of ['OPTIONS', 'POST', 'PATCH']) add(`${method.toLowerCase()}-${name}`, { method, target: path_, headers: [], body: null, principal: 'local-admin', tail: true });
  }
  return steps;
}
const FORM_STEPS = formSteps('/shared');
export const REQUEST_FORMS = defineScenario({
  id: 'evidence.request-forms',
  group: 'evidence',
  description: 'every request form of the census on the five routes: spellings, percent escapes, queries, conditionals, the body forms of the project routes, HEAD, the remote principal and the methods no route registers',
  principals: { ...principals, 'remote-unauthenticated': PRINCIPALS['remote-unauthenticated'] },
  shared: (dir) => { turnRepository(path.join(dir, 'p')); initRepository(path.join(dir, 'e')); },
  fixture(root, _values, { home, shared }) {
    // The records' repository is the shared one (no step here deletes their project, so nothing writes to it): the
    // listing's `directory` is then the same on every arm, which a HEAD's etag (no body to label) needs.
    const repo = path.join(shared, 'p');
    const ids = { sessionID: 'ses_one', turnID: 'turn_one' };
    const base = { commit: git(repo, ['rev-parse', 'HEAD']), tree: git(repo, ['rev-parse', 'HEAD^{tree}']) };
    const after = { commit: git(repo, ['rev-parse', `refs/devryan/evidence/${ids.sessionID}/${ids.turnID}/after`]), tree: git(repo, ['rev-parse', `refs/devryan/evidence/${ids.sessionID}/${ids.turnID}/after^{tree}`]) };
    writeRecord(root, 'ev_one', completeRecord({ checkpointID: 'ev_one', dir: repo, project: path.join(shared, 'p'), ...ids, before: capture('before', repo, base, ids), after: capture('after', repo, after, ids) }));
    writeRecord(root, 'ev_same', completeRecord({ checkpointID: 'ev_same', dir: repo, project: path.join(shared, 'p'), sessionID: 'ses_same', turnID: 'turn_same', before: capture('before', repo, base, ids), after: capture('after', repo, base, ids) }));
    writeConfig(home, path.join(shared, 'e'), { evidenceCheckpoints: { enabled: true } });
  },
  steps: (_v, { shared }) => formSteps(shared),
  waivers: waiversOf(FORM_STEPS),
});

export const SCENARIOS = Object.freeze([PROBE, PROJECTS, CONFIG, CONFIG_LEGACY, LISTING, STARTUP, DIFF, CLEAR, REQUEST_FORMS]);

/** The census waivers (coverage-census.mjs): items of the group no scenario can exercise, each with why. */
const waive = (reason, ids) => Object.fromEntries(ids.map((id) => [id, { reason }]));
const RT = 'routes.js:registerEvidenceRoutes';
const W = 'runtime.js:createWebEvidenceRuntime';
const ROUTES = [['GET', PROJECT], ['PUT', PROJECT], ['DELETE', PROJECT], ['GET', '/api/evidence/turns/:sessionID'], ['GET', '/api/evidence/checkpoints/:checkpointID/diff']];
const LIFECYCLE = 'off the routes\' path: the ledger\'s transitions (begin, setBefore, settle, markGap), the turn lifecycle events, OpenCode\'s session.deleted and the drain at shutdown come from the server\'s other runtimes, never from a request; at the start the session runtime has seen no session, so the reconcile keeps every record still capturing as it is (evidence-composition.mjs)';
export const CENSUS_WAIVERS = Object.freeze({
  ...Object.fromEntries(['managed-admin', 'managed-developer'].flatMap((principalClass) => ROUTES.map(([method, route]) => [`principal ${principalClass} ${method} ${route}`, { reason: MANAGED_WAIVER.reason }]))),
  ...Object.fromEntries(['GET', 'PUT', 'DELETE'].map((method) => [`form body-over-limit ${method} ${PROJECT}`, { reason: 'not sent: the shared parser\'s limit on /api/evidence is 50 MiB, and a body over it on three arms at once holds about a gigabyte of recordings on a 16 GiB machine (BH10 memory budget, as for plans, image-assets and project-icons); the edge answers it before the group' }])),
  ...waive('unreachable in this composition: application.js always passes the evidence runtime it made', [
    `${RT}:then if (!runtime)`,
    `${RT}:throw new TypeError('evidence runtime is required')`,
  ]),
  ...waive('unreachable: listing never throws (the ledger is loaded at the start; filtering, sorting by subtraction, structuredClone of parsed JSON and the public form throw for no record the start keeps)', [
    `${RT}>GET /api/evidence/turns/:sessionID handler:catch catch (error)`,
  ]),
  ...waive('unreachable: requireDirectory gives only a non-empty directory, and the project cache\'s key is that directory resolved', [
    'runtime.js:resolvePrimaryRepository:reached \'\' (operand 2 of || chain directory || \'\')',
    `${W}>resolveProject:reached '' (operand 2 of || chain directory || '')`,
  ]),
  ...waive('unreachable: git rev-parse --git-common-dir always prints the common directory when it succeeds', [
    'runtime.js:resolvePrimaryRepository:reached \'\' (operand 2 of || chain stdout || \'\')',
  ]),
  ...waive('unreachable in this composition: application.js passes logger: console', [
    `${W}:reached console (operand 2 of ?? chain options.logger ?? console)`,
  ]),
  ...waive(LIFECYCLE, [
    `${W}>onTransition:function onTransition`,
    `${W}>onTransition:decides options.runtime (operand 1 of ?? chain options.runtime ?? 'web')`,
    `${W}>onTransition:reached 'web' (operand 2 of ?? chain options.runtime ?? 'web')`,
    `${W}>resolveProjectDirectory:function resolveProjectDirectory`,
    `${W}>isEnabled:function isEnabled`,
    `${W}>isEnabled:catch catch ()`,
    `${W}>resolveSessionState:then if (status === 'busy' || status === 'retry')`,
    `${W}>resolveSessionState:then if (status === 'idle' || status === 'cooldown')`,
    `${W}>resolveSessionState:decides status === 'busy' (operand 1 of || chain status === 'busy' || status === 'retry')`,
    `${W}>resolveSessionState:decides status === 'idle' (operand 1 of || chain status === 'idle' || status === 'cooldown')`,
    `${W}>onGap:function onGap`,
    `${W}>onGap:decides options.runtime (operand 1 of ?? chain options.runtime ?? 'web')`,
    `${W}>onGap:reached 'web' (operand 2 of ?? chain options.runtime ?? 'web')`,
    `${W}>onGap:decides input.reason (operand 1 of || chain input.reason || 'evidence_capture_failed')`,
    `${W}>onGap:reached 'evidence_capture_failed' (operand 2 of || chain input.reason || 'evidence_capture_failed')`,
    `${W}>processLifecycleEvent:function processLifecycleEvent`,
    `${W}>processOpenCodeEvent:function processOpenCodeEvent`,
    `${W}>processOpenCodeEvent:then if (payload?.type !== 'session.deleted')`,
    `${W}>processOpenCodeEvent:else if (payload?.type !== 'session.deleted') (no else)`,
    `${W}>processOpenCodeEvent:decides payload?.properties?.info?.id (operand 1 of ?? chain payload?.properties?.info?.id ?? payload?.propert…~39075312)`,
    `${W}>processOpenCodeEvent:decides payload?.properties?.sessionID (operand 2 of ?? chain payload?.properties?.info?.id ?? payload?.propert…~39075312)`,
    `${W}>processOpenCodeEvent:reached null (operand 3 of ?? chain payload?.properties?.info?.id ?? payload?.propert…~39075312)`,
    `${W}>processOpenCodeEvent:then if (typeof sessionID === 'string' && sessionID)`,
    `${W}>processOpenCodeEvent:else if (typeof sessionID === 'string' && sessionID) (no else)`,
    `${W}>processOpenCodeEvent:decides typeof sessionID === 'string' (operand 1 of && chain typeof sessionID === 'string' && sessionID)`,
    `${W}>processOpenCodeEvent:reached sessionID (operand 2 of && chain typeof sessionID === 'string' && sessionID)`,
    `${W}>getRecords:function getRecords`,
    `${W}>beginDrain:function beginDrain`,
    `${W}>drain:function drain`,
  ]),
});
export const CENSUS_ERRORS = Object.freeze([]);
