import { afterEach, expect, spyOn, test as bunTest } from 'bun:test';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { git } from './session-changes-git.js';
import { openChangeStore } from './session-changes-store.js';
import { changeKey, readLedgerStore } from '../test/ledger-store-reader.js';
import { prepareSessionExecution, removeExecutionSocketDirectory, sessionExecutionProfile } from './session-execution.js';
import { writableInputDirectories } from './execution-inputs.js';
import { cleanupRoots as closeLedgers, createLedger } from '../test/session-mutations-fixture.js';
import { javascriptLedger } from '../test/javascript-ledger.js';

const withoutSpawnLibrary = ({ DYLD_INSERT_LIBRARIES: _spawnLibrary, ...environment }) => environment;

// Gitignored directories are inputs: linked into views, never ingested, never
// published, and fenced from history replay. Dependencies stay read-only; on
// macOS ignored output folders are written through to the project.
const roots = [];
const test = (name, body) => bunTest(name, body, 120_000);
afterEach(async () => { await closeLedgers(); await Promise.all(roots.splice(0).map((root) => fs.rm(root, { recursive: true, force: true }))); });

async function fixture(_options = {}, { ledger = createLedger } = {}) {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-inputs-')); roots.push(root);
  const directory = path.join(root, 'project'), storage = path.join(root, 'private');
  await fs.mkdir(directory); await git(directory, ['init', '--quiet']);
  const diagnostics = [];
  const runtime = ledger({ directory: storage, onDiagnostic: (record) => diagnostics.push(record) });
  const put = async (name, text) => {
    await fs.mkdir(path.dirname(path.join(directory, name)), { recursive: true });
    await fs.writeFile(path.join(directory, name), text);
  };
  const begin = (sessionID, userMessageID, callID) => runtime.begin({ directory, sessionID, userMessageID,
    messageID: `${userMessageID}-assistant`, callID });
  const finish = async (lease) => {
    await fs.writeFile(path.join(path.dirname(lease.viewDirectory), 'termination.json'),
      JSON.stringify({ terminated: true, confined: true, cancelled: false, exitCode: 0 }), { flag: 'wx', mode: 0o600 });
    await runtime.claimLease({ directory, token: lease.token, kind: 'process' });
    return runtime.finish({ directory, token: lease.token });
  };
  const commit = async (...files) => {
    await git(directory, ['add', '-f', ...files]);
    await git(directory, ['-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid', 'commit', '-qm', 'fixture']);
  };
  const ledgerPaths = async () => {
    const ledger = path.join(storage, changeKey(await fs.realpath(directory)));
    const db = await readLedgerStore(ledger);
    const paths = [];
    for await (const { value } of db.entries('files')) if (value.published && !value.published.deleted) paths.push(value.published.path);
    return paths.sort();
  };
  return { runtime, root, directory, storage, diagnostics, put, begin, finish, commit, ledgerPaths,
    read: (name) => fs.readFile(path.join(directory, name), 'utf8') };
}
const kind = async (file) => {
  const stat = await fs.lstat(file).catch(() => null);
  return !stat ? 'missing' : stat.isSymbolicLink() ? 'link' : stat.isDirectory() ? 'directory' : 'file';
};

test('classification follows Git: ignored directories become inputs, ignored files and tracked content stay', async () => {
  const f = await fixture();
  await f.put('.gitignore', '*.tmp\nmixed/\nneg/*\n!neg/keep\nart/\n.env\nignored-link\n');
  await f.put('src/app.js', 'app');
  await f.put('allfiles/x.tmp', 'only ignored files, but the directory itself is not ignored');
  await f.put('mixed/tracked.txt', 'tracked'); await f.put('mixed/generated.txt', 'generated'); await f.put('mixed/sub/g', 'deep');
  await f.put('neg/keep/k', 'kept by negation'); await f.put('neg/drop/d', 'dropped');
  await f.put('art/sub/f', 'artifact');
  await f.put('deep/a/.gitignore', 'b/\n'); await f.put('deep/a/b/f', 'nested rule');
  await f.put('.env', 'SECRET=local');
  await f.put('f2/art', 'a file named like a directory-only pattern');
  await fs.symlink('art', path.join(f.directory, 'ignored-link'));
  await f.commit('.gitignore', 'mixed/tracked.txt', 'deep/a/.gitignore', 'src/app.js');

  const lease = await f.begin('s', 'p', 'c');
  expect(lease.inputs).toEqual(['art', 'deep/a/b', 'mixed/sub', 'neg/drop']);
  const view = (name) => path.join(lease.viewDirectory, name);
  for (const input of lease.inputs) expect(await kind(view(input))).toBe('link');
  for (const file of ['allfiles/x.tmp', 'mixed/tracked.txt', 'mixed/generated.txt', 'neg/keep/k', '.env', 'f2/art', 'src/app.js']) {
    expect(await kind(view(file))).toBe('file');
  }
  expect(await kind(view('ignored-link'))).toBe('link');
  expect(await fs.readFile(view('.env'), 'utf8')).toBe('SECRET=local');
  expect(await fs.readFile(view('art/sub/f'), 'utf8')).toBe('artifact');
  const ledger = await f.ledgerPaths();
  expect(ledger).toContain('.env'); expect(ledger).toContain('allfiles/x.tmp'); expect(ledger).toContain('ignored-link');
  expect(ledger.filter((file) => ['art/', 'deep/a/b/', 'mixed/sub/', 'neg/drop/'].some((input) => file.startsWith(input)))).toEqual([]);
  await f.finish(lease);
});

test('records ingested before a directory became ignored are not observed, published, or replayed by Revert', async () => {
  const f = await fixture();
  await f.put('gen/out.txt', 'v0'); await f.put('keep.txt', 'k0');
  const first = await f.begin('a', 'pa', 'ca');
  await fs.writeFile(path.join(first.viewDirectory, 'gen/out.txt'), 'agent');
  await fs.writeFile(path.join(first.viewDirectory, 'keep.txt'), 'agent-keep');
  await f.finish(first);
  expect(await f.read('gen/out.txt')).toBe('agent');

  // The directory becomes ignored, then the user edits it outside any call.
  await f.put('.gitignore', 'gen/\n');
  await f.put('gen/out.txt', 'user edit');
  const second = await f.begin('b', 'pb', 'cb');
  expect(second.inputs).toEqual(['gen']);
  expect(await kind(path.join(second.viewDirectory, 'gen'))).toBe('link');
  await fs.writeFile(path.join(second.viewDirectory, 'other.txt'), 'by b');
  expect((await f.finish(second)).files).toEqual([{ path: 'other.txt', status: 'added' }]);

  const tx = await f.runtime.prepareRevert({ directory: f.directory, sessionID: 'a', messageID: 'pa' });
  const result = await f.runtime.settleRevert({ directory: f.directory, transactionID: tx.id, commit: true });
  expect(result.conflicts).toEqual([{ path: 'gen/out.txt', code: 'ignored_input' }]);
  expect(result.outcome).toBe('partial');
  expect(await f.read('gen/out.txt')).toBe('user edit');
  expect(await f.read('keep.txt')).toBe('k0');
});

test('an input the call replaced in its view is never published and is reported', async () => {
  const f = await fixture();
  await f.put('.gitignore', 'cache/\n'); await f.put('cache/seed', 'seed'); await f.put('a.txt', 'a');
  const lease = await f.begin('s', 'p', 'c');
  expect(lease.inputs).toEqual(['cache']);
  await fs.rm(path.join(lease.viewDirectory, 'cache'));
  await fs.mkdir(path.join(lease.viewDirectory, 'cache'));
  await fs.writeFile(path.join(lease.viewDirectory, 'cache', 'out'), 'build output');
  await fs.writeFile(path.join(lease.viewDirectory, 'a.txt'), 'changed');
  const result = await f.finish(lease);
  expect(result.files).toEqual([{ path: 'a.txt', status: 'modified' }]);
  expect(result.ignoredInputs).toEqual(['cache']);
  expect(await kind(path.join(f.directory, 'cache', 'out'))).toBe('missing');
  expect(await f.read('cache/seed')).toBe('seed');
});

const moduleFixture = async () => {
  const f = await fixture();
  await f.put('.gitignore', 'node_modules/\n'); await f.put('a.txt', 'a');
  await f.put('node_modules/pkg/index.js', 'dependency'); await f.put('node_modules/.bin/tool', 'tool');
  await f.put('node_modules/.vite/deps/old.js', 'project cache');
  return f;
};

const overlayOf = async (f) => {
  const ledger = path.join(f.storage, changeKey(await fs.realpath(f.directory)));
  return { ledger, overlays: path.join(ledger, 'module-overlays'), caches: path.join(ledger, 'context-cache', 'module-caches') };
};

bunTest.skipIf(process.platform === 'win32')('a view node_modules links to a host overlay whose tool caches live in the execution cache', async () => {
  const f = await moduleFixture();
  const lease = await f.begin('s', 'p', 'c');
  expect(lease.inputs).toEqual(['node_modules']);
  const modules = path.join(lease.viewDirectory, 'node_modules');
  expect(await kind(modules)).toBe('link');
  const { ledger, caches } = await overlayOf(f);
  const overlay = await fs.readlink(modules);
  expect(path.relative(path.join(ledger, 'module-overlays'), overlay)).toMatch(/^[0-9a-f]{16}$/);
  expect(await fs.readFile(path.join(modules, 'pkg', 'index.js'), 'utf8')).toBe('dependency');
  expect(await fs.realpath(path.join(modules, 'pkg'))).toBe(await fs.realpath(path.join(f.directory, 'node_modules', 'pkg')));
  expect(await fs.realpath(path.join(modules, '.bin'))).toBe(await fs.realpath(path.join(f.directory, 'node_modules', '.bin')));
  for (const cache of ['.vite', '.vite-temp', '.cache']) {
    expect(await fs.realpath(path.join(modules, cache))).toBe(await fs.realpath(path.join(caches, path.basename(overlay), cache)));
  }
  expect(await fs.readdir(path.join(modules, '.vite'))).toEqual([]);
  await fs.writeFile(path.join(modules, '.vite', 'x'), 'shared cache');
  const result = await f.finish(lease);
  expect(result.files).toEqual([]);
  expect(result.ignoredInputs).toBeFalsy();
  expect(await fs.readdir(path.join(f.directory, 'node_modules', '.vite'))).toEqual(['deps']);
  // The overlay follows installs and removals between calls; caches persist.
  await f.put('node_modules/added/index.js', 'added'); await fs.rm(path.join(f.directory, 'node_modules', 'pkg'), { recursive: true });
  const next = await f.begin('s', 'p2', 'c2');
  const nextModules = path.join(next.viewDirectory, 'node_modules');
  expect(await fs.readFile(path.join(nextModules, 'added', 'index.js'), 'utf8')).toBe('added');
  expect(await kind(path.join(nextModules, 'pkg'))).toBe('missing');
  expect(await fs.readFile(path.join(nextModules, '.vite', 'x'), 'utf8')).toBe('shared cache');
  await f.finish(next);
}, 120_000);

bunTest.skipIf(process.platform !== 'darwin')('confined tool caches are writable while dependencies and the overlay stay read-only', async () => {
  const f = await moduleFixture();
  const lease = await f.begin('s', 'p', 'c');
  const viewDirectory = await fs.realpath(lease.viewDirectory);
  const scratchDirectory = path.join(path.dirname(viewDirectory), 'scratch'); await fs.mkdir(scratchDirectory, { recursive: true });
  const auxiliaryDirectory = await fs.realpath(lease.auxiliaryDirectory);
  const profile = sessionExecutionProfile({ viewDirectory, scratchDirectory, auxiliaryDirectory });
  const run = (script) => spawnSync('/usr/bin/sandbox-exec', ['-p', profile, '/bin/sh', '-c', script], { cwd: viewDirectory, encoding: 'utf8' });
  const cacheWrite = run('mkdir -p node_modules/.vite/deps && echo x > node_modules/.vite/deps/new.js && echo y > node_modules/.vite-temp/config.mjs && rm node_modules/.vite/deps/new.js');
  expect(cacheWrite.stderr).toBe('');
  expect(cacheWrite.status).toBe(0);
  expect(run('echo changed > node_modules/pkg/index.js').status).not.toBe(0);
  expect(run('echo planted > node_modules/planted').status).not.toBe(0);
  expect(run('rm node_modules/pkg').status).not.toBe(0);
  expect(await f.read('node_modules/pkg/index.js')).toBe('dependency');
  expect(await fs.readdir(path.join(f.directory, 'node_modules', '.vite', 'deps'))).toEqual(['old.js']);
  expect(await kind(path.join(f.directory, 'node_modules', '.vite-temp'))).toBe('missing');
  expect((await f.finish(lease)).ignoredInputs).toBeFalsy();
}, 120_000);

bunTest.skipIf(process.platform === 'win32')('the overlay kill switch restores the direct dependency link', async () => {
  const f = await moduleFixture();
  process.env.DEVRYAN_MODULE_CACHE_OVERLAY = '0';
  try {
    const lease = await f.begin('s', 'p', 'c');
    expect(await fs.readlink(path.join(lease.viewDirectory, 'node_modules'))).toBe(path.join(lease.projectDirectory, 'node_modules'));
    await f.finish(lease);
  } finally { delete process.env.DEVRYAN_MODULE_CACHE_OVERLAY; }
  expect(await kind((await overlayOf(f)).overlays)).toBe('missing');
}, 120_000);

test('a lease prepared before inputs were persisted keeps the name-only rule', async () => {
  const f = await fixture();
  await f.put('node_modules/pkg/index.js', 'dependency'); await f.put('a.txt', 'a');
  const lease = await f.begin('s', 'p', 'c');
  const ledger = path.join(f.storage, changeKey(await fs.realpath(f.directory)));
  const db = await openChangeStore(ledger, path.join(ledger, 'git'));
  const leaseKey = `leases/${changeKey(lease.token)}.json`, stored = await db.get(leaseKey);
  delete stored.inputs; db.set(leaseKey, stored); await db.commit();
  await fs.writeFile(path.join(lease.viewDirectory, 'a.txt'), 'changed');
  expect((await f.finish(lease)).files).toEqual([{ path: 'a.txt', status: 'modified' }]);
  expect(await f.read('node_modules/pkg/index.js')).toBe('dependency');
});

bunTest.skipIf(process.platform !== 'darwin')('the kill switch keeps every input link read-only and view writes allowed', async () => {
  const f = await fixture();
  await f.put('.gitignore', 'cache/\n.env\n'); await f.put('cache/seed', 'seed'); await f.put('.env', 'SECRET=1');
  const lease = await f.begin('s', 'p', 'c');
  process.env.DEVRYAN_IGNORED_WRITE_THROUGH = '0';
  let prepared;
  try { prepared = await prepareSessionExecution({ launcher: path.join(f.root, 'launcher'), lease }); }
  finally { delete process.env.DEVRYAN_IGNORED_WRITE_THROUGH; await removeExecutionSocketDirectory(lease); }
  const viewDirectory = await fs.realpath(lease.viewDirectory);
  const run = (script) => spawnSync('/usr/bin/sandbox-exec', ['-f', prepared.profile, '/bin/sh', '-c', script], { cwd: viewDirectory, encoding: 'utf8' });
  expect(run('echo denied > cache/new').status).not.toBe(0);
  expect(run('echo denied > cache/seed').status).not.toBe(0);
  expect(await kind(path.join(f.directory, 'cache', 'new'))).toBe('missing');
  expect(await f.read('cache/seed')).toBe('seed');
  const readable = run('cat .env && cat cache/seed && echo ok > view-write');
  expect(readable.status).toBe(0);
  expect(readable.stdout).toBe('SECRET=1seed');
  expect(await fs.readFile(path.join(viewDirectory, 'view-write'), 'utf8')).toBe('ok\n');
}, 120_000);

bunTest.skipIf(process.platform !== 'darwin')('confined calls write through ignored output folders while dependencies, hooks and escapes stay read-only', async () => {
  const f = await fixture();
  const outside = path.join(f.root, 'outside'); await fs.mkdir(outside);
  await f.put('.gitignore', '.artifacts/\ncache/\n.husky/_/\nvendor/\nnode_modules/\n');
  await f.put('.artifacts/vite-cache/deps/old.js', 'stale optimizer output'); await f.put('cache/seed', 'seed');
  await f.put('.husky/pre-commit', 'tracked hook'); await f.put('.husky/_/husky.sh', 'hook runtime');
  await f.put('vendor/lib/a.php', 'vendored'); await f.put('node_modules/pkg/index.js', 'dependency'); await f.put('a.txt', 'a');
  await f.commit('.gitignore', '.husky/pre-commit', 'a.txt');
  await fs.symlink(outside, path.join(f.directory, '.artifacts', 'escape'));
  const lease = await f.begin('s', 'p', 'c');
  expect([...lease.inputs].sort()).toEqual(['.artifacts', '.husky/_', 'cache', 'node_modules', 'vendor']);
  let prepared;
  try { prepared = await prepareSessionExecution({ launcher: path.join(f.root, 'launcher'), lease }); }
  finally { await removeExecutionSocketDirectory(lease); }
  const viewDirectory = await fs.realpath(lease.viewDirectory);
  const run = (script) => spawnSync('/usr/bin/sandbox-exec', ['-f', prepared.profile, '/bin/sh', '-c', script],
    // The fixture launcher has no spawn library beside it. With SIP off (GitHub macOS runners)
    // dyld would honour DYLD_INSERT_LIBRARIES for /bin/sh; this test covers the sandbox rules only.
    { cwd: viewDirectory, encoding: 'utf8', env: { PATH: process.env.PATH, ...withoutSpawnLibrary(prepared.environment) } });
  // The incident: Vite re-optimizing a cacheDir under .artifacts, and a log beside it.
  const outputs = run('rm .artifacts/vite-cache/deps/old.js && echo new > .artifacts/vite-cache/deps/new.js && echo log > .artifacts/run.log && echo x > cache/new');
  expect(outputs.stderr).toBe('');
  expect(outputs.status).toBe(0);
  expect(await f.read('.artifacts/run.log')).toBe('log\n');
  expect(await fs.readdir(path.join(f.directory, '.artifacts', 'vite-cache', 'deps'))).toEqual(['new.js']);
  expect(await f.read('cache/new')).toBe('x\n');
  const durable = run('echo kept > "$DEVRYAN_SESSION_TMP/server.log"');
  expect(durable.status).toBe(0);
  expect(await fs.readFile(path.join(prepared.environment.DEVRYAN_SESSION_TMP, 'server.log'), 'utf8')).toBe('kept\n');
  const scratch = run('set -eu; test "$PWD" != "$DEVRYAN_SESSION_TMP"; out=$(mktemp -d "$TMPDIR/visual.XXXXXX"); echo ready > "$out/server.log"; test -s "$out/server.log"');
  expect(scratch.status).toBe(0);
  expect(scratch.stderr).toBe('');
  const failedSetup = run('set -eu; out=$(mktemp -d /private/tmp/devryan-denied.XXXXXX); echo polled > "$DEVRYAN_SESSION_TMP/readiness-polled"');
  expect(failedSetup.status).not.toBe(0);
  expect(await kind(path.join(prepared.environment.DEVRYAN_SESSION_TMP, 'readiness-polled'))).toBe('missing');
  const escapedView = run(`cd ${JSON.stringify(f.directory)} && echo denied > a.txt`);
  expect(escapedView.status).not.toBe(0);
  for (const script of ['echo x > /private/tmp/devryan-write-through-probe', 'echo x > .husky/_/husky.sh', 'echo x > vendor/lib/a.php', 'echo x > node_modules/pkg/index.js',
    'echo x > .artifacts/escape/planted', `echo x > ${JSON.stringify(path.join(f.directory, 'a.txt'))}`]) {
    expect(run(script).status).not.toBe(0);
  }
  expect(await f.read('.husky/_/husky.sh')).toBe('hook runtime');
  expect(await f.read('vendor/lib/a.php')).toBe('vendored');
  expect(await f.read('node_modules/pkg/index.js')).toBe('dependency');
  expect(await fs.readdir(outside)).toEqual([]);
  const result = await f.finish(lease);
  expect(result.files).toEqual([]);
  expect(result.ignoredInputs).toBeFalsy();
  expect((await f.ledgerPaths()).filter((file) => file.startsWith('.artifacts') || file.startsWith('cache'))).toEqual([]);
}, 120_000);

test('write-through grants only resolved output folders inside the project, outside the ledger', async () => {
  const f = await fixture();
  for (const name of ['.artifacts/a', 'apps/web/dist/a', 'coverage/a', 'node_modules/a', 'vendor/a', 'venv/a', '.opencode/a',
    '.husky/_/a', '.github/a', '.cache/a', 'dist/node_modules/a', 'ledger/a']) await f.put(name, 'x');
  await fs.symlink(path.join(f.directory, 'node_modules'), path.join(f.directory, 'alias'));
  const project = await fs.realpath(f.directory);
  const inputs = ['.artifacts', 'apps/web/dist', 'coverage', 'node_modules', 'vendor', 'venv', '.opencode', '.husky/_', '.github',
    '.cache', 'dist/node_modules', 'alias', 'ledger', 'missing', '../outside', '/abs'];
  const granted = await writableInputDirectories({ inputs, projectDirectory: f.directory, protectedDirectories: [path.join(f.directory, 'ledger')] });
  expect(granted.map((directory) => path.relative(project, directory))).toEqual(['.artifacts', 'apps/web/dist', 'coverage', '.cache']);
  process.env.DEVRYAN_IGNORED_WRITE_THROUGH = '0';
  try { expect(await writableInputDirectories({ inputs, projectDirectory: f.directory })).toEqual([]); }
  finally { delete process.env.DEVRYAN_IGNORED_WRITE_THROUGH; }
});

test('an ignored folder a call creates in its view is published like any output', async () => {
  const f = await fixture();
  await f.put('.gitignore', 'coverage/\n'); await f.put('a.txt', 'a');
  const lease = await f.begin('s', 'p', 'c');
  expect(lease.inputs).toEqual([]);
  await fs.mkdir(path.join(lease.viewDirectory, 'coverage'));
  await fs.writeFile(path.join(lease.viewDirectory, 'coverage', 'report.txt'), 'covered');
  const result = await f.finish(lease);
  expect(result.files).toEqual([{ path: 'coverage/report.txt', status: 'added' }]);
  expect(await f.read('coverage/report.txt')).toBe('covered');
});

test('a real call never settles for a dirty warm pass that started after its reservation', async () => {
  // X2c blocker (in-process fault injection: fs.lstat): the JavaScript ledger, test/javascript-ledger.js.
  const f = await fixture({}, { ledger: javascriptLedger });
  await f.put('hot', 'original'); await f.put('stable', 'stable');
  const target = await fs.realpath(path.join(f.directory, 'hot'));
  const lease = await f.runtime.reserve({ directory: f.directory, sessionID: 's', userMessageID: 'p', messageID: 'p-assistant', callID: 'c' });
  // Change the file after the warm pass inspected it, at its install re-check,
  // so the reserved call starts preparing while that dirty advisory pass is
  // still in flight. Foreground preparation supersedes it and observes anew.
  const original = fs.lstat.bind(fs); let inspected = false, preparing = null;
  const changing = spyOn(fs, 'lstat').mockImplementation(async (file, options) => {
    if (file === target && !preparing) {
      if (new Error().stack.includes('inspectMutationFile')) inspected = true;
      else if (inspected) {
        await fs.writeFile(target, 'changed during warm'); preparing = f.runtime.prepare(lease);
        void preparing.catch(() => {}); // Drained below, including after a warm/assertion failure.
      }
    }
    return original(file, options);
  });
  try {
    expect(await f.runtime.warm({ directory: f.directory })).toEqual({ skipped: 'foreground' });
    expect(preparing).not.toBeNull();
    const ready = await preparing;
    expect(await fs.readFile(path.join(ready.viewDirectory, 'hot'), 'utf8')).toBe('changed during warm');
    expect(await fs.readFile(path.join(ready.viewDirectory, 'stable'), 'utf8')).toBe('stable');
    expect(await f.runtime.warm({ directory: f.directory })).toEqual({ skipped: 'already-built' });
  } finally {
    changing.mockRestore();
    await Promise.allSettled([preparing]);
  }
});

test('warm enforces the eligible file budget, the byte budget, and skips without a listing', async () => {
  const counted = await fixture();
  await counted.put('.gitignore', '*.log\n');
  for (let index = 0; index < 3; index += 1) await counted.put(`src/${index}.js`, 'x');
  for (let index = 0; index < 6; index += 1) await counted.put(`logs/${index}.log`, 'ignored standalone file');
  // The cheap listing sees 4 files; the eligible set (ignored files included) is 10.
  expect(await counted.runtime.warm({ directory: counted.directory, maxFiles: 5 })).toEqual({ skipped: 'too-large' });
  // An early walk cutoff does not certify a completed pass; a larger budget retries.
  expect(await counted.runtime.warm({ directory: counted.directory })).toMatchObject({ built: true });
  expect(await counted.ledgerPaths()).toEqual(['.gitignore',
    ...Array.from({ length: 6 }, (_, index) => `logs/${index}.log`),
    ...Array.from({ length: 3 }, (_, index) => `src/${index}.js`)].sort());
  expect(await counted.runtime.warm({ directory: counted.directory })).toEqual({ skipped: 'already-built' });

  const heavy = await fixture();
  for (let index = 0; index < 4; index += 1) await heavy.put(`blob${index}.txt`, 'y'.repeat(4096));
  expect(await heavy.runtime.warm({ directory: heavy.directory, maxBytes: 1024 })).toEqual({ skipped: 'too-large' });

  const broken = await fixture();
  await broken.put('a.txt', 'a');
  await fs.writeFile(path.join(broken.directory, '.git', 'index'), 'not an index');
  expect(await broken.runtime.warm({ directory: broken.directory })).toEqual({ skipped: 'listing-unavailable' });
});

test('selected-project refresh updates an existing ledger within budget and cannot authorize a later call', async () => {
  const f = await fixture();
  await f.put('hot', 'original');
  expect(await f.runtime.warm({directory: f.directory})).toMatchObject({built: true});
  await f.put('hot', 'refreshed');
  await f.put('new', 'new');
  expect(await f.runtime.warm({directory: f.directory, refresh: true, maxFiles: 1})).toEqual({skipped: 'too-large'});
  expect(await f.runtime.warm({directory: f.directory, refresh: true})).toMatchObject({built: true});
  expect(await f.ledgerPaths()).toEqual(['hot', 'new']);
  await f.put('hot', 'changed after refresh');
  const lease = await f.begin('s', 'p', 'c');
  expect(await fs.readFile(path.join(lease.viewDirectory, 'hot'), 'utf8')).toBe('changed after refresh');
  await expect(f.runtime.warm({directory: f.directory, refresh: 'yes'})).rejects.toMatchObject({code: 'invalid_warm_request'});
});

test('a real call falls back to the complete walk when classification fails, and reports it', async () => {
  const f = await fixture();
  await f.put('.gitignore', 'cache/\n'); await f.put('cache/seed', 'seed'); await f.put('a.txt', 'a');
  await fs.writeFile(path.join(f.directory, '.git', 'index'), 'not an index');
  const lease = await f.begin('s', 'p', 'c');
  expect(lease.inputs).toEqual([]);
  expect(await kind(path.join(lease.viewDirectory, 'cache', 'seed'))).toBe('file');
  expect(f.diagnostics).toContainEqual({ phase: 'ledger_inputs', state: 'failed', code: 'capture_git_failed' });
});

test('replacing an input directory with a file (and back) between calls follows the working tree', async () => {
  const f = await fixture();
  await f.put('.gitignore', 'out\n'); await f.put('out/a', 'dir');
  const first = await f.begin('s', 'p1', 'c1');
  expect(first.inputs).toEqual(['out']);
  await f.finish(first);
  await fs.rm(path.join(f.directory, 'out'), { recursive: true }); await f.put('out', 'now an ignored file');
  const second = await f.begin('s', 'p2', 'c2');
  expect(second.inputs).toEqual([]);
  expect(await fs.readFile(path.join(second.viewDirectory, 'out'), 'utf8')).toBe('now an ignored file');
  await f.finish(second);
  await fs.rm(path.join(f.directory, 'out')); await f.put('out/b', 'dir again');
  const third = await f.begin('s', 'p3', 'c3');
  expect(third.inputs).toEqual(['out']);
  expect(await kind(path.join(third.viewDirectory, 'out'))).toBe('link');
  expect(await f.ledgerPaths()).not.toContain('out/b');
});

test('a project that ignores .artifacts gets it created before classification, so each call writes evidence through it', async () => {
  if (process.platform !== 'darwin') return; // Write-through exists only in the macOS profile.
  const f = await fixture();
  await f.put('.gitignore', '.artifacts/\n'); await f.put('a.txt', 'a');
  const lease = await f.begin('ses_a', 'p1', 'call_1');
  expect(lease.inputs).toContain('.artifacts');
  expect(await kind(path.join(f.directory, '.artifacts'))).toBe('directory');
  expect(await kind(path.join(lease.viewDirectory, '.artifacts'))).toBe('link');
  const prepare = async (scope) => {
    const prepared = await prepareSessionExecution({ launcher: path.join(f.root, 'launcher'), lease: { ...lease, scope: { ...lease.scope, ...scope } } });
    await removeExecutionSocketDirectory(lease, prepared.socketDirectory).catch(() => {});
    return prepared;
  };
  const project = await fs.realpath(f.directory);
  const first = await prepare({}), second = await prepare({ callID: 'call_2' });
  expect(first.environment.DEVRYAN_ARTIFACT_DIR).toBe(path.join(project, '.artifacts', 'devryan', 'ses_a', 'call_1'));
  expect(second.environment.DEVRYAN_ARTIFACT_DIR).toBe(path.join(project, '.artifacts', 'devryan', 'ses_a', 'call_2'));
  expect(first.artifactDirectory).toBe(first.environment.DEVRYAN_ARTIFACT_DIR);
  expect(await kind(first.artifactDirectory)).toBe('directory');
  // Evidence lands in the project, byte for byte, and nothing is published from it.
  await fs.writeFile(path.join(first.artifactDirectory, 'report.txt'), 'evidence');
  expect((await f.finish(lease)).files ?? []).toEqual([]);
  expect(await f.read('.artifacts/devryan/ses_a/call_1/report.txt')).toBe('evidence');
  // A link the agent planted inside .artifacts is never followed by the host.
  const outside = path.join(f.root, 'outside'); await fs.mkdir(outside);
  await fs.rm(path.join(project, '.artifacts', 'devryan'), { recursive: true });
  await fs.symlink(outside, path.join(project, '.artifacts', 'devryan'));
  expect((await prepare({ callID: 'call_3' })).environment.DEVRYAN_ARTIFACT_DIR).toBeUndefined();
  expect(await fs.readdir(outside)).toEqual([]);
});

test('a project that does not ignore .artifacts, or the kill switch, gets no artifact folder', async () => {
  if (process.platform !== 'darwin') return;
  const f = await fixture(); await f.put('a.txt', 'a');
  const lease = await f.begin('ses_a', 'p1', 'call_1');
  expect(lease.inputs ?? []).not.toContain('.artifacts');
  expect(await kind(path.join(f.directory, '.artifacts'))).toBe('missing');
  const previous = process.env.DEVRYAN_ARTIFACT_DIR;
  process.env.DEVRYAN_ARTIFACT_DIR = '0';
  try {
    const g = await fixture(); await g.put('.gitignore', '.artifacts/\n'); await g.put('a.txt', 'a');
    await g.begin('ses_a', 'p1', 'call_1');
    expect(await kind(path.join(g.directory, '.artifacts'))).toBe('missing');
  } finally { if (previous === undefined) delete process.env.DEVRYAN_ARTIFACT_DIR; else process.env.DEVRYAN_ARTIFACT_DIR = previous; }
});
