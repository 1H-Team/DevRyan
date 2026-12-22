// Self-test of the ledger dual-run harness: one small recording of a confined
// edit through the product host, replayed against the product's ledger worker
// (no difference allowed) and against two copies with one planted difference
// each (a stored record's JSON key order; file stamps cut to microseconds),
// each of which must be reported by the check that names it; plus the
// identifier protocol's site table and the comparer's strictness on values it
// used to let through; and the segment replay (dual-run-segments.mjs): its
// derived steps, a JavaScript implementation after the cut (no difference),
// one that answers a read-only call differently (reported) and one that
// refuses a read-only call as not ported (not judged, never passed). The full run is
// `node scripts/ledger-dual-run/dual-run-harness.mjs` (docs/TESTING.md).
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import fs from 'node:fs/promises';
import path from 'node:path';
import { test } from 'node:test';
import { createRequire } from 'node:module';
import { compareTraces, createDifferences, createMasker, lockProblems, textDifference } from './dual-run-compare.mjs';
import { createWorkspace, dualRun } from './dual-run.mjs';
import { createIdentityMap } from './dual-run-identity.mjs';
import { MUTANTS, buildMutant, catching } from './dual-run-mutants.mjs';
import { applyFileStep, referenceLib, removedHold } from './dual-run-runner.mjs';
import { scenarioNamed } from './dual-run-scenarios.mjs';
import { PORTED_METHODS, gitCommands, segmentPlan, segmentReplay } from './dual-run-segments.mjs';
import { SESSION_MUTATION_METHODS } from '../../packages/harness-runtime/lib/session-mutation-host.js';

const { siteOf } = createRequire(import.meta.url)('./dual-run-ids.cjs');

test('every random identifier the ledger draws has a protocol site name', () => {
  for (const file of ['session-mutations.js', 'session-mutation-files.js', 'session-changes-store.js', 'session-changes-trees.js', 'session-changes-snapshot.js', 'atomic-file.js']) {
    const lines = readFileSync(path.join(referenceLib(), file), 'utf8').split('\n');
    lines.forEach((text, index) => {
      if (!/randomUUID\(/.test(text) || /^import /.test(text)) return;
      assert.ok(siteOf(file, `${text}\n${lines[index + 1] ?? ''}`), `${file}:${index + 1} draws an identifier no protocol site names: ${text.trim()}`);
    });
  }
});

test('the comparer tells undefined from null and compares background callbacks', () => {
  const trace = (value, extra = []) => ({ entries: [{ dir: 'h2w', message: { type: 'call', id: 1, method: 'cancelLease' } }, { dir: 'w2h', message: { type: 'result', id: 1, failed: false, value, steps: [] } }], untied: extra });
  const recording = { calls: { c: { generation: 0, seamID: 1, method: 'cancelLease' } }, generations: [trace({ $dr: 'undefined' })] };
  const run = { calls: { c: { generation: 0, seamID: 1 } }, generations: [trace(null, [{ dir: 'w2h', message: { type: 'callback', id: 9, target: { observer: 'onMaterialize' }, args: [{ planted: true }] } }])] };
  const differences = createDifferences();
  compareTraces({ recording, run, identities: createIdentityMap(), maskers: { a: createMasker(), b: createMasker() }, differences });
  assert.ok(differences.list.some((difference) => difference.category === 'call' && /"a":"undefined","b":"null"/.test(JSON.stringify(difference.detail))), JSON.stringify(differences.list));
  assert.ok(differences.list.some((difference) => difference.category === 'journal' && /background observers and callbacks/.test(JSON.stringify(difference.detail))), JSON.stringify(differences.list));
});

test('a generation whose ready message is missing on either side is a protocol difference', () => {
  const ready = { dir: 'w2h', message: { type: 'ready', protocol: 1, methods: ['drain'] } };
  const generation = (untied) => ({ entries: [], untied });
  const compare = (a, b) => {
    const differences = createDifferences();
    compareTraces({ recording: { calls: {}, generations: [generation(a)] }, run: { calls: {}, generations: [generation(b)] }, identities: createIdentityMap(), maskers: { a: createMasker(), b: createMasker() }, differences });
    return differences.list.filter((difference) => difference.category === 'protocol' && /ready\.methods/.test(JSON.stringify(difference.detail)));
  };
  assert.equal(compare([ready], [ready]).length, 0);
  // Protocol 2 lists the change service's names after the runtime's: not the ledger's methods (X2d-2).
  assert.equal(compare([ready], [{ dir: 'w2h', message: { type: 'ready', protocol: 2, methods: ['drain', 'changes.open', 'changes.diff'] } }]).length, 0);
  assert.equal(compare([ready], [{ dir: 'w2h', message: { type: 'ready', protocol: 2, methods: ['changes.open'] } }]).length, 1);
  assert.equal(compare([], [ready]).length, 1);
  assert.equal(compare([ready], []).length, 1);
});

test('a stored stamp is judged by the harness\'s own observation of the file', () => {
  const observations = [{ stamps: new Map([['1:100:5:1700000000123456789:1700000000123456789:33188', 'project/a.js'], ['1:101:5:1700000000000000001:1700000000000000001:33188', 'project/b.js']]),
    inodes: new Map([['1:100', 'project/a.js'], ['1:101', 'project/b.js']]) }];
  const masker = createMasker({ observations });
  assert.equal(masker.stampToken('1:100:5:1700000000123456789:1700000000123456789:33188'), '<stamp project/a.js@0>');
  assert.match(masker.stampToken('1:100:5:1700000000123456000:1700000000123456000:33188'), /^<stamp project\/a\.js@0 differs in mtime,ctime size 5 /);
  assert.match(masker.stampToken('1:101:5:1700000000123456789:1700000000123456789:33188'), /^<stamp project\/b\.js@0 differs in mtime,ctime size 5 /);
  // A stamp no observation accounts for keeps its run-independent values and is counted.
  assert.notEqual(masker.stampToken('1:999:5:1:1:33188'), masker.stampToken('1:998:6:1:1:33188'));
  assert.equal(masker.unaccounted.length, 4);
  assert.equal(masker.stampToken('1:100'), '<identity project/a.js@0>');
  // A freed inode number is reused at once on Linux: an identity stored beside the full stamp of its file belongs to
  // the observation that stamp names, not to the first, older file that held the number. Alone, or beside another
  // file's stamp, it is still judged by the first observation of its number.
  const reused = createMasker({ observations: [
    { stamps: new Map([['1:100:41:1700000000000000001:1700000000000000001:33188', 'ledger/git/refs/x']]), inodes: new Map([['1:100', 'ledger/git/refs/x']]) },
    { stamps: new Map([['1:100:5:1700000000000000009:1700000000000000009:33188', 'project/a.js'], ['1:101:5:1700000000000000009:1700000000000000009:33188', 'project/b.js']]),
      inodes: new Map([['1:100', 'project/a.js'], ['1:101', 'project/b.js']]) }] });
  const stored = { identity: '1:100', stamp: '1:100:5:1700000000000000009:1700000000000000009:33188' };
  assert.deepEqual(reused.value({ published: stored }), { published: { identity: '<identity project/a.js@1>', stamp: '<stamp project/a.js@1>' } });
  assert.equal(reused.text(JSON.stringify(stored)), '{"identity":"<identity project/a.js@1>","stamp":"<stamp project/a.js@1>"}');
  // A file record's `published` entry carries the stamp as `observation`, without the mode.
  const published = { identity: '1:100', observation: '1:100:5:1700000000000000009:1700000000000000009', size: 5, path: 'a.js' };
  assert.deepEqual(reused.value({ published }), { published: { identity: '<identity project/a.js@1>', observation: '<stamp project/a.js@1>', size: 5, path: 'a.js' } });
  assert.equal(reused.text(JSON.stringify(published)), '{"identity":"<identity project/a.js@1>","observation":"<stamp project/a.js@1>","size":5,"path":"a.js"}');
  assert.equal(reused.value({ published: { identity: '1:100' } }).published.identity, '<identity ledger/git/refs/x@0>');
  assert.deepEqual(reused.value({ published: { identity: '1:100', stamp: '1:101:5:1700000000000000009:1700000000000000009:33188' } }),
    { published: { identity: '<identity ledger/git/refs/x@0>', stamp: '<stamp project/b.js@1>' } });
  // The stamp beside it matches no observation (the file changed again before the harness looked): the record's own
  // path still names the file among those that held the number. Another path, or none, leaves it judged alone.
  const moved = { identity: '1:100', stamp: '1:100:5:1700000000000000777:1700000000000000777:33188', path: 'a.js' };
  assert.equal(reused.value({ published: moved }).published.identity, '<identity project/a.js@1>');
  assert.match(reused.value({ published: moved }).published.stamp, /^<stamp ledger\/git\/refs\/x@0 differs in /);
  assert.equal(reused.value({ published: { ...moved, path: 'c.js' } }).published.identity, '<identity ledger/git/refs/x@0>');
  assert.equal(reused.value({ published: { ...moved, path: 's.js' } }).published.identity, '<identity ledger/git/refs/x@0>');
  const timeline = createMasker({ timeline: [{ start: 1000, end: 1010 }, { start: 1012, end: 1020 }] });
  assert.equal(timeline.timeLabel(1005), '<time in window 0>');
  assert.equal(timeline.timeLabel(1011), '<time after window 0>');
  assert.equal(timeline.timeLabel(1015), '<time in window 1>');
  assert.equal(timeline.timeLabel(999), null);
  // Order and equality of the times one record stores in one window.
  assert.notEqual(timeline.text('{"createdAt":1001,"updatedAt":1009}'), timeline.text('{"createdAt":1009,"updatedAt":1001}'));
  assert.notEqual(timeline.text('{"createdAt":1003,"updatedAt":1003}'), timeline.text('{"createdAt":1003,"updatedAt":1004}'));
  assert.equal(timeline.text('{"createdAt":1001,"updatedAt":1009}'), timeline.text('{"createdAt":1002,"updatedAt":1008}'));
});

test('a path a script removes keeps its inode until the run ends, so no file the script creates next can take its identity', async () => {
  // finishOwned pairs a new view path with a base file of the same dev:ino as a rename. On Linux a freed inode number is
  // handed to the next file created, at random: segment-lease@1 failed on CI when links/new-link took src/m2/f2.js's.
  const { workspace, stage } = await (async () => {
    const created = createWorkspace({ owner: 'dual-run-removed-hold' });
    const at = path.join(created.dir, 'stage');
    await fs.mkdir(path.join(at, 'view'), { recursive: true });
    return { workspace: created, stage: at };
  })();
  try {
    const hold = removedHold(stage), file = (name) => path.join(stage, 'view', name);
    const inode = async (target) => (await fs.lstat(target, { bigint: true })).ino;
    const held = async () => Promise.all((await fs.readdir(hold).catch(() => [])).map((name) => inode(path.join(hold, name))));
    await fs.writeFile(file('removed.js'), 'removed\n');
    await fs.symlink('removed.js', file('link'));
    await fs.writeFile(file('replaced.js'), 'replaced\n');
    await fs.writeFile(file('source.js'), 'source\n');
    const removed = await inode(file('removed.js')), link = await inode(file('link')), replaced = await inode(file('replaced.js'));
    await applyFileStep({ action: 'rm', path: file('removed.js') }, { hold });
    await applyFileStep({ action: 'rm', path: file('link') }, { hold });
    await applyFileStep({ action: 'rm', path: file('absent.js') }, { hold });
    await applyFileStep({ action: 'rename', path: file('source.js'), to: file('replaced.js') }, { hold });
    assert.ok(!existsSync(file('removed.js')) && !existsSync(file('source.js')));
    await assert.rejects(fs.lstat(file('link')), { code: 'ENOENT' });
    assert.equal(await fs.readFile(file('replaced.js'), 'utf8'), 'source\n');
    assert.deepEqual((await held()).sort(), [removed, link, replaced].sort(), 'every removed or replaced inode is still allocated, outside the stage');
    // Without a hold (a caller outside a run) the step removes as before.
    await fs.writeFile(file('plain.js'), 'plain\n');
    await applyFileStep({ action: 'rm', path: file('plain.js') });
    assert.ok(!existsSync(file('plain.js')));
  } finally {
    workspace.finish('passed');
  }
});

test('owner.lock bytes are held to the documented format', () => {
  const lock = (raw) => ({ raw });
  assert.deepEqual(lockProblems(lock(`{"ownerToken":"${'a'.repeat(32)}","pid":7,"createdAt":1700000000123}\n`), 7), []);
  assert.match(lockProblems(lock(`{"pid":7,"createdAt":1700000000,"ownerToken":"${'a'.repeat(32)}"}`), 7)[0], /do not follow the format/);
  assert.match(lockProblems(lock(`{"ownerToken":"${'a'.repeat(32)}","pid":8,"createdAt":1700000000123}\n`), 7)[0], /names pid 8/);
});

test('the difference of two lock files shows both whole, however long their pids are', () => {
  // ledger-segment-differential.mjs parses these excerpts; Linux pids have up to seven digits.
  const lock = (token, pid) => `${JSON.stringify({ ownerToken: token.repeat(32), pid, createdAt: '<time in window 1300>' })}\n`;
  for (const [pidA, pidB] of [[99764, 100043], [7, 4194303]]) {
    const { a, b } = textDifference(lock('a', pidA), lock('b', pidB));
    assert.deepEqual([JSON.parse(a).pid, JSON.parse(b).pid], [pidA, pidB]);
  }
});

test('a JavaScript replay matches its recording, and planted differences are reported by their own checks', async (t) => {
  const workspace = createWorkspace({ owner: 'ledger-dual-run-self-test' });
  let status = 'failed';
  t.after(() => workspace.finish(status));
  const planted = ['json-key-order', 'stamp-microseconds'].map((name) => MUTANTS.find((entry) => entry.name === name));
  const plantLog = (mutant) => path.join(workspace.dir, `plant-${mutant.name}.log`);
  const outcome = await dualRun({ workspace, scenario: scenarioNamed('smoke'), implementations: [
    { name: 'js-worker', libDir: referenceLib(), endpoint: { kind: 'worker' } },
    ...await Promise.all(planted.map(async (mutant) => ({ name: mutant.name, libDir: await buildMutant(mutant, workspace.dir), endpoint: { kind: 'worker' }, env: { LEDGER_DUAL_RUN_PLANT_LOG: plantLog(mutant) } }))),
  ] });
  const [same, ...rows] = outcome.outcomes;
  assert.ok(Object.keys(outcome.recording.calls).length >= 8, 'the recording holds the edit\'s calls');
  assert.deepEqual(same.differences, [], 'JavaScript against JavaScript');
  assert.equal(same.outcome, 'passed');
  for (const [index, mutant] of planted.entries()) {
    assert.ok(existsSync(plantLog(mutant)), `${mutant.name}: the planted code ran`);
    assert.equal(rows[index].outcome, 'failed');
    assert.ok(catching(mutant, rows[index].differences), `${mutant.name} is reported by its own check: ${JSON.stringify(rows[index].differences.slice(0, 3))}`);
  }
  status = 'passed';
});

test('the Git census: exact in a serial segment; in a concurrent one a tree listed again by the same run is not counted, any other command is', () => {
  const tree = (n) => String(n).repeat(40);
  const listing = (n) => ['--git-dir', '/l/git', 'ls-tree', '-r', '-l', '-z', tree(n)];
  const paged = (n) => ['--git-dir', '/l/git', '--literal-pathspecs', 'ls-tree', '-r', '-l', '-z', tree(n), '--', 'files'];
  const base = [listing(1), listing(2), ['--git-dir', '/l/git', 'update-ref', 'refs/devryan/state', tree(3)]];
  const relisted = [...base, listing(1)];
  // Serial: a second listing of a tree is one command more.
  assert.notDeepEqual(gitCommands(relisted), gitCommands(base));
  assert.equal(gitCommands(relisted)['--git-dir ls-tree -r -l -z'], 3);
  // Concurrent: the store's listing cache may or may not hold it (the calls in flight decide): not counted.
  assert.deepEqual(gitCommands(relisted, { concurrent: true }), gitCommands(base, { concurrent: true }));
  // A listing of a tree not listed before, a paged listing listed again and any other extra command still count.
  for (const extra of [listing(4), paged(1), ['--git-dir', '/l/git', 'rev-parse', '--verify', 'refs/devryan/state']]) {
    assert.notDeepEqual(gitCommands([...base, extra], { concurrent: true }), gitCommands(base, { concurrent: true }), extra.join(' '));
  }
  assert.notDeepEqual(gitCommands([...base, paged(1), paged(1)], { concurrent: true }), gitCommands([...base, paged(1)], { concurrent: true }));
});

test('a segment keeps the steps before its cut, only the ported calls after it, and every file action', () => {
  const recording = {
    options: { directory: '/stage/ledger' },
    // Every seam method is ported since L3h (part 2): the unported call is a method name outside the seam.
    calls: { a: { method: 'begin' }, b: { method: 'activeLeases' }, c: { method: 'notASeamMethod' }, d: { method: 'drain' } },
    generations: [{ workerData: { n: 0 } }, { workerData: { n: 1 } }],
    steps: [{ op: 'start', generation: 0 }, { op: 'call', label: 'a' }, { op: 'await', labels: ['a'] }, { op: 'call', label: 'b' }, { op: 'call', label: 'c' }, { op: 'await', labels: ['b', 'c'] },
      { op: 'fs', action: 'write', path: '/stage/ledger/root/views/x/worktree/f' }, { op: 'fs', action: 'write', path: '/stage/project/f' },
      { op: 'restart' }, { op: 'start', generation: 1 }, { op: 'call', label: 'd' }, { op: 'await', labels: ['d'] }],
  };
  const plan = segmentPlan(recording, 3);
  assert.deepEqual(plan.steps.map((step) => step.op + (step.label ?? '') + (step.labels ? `[${step.labels}]` : '') + (step.segment ? '*' : '')),
    ['start', 'calla', 'await[a]', 'restart*', 'callb', 'await[b]', 'fs', 'fs', 'restart', 'start', 'calld', 'await[d]']);
  // The inserted restart keeps generation 0's options; the recording's own restart starts generation 1, its `start` step nothing.
  assert.deepEqual(plan.workerData, [{ n: 0 }, { n: 0 }, { n: 1 }]);
  assert.equal(plan.from, 1);
  assert.deepEqual(plan.after, ['b', 'd']);
  assert.deepEqual(plan.skipped, ['c']);
  // The agent's edit inside a view feeds the lease methods, ported since L3g: kept.
  assert.equal(plan.skippedFiles, 0);
  assert.throws(() => segmentPlan(recording, 0), RangeError);
  // Every method of the seam is replayed after a cut (L3h, part 2): none is left out as unported.
  assert.deepEqual([...SESSION_MUTATION_METHODS].filter((method) => !PORTED_METHODS.includes(method)), []);
});

test('a segment replay judges what the implementation answers after the cut, and never passes a call it refuses or a row whose identifiers it cannot draw', async (t) => {
  const workspace = createWorkspace({ owner: 'ledger-dual-run-self-test' });
  let status = 'failed';
  t.after(() => workspace.finish(status));
  const recorded = await dualRun({ workspace, scenario: scenarioNamed('smoke'), label: 'segment-self-test', implementations: [] });
  const mutant = async (name, anchor, replacement) => ({ name, endpoint: { kind: 'worker' },
    libDir: await buildMutant({ name, edits: [{ file: 'session-mutations.js', anchor, replacement: () => replacement }] }, workspace.dir) });
  const implementations = [
    { name: 'js-worker', endpoint: { kind: 'worker' } },
    // The lease is published natively after the cut (L3g), so its outcome is the finished one.
    await mutant('segment-outcome-renamed', "if (lease.state === 'published') outcome = 'finished';", "if (lease.state === 'published') outcome = 'finished-planted';"),
    await mutant('segment-outcomes-refused', 'const executionOutcomes = (input) => locked(input.directory, async (repo) => {',
      "const executionOutcomes = async () => { throw Object.assign(new Error('mutation_method_unimplemented'), { code: 'mutation_method_unimplemented' }); };\n  const executionOutcomesPlanted = (input) => locked(input.directory, async (repo) => {"),
    // One more Git command after the cut, in a serial segment: still a difference.
    await mutant('segment-extra-git', 'const executionOutcomes = (input) => locked(input.directory, async (repo) => {',
      "const executionOutcomes = (input) => locked(input.directory, async (repo) => {\n    await git(repo.root, ['--git-dir', path.join(repo.root, 'git'), 'count-objects', '-v']);"),
    // A candidate whose identifiers are random, where nothing after the cut draws one that reaches disk: judged.
    { name: 'random-ids', endpoint: { kind: 'worker' }, identifiers: 'random' },
  ];
  // The random-identifier candidate stands after the lease's cleanup (the lease token, the documents and the
  // parked standby drawn before it): nothing after that cut draws an identifier that reaches disk.
  const steps = recorded.recording.steps;
  const late = steps.findIndex((step) => step.op === 'await' && step.labels.includes('edit:cleanup')) + 1;
  assert.ok(late > 1, 'the smoke recording awaits its cleanup');
  const rows = [];
  for (const implementation of implementations) rows.push(await segmentReplay({ workspace, recording: recorded.recording, fixture: recorded.fixture,
    cut: implementation.identifiers === 'random' ? late : 1, implementation, label: `self-${implementation.name}` }));
  assert.equal(rows[0].outcome, 'passed', JSON.stringify(rows[0].differences.slice(0, 3)));
  assert.ok(rows[0].compared >= 3, 'the receipt, the outcomes and the drain after the cut');
  assert.equal(rows[1].outcome, 'failed');
  assert.ok(rows[1].differences.some((difference) => difference.category === 'call' && /outcomes \(executionOutcomes\)/.test(difference.where)), JSON.stringify(rows[1].differences.slice(0, 3)));
  assert.equal(rows[2].outcome, 'inconclusive');
  assert.deepEqual(rows[2].notJudged, ['outcomes']);
  assert.equal(rows[3].outcome, 'failed');
  assert.ok(rows[3].differences.some((difference) => difference.category === 'git' && difference.where === 'git --git-dir count-objects -v'), JSON.stringify(rows[3].differences.slice(0, 3)));
  assert.equal(rows[4].outcome, 'passed', JSON.stringify(rows[4].differences.slice(0, 3)));
  assert.equal(rows[4].notJudgedReason, null);
  // The same candidate where a warm after the cut creates documents: not judged, for a named reason, never passed.
  const built = await dualRun({ workspace, scenario: scenarioNamed('first-build'), label: 'segment-self-test-build', implementations: [] });
  const random = await segmentReplay({ workspace, recording: built.recording, fixture: built.fixture, cut: 1, implementation: implementations[4], label: 'self-random-build' });
  assert.equal(random.outcome, 'inconclusive');
  assert.equal(random.notJudgedReason, 'unseeded-draws');
  assert.ok(random.seededDraws > 0);
  status = 'passed';
});
