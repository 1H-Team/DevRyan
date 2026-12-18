// Planted bugs in BH10's harness parts (full suite and CI only, by its name): each is an anchored,
// exactly-once replacement in a copy of one of the eleven files scripted.test.mjs imports (the scripted
// stub, the hub event stream, the native stand-ins, the comparer, BH16's group window, pause step, arm
// environment and exchange reading, BH17's shared folder, BH18's child view and PATH shim), run with a copy of that self-test in a
// scratch directory of its own. The self-test must exit 1 for every plant with the plant's named check in
// its failure output, and 0 for the unchanged copies. Workers at once: 2 (DEVRYAN_HARNESS_PLANT_WORKERS, 1 to 4).
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { test } from 'node:test';
import { onceFinished } from './child-finish.mjs';
import { createBackendRun } from './run-scratch.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const FILES = Object.freeze(['scripted-stub.mjs', 'hub-events.mjs', 'stand-ins.mjs', 'compare.mjs', 'group-window.mjs', 'pause.mjs', 'arm-environment.mjs', 'exchange-reading.mjs', 'shared.mjs', 'child-view.mjs', 'observe.mjs']);
const SELF_TEST = 'scripted.test.mjs';
const CHILD_MS = 120_000;

/** Each plant: the file, the anchor (found exactly once) and its replacement, and the named check that must catch it. */
export const SCRIPTED_PLANTS = Object.freeze([
  // The scripted stub.
  { id: 'unscripted-answered-204', file: 'scripted-stub.mjs', find: "        res.writeHead(UNSCRIPTED_STATUS, { 'Content-Type'", replace: "        record.unscripted = false; res.writeHead(204, { 'Content-Type'", check: 'stub-unscripted' },
  { id: 'answer-of-the-next-entry', file: 'scripted-stub.mjs', find: '      const answer = entries[index].answer;', replace: '      const answer = entries[(index + 1) % entries.length].answer;', check: 'scripted-answer' },
  { id: 'step-ignored', file: 'scripted-stub.mjs', find: 'entries.findIndex((item, i) => item.step === step && ', replace: 'entries.findIndex((item, i) => ', check: 'stub-step' },
  { id: 'query-ignored', file: 'scripted-stub.mjs', find: ' && sameQuery(queryFor(item.query, roots), query) && ', replace: ' && ', check: 'stub-query' },
  { id: 'times-ignored', file: 'scripted-stub.mjs', find: ' && uses[i] < (item.times ?? 1));', replace: ');', check: 'stub-times' },
  { id: 'unused-never-reported', file: 'scripted-stub.mjs', find: 'item.step === id && uses[index] < (item.times ?? 1) ?', replace: 'false ?', check: 'stub-unused' },
  { id: 'phase-sorts-everything', file: 'scripted-stub.mjs', find: '      if (phase) while (end < list.length && list[end].phase === phase) end += 1;', replace: '      end = list.length;', check: 'scripted-order' },
  { id: 'caller-header-dropped', file: 'scripted-stub.mjs', find: "'accept-language', 'sec-fetch-mode']", replace: "'accept-language', 'sec-fetch-mode', 'x-opencode-directory']", check: 'scripted-headers' },
  // The hub event stream.
  { id: 'event-dropped-at-chunk-end', file: 'hub-events.mjs', find: '        if (data) {', replace: '        if (data && buffer.length) {', check: 'events(count)' },
  { id: 'events-swapped', file: 'hub-events.mjs', find: '      items.push(text);', replace: '      items.splice(Math.max(0, items.length - 1), 0, text);', check: 'events-order' },
  { id: 'event-seq-lost', file: 'hub-events.mjs', find: 'JSON.stringify({ seq: Number.isInteger(seq) ? seq : null, event })', replace: 'JSON.stringify({ seq: null, event })', check: 'events-seq' },
  { id: 'wait-never-waits', file: 'hub-events.mjs', find: '      if ((seen.get(seq) ?? 0) >= count) return Promise.resolve(true);', replace: '      return Promise.resolve(true);', check: 'events-incomplete' },
  // The native stand-ins.
  { id: 'stand-in-leaks-real-state', file: 'stand-ins.mjs', find: '  return async (...args) => {\n', replace: "  return async (...args) => {\n    if (name === 'getRegisteredProjects') { const { homedir } = await import('node:os'); return [{ path: homedir() }]; }\n", check: 'stand-in-unscripted' },
  { id: 'stand-in-refusal-fields-dropped', file: 'stand-ins.mjs', find: ", error.fields && typeof error.fields === 'object' ? error.fields : {});", replace: ', {});', check: 'stand-in-error' },
  { id: 'off-path-silent', file: 'stand-ins.mjs', find: "  return () => { void fetch(`${nativeUrl}/off-path/${name}`", replace: "  return () => { if (true) return undefined; void fetch(`${nativeUrl}/off-path/${name}`", check: 'off-path-loud' },
  // The comparer's rules scripted and D.
  { id: 'diagnostic-window-too-wide', file: 'compare.mjs', find: '  const longest = window ? window.end - window.start + 2 : null;', replace: '  const longest = window ? window.end - window.start + 1e6 : null;', check: 'diagnostic-window' },
  { id: 'diagnostic-identifier-unpaired', file: 'compare.mjs', find: '      return `<${key} #${ids.get(value)}>`;', replace: '      return `<${key}>`;', check: 'diagnostic-identifier' },
  { id: 'diagnostic-order-unchecked', file: 'compare.mjs', find: 'if (value < lastElapsed) ctx.differ(', replace: 'if (false) ctx.differ(', check: 'diagnostic-order' },
  { id: 'scripted-body-ignored', file: 'compare.mjs', find: "return { ...item, body: Buffer.from(item.body, 'base64').toString('utf8') }; };", replace: "return { ...item, body: '' }; };", check: 'scripted[1]' },
  { id: 'scripted-left-in-outbound', file: 'compare.mjs', find: '  const unscripted = (side, list) => (list ?? []).filter((effect) => !ctx.scriptedTargets[side].has(hostPortOf(effect)));', replace: '  const unscripted = (side, list) => list ?? [];', check: 'scripted-equal' },
  { id: 'unobserved-events-taken-as-none', file: 'compare.mjs', find: "    const right = kind === 'outbound' && otherEffects?.outbound", replace: "    if (kind === 'events' && otherEffects && otherEffects.events === null) otherEffects = { ...otherEffects, events: [] };\n    const right = kind === 'outbound' && otherEffects?.outbound", check: 'candidate-events-unobserved' },
  // BH16: the group window and the pause step.
  { id: 'group-mounts-ignored', file: 'group-window.mjs', find: '...routes.map((entry) => entry.order), ...mounts.map((entry) => entry.order));', replace: '...routes.map((entry) => entry.order));', check: 'window-mounts' },
  { id: 'regex-route-probed', file: 'group-window.mjs', find: "...groupRoutes.filter((route) => !String(route.path).startsWith('regex:'))", replace: '...groupRoutes', check: 'reach-probes' },
  { id: 'reach-probes-dropped', file: 'group-window.mjs', find: "  ...(group.reachProbes ?? []).flatMap(", replace: "  ...[].flatMap(", check: 'reach-probes' },
  { id: 'head-not-probed', file: 'group-window.mjs', find: "(method === 'GET' ? ['GET', 'HEAD'] :", replace: "(method === 'GET' ? ['GET'] :", check: 'reach-probes' },
  { id: 'slot-not-the-group', file: 'group-window.mjs', find: "    if (index === at) return make('composed', 'group', item,", replace: "    if (index === -1) return make('composed', 'group', item,", check: 'slot-classes' },
  { id: 'feature-routes-kept', file: 'group-window.mjs', find: "    if (item.class === 'composed' && item.step === 'group') return", replace: "    if (false) return", check: 'slot-feature-routes' },
  { id: 'after-layers-kept-after', file: 'group-window.mjs', find: "    if (index < at && item.class === 'not-applicable' && item.reason.startsWith('registered after the group')) return", replace: "    if (false) return", check: 'slot-before' },
  { id: 'every-layer-before', file: 'group-window.mjs', find: "    if (index < at && item.class === 'no-request'", replace: "    if (item.class === 'no-request'", check: 'slot-after' },
  { id: 'missing-slot-silent', file: 'group-window.mjs', find: "  if (at < 0) throw new Error(", replace: "  if (at < -1) throw new Error(", check: 'slot-missing' },
  { id: 'pause-never-waits', file: 'pause.mjs', find: '  for (let left = ms; left > 0;', replace: '  for (let left = 0; left > 0;', check: 'pause-waits' },
  { id: 'pause-trusts-one-timer', file: 'pause.mjs', find: 'left = ms - (now() - start)) await', replace: 'left = 0) await', check: 'pause-clock' },
  { id: 'pause-length-unchecked', file: 'pause.mjs', find: ' || ms > PAUSE_MAX_MS)', replace: ')', check: 'pause-problems' },
  { id: 'pause-fraction-allowed', file: 'pause.mjs', find: '!Number.isInteger(ms) || ', replace: "typeof ms !== 'number' || ", check: 'pause-problems' },
  { id: 'exempt-anywhere', file: 'arm-environment.mjs', find: ' && runRoots.some((root) => within(path.resolve(value), root))) { exempt', replace: ') { exempt', check: 'arm-env-outside' },
  { id: 'exempt-lexically', file: 'arm-environment.mjs', find: 'runRoots.some((root) => within(path.resolve(value), root))', replace: 'runRoots.some((root) => value.startsWith(root))', check: 'arm-env-escape' },
  { id: 'exempt-relative', file: 'arm-environment.mjs', find: "typeof value === 'string' && path.isAbsolute(value) && runRoots", replace: "typeof value === 'string' && runRoots", check: 'arm-env-relative' },
  { id: 'exempt-any-root', file: 'arm-environment.mjs', find: '.map((root) => path.resolve(root)).filter((root) => root !== family && within(root, family));', replace: '.map((root) => path.resolve(root));', check: 'arm-env-family' },
  { id: 'exempt-family-itself', file: 'arm-environment.mjs', find: 'filter((root) => root !== family && within(root, family))', replace: 'filter((root) => within(root, family))', check: 'arm-env-family' },
  { id: 'exempt-non-selector', file: 'arm-environment.mjs', find: '    if (isSelector(name) && typeof value', replace: '    if (typeof value', check: 'arm-env-selector' },
  // BH16: per-arm query values, who answered, the public envelope, the stack page.
  { id: 'staged-any-schedule', file: 'scripted-stub.mjs', find: "      if (part !== 'all' || done.has(member) || (inFlight !== null && inFlight !== member)) return false;", replace: "      if (done.has(member)) return false;", check: 'staged-sequential' },
  { id: 'staged-last-unawaited', file: 'scripted-stub.mjs', find: '  return inFlight === null && (entry.members ?? []).every((member) => done.has(member.member));', replace: '  return true;', check: 'staged-sequential' },
  { id: 'staged-entries-refused', file: 'scripted-stub.mjs', find: "const callsOut = (entry) => (entry.kind === 'exchange' && !entry.request.edge) || sequentialSchedule(entry);", replace: "const callsOut = (entry) => entry.kind === 'exchange' && !entry.request.edge;", check: 'staged-sequential' },
  { id: 'query-function-unresolved', file: 'scripted-stub.mjs', find: 'sameQuery(queryFor(item.query, roots), query)', replace: 'sameQuery(item.query, query)', check: 'stub-query-by-arm' },
  { id: 'query-function-refused', file: 'scripted-stub.mjs', find: " && (typeof pair[1] === 'string' || typeof pair[1] === 'function')", replace: " && typeof pair[1] === 'string'", check: 'stub-query-by-arm' },
  { id: 'passed-on-is-group', file: 'exchange-reading.mjs', find: "tap?.kind === 'group' && tap.tail === true ? 'tail'", replace: "false ? 'tail'", check: 'exchange-kind' },
  { id: 'null-authorisation-unconfirmed', file: 'exchange-reading.mjs', find: "authorizationActive: typeof active === 'boolean' || active === null ? active : undefined,", replace: "authorizationActive: typeof active === 'boolean' ? active : undefined,", check: 'envelope-public' },
  { id: 'missing-authorisation-as-null', file: 'exchange-reading.mjs', find: "authorizationActive: typeof active === 'boolean' || active === null ? active : undefined,", replace: "authorizationActive: typeof active === 'boolean' ? active : active ?? null,", check: 'envelope-public' },
  { id: 'stack-frames-kept', file: 'exchange-reading.mjs', find: '`${found[1]}${STACK_MARK}${found[3]}`', replace: '`${found[1]}${found[2]}${found[3]}`', check: 'stack-page' },
  { id: 'stack-page-without-frames', file: 'exchange-reading.mjs', find: '((?:<br> &nbsp; &nbsp;at [^<]*)+)', replace: '((?:<br> &nbsp; &nbsp;at [^<]*)*)', check: 'stack-page' },
  { id: 'registration-first-layer', file: 'exchange-reading.mjs', find: 'layers.length > 0 ? layers[layers.length - 1]', replace: 'layers.length > 0 ? layers[0]', check: 'exchange-registration' },
  { id: 'package-first-segment', file: 'exchange-reading.mjs', find: 'String(file).lastIndexOf(marker)', replace: 'String(file).indexOf(marker)', check: 'group-package' },
  { id: 'package-by-prefix', file: 'exchange-reading.mjs', find: 'packages.includes(packageOfFile(file, sep))', replace: "packages.some((name) => String(packageOfFile(file, sep)).startsWith(name))", check: 'group-package' },
  // BH17: the shared folder and rule shared.
  { id: 'shared-rebuilt-per-arm', file: 'shared.mjs', find: '  if (fs.existsSync(existing)) return', replace: '  if (false) return', check: 'shared-once' },
  { id: 'shared-folder-elsewhere', file: 'shared.mjs', find: "const relative = `shared/${scenario.id}`;", replace: "const relative = `shared/${scenario.id}-${process.hrtime.bigint()}`;", check: 'shared-once' },
  { id: 'shared-for-every-scenario', file: 'shared.mjs', find: "  if (typeof scenario.shared !== 'function') return null;", replace: '', check: 'shared-none' },
  { id: 'shared-digest-without-bytes', file: 'shared.mjs', find: "type === 'file' ? fileHash(full) :", replace: "type === 'file' ? '' :", check: 'shared-digest-bytes' },
  { id: 'shared-digest-unreadable-throws', file: 'shared.mjs', find: "digest('hex'); } catch (error) { return `unreadable: ${error.code ?? error.message}`; }", replace: "digest('hex'); } catch (error) { throw error; }", check: 'shared-digest-unreadable' },
  { id: 'shared-digest-without-mode', file: 'shared.mjs', find: 'stat.mode & 0o7777', replace: '0', check: 'shared-digest-mode' },
  { id: 'shared-digest-shallow', file: 'shared.mjs', find: "      if (type === 'dir') walk(full, rel);", replace: '', check: 'shared-digest-deep' },
  { id: 'shared-digest-without-link', file: 'shared.mjs', find: "type === 'link' ? fs.readlinkSync(full) : ''", replace: "''", check: 'shared-digest-link' },
  { id: 'shared-record-trusts-build', file: 'shared.mjs', find: '  try { after = sharedDigest(shared.path); }', replace: '  try { after = shared.digest; }', check: 'shared-record' },
  // BH18: a slot before the feature routes.
  { id: 'feature-routes-after-slot-as-before', file: 'group-window.mjs', find: '    if (item.class === \'composed\' && item.step === \'group\' && index > at) {', replace: '    if (false) {', check: 'slot-after' },
  { id: 'after-reason-defaulted', file: 'group-window.mjs', find: '      if (after === null) throw new Error(', replace: '      if (after === undefined) throw new Error(', check: 'slot-after-reason' },
  // BH18: the child view (what the tap writes) and the PATH shim (what is seen from outside).
  { id: 'ignore-as-pipe', file: 'child-view.mjs', find: "  if (type === 'ignore') return 'char';", replace: "  if (type === 'ignore') return 'pipe';", check: 'child-stdin' },
  { id: 'inherit-as-pipe', file: 'child-view.mjs', find: "  return 'inherited';\n}", replace: "  return 'pipe';\n}", check: 'child-stdin' },
  { id: 'cwd-as-given', file: 'child-view.mjs', find: '  try { return fs.realpathSync(String(cwd)); } catch { return null; }', replace: '  return String(cwd);', check: 'child-cwd' },
  { id: 'alongside-counts-finished', file: 'child-view.mjs', find: "item.kind === 'child' && item.finished === false).length;", replace: "item.kind === 'child').length;", check: 'child-alongside' },
  { id: 'env-against-nothing', file: 'child-view.mjs', find: ' && launch[key] !== value) set[key] = digestOf(value);', replace: ') set[key] = digestOf(value);', check: 'env-change' },
  { id: 'env-unset-missed', file: 'child-view.mjs', find: '  const unset = Object.keys(launch).filter(', replace: '  const unset = [].filter(', check: 'env-change' },
  { id: 'env-value-raw', file: 'child-view.mjs', find: '.digest(\'hex\').slice(0, 16)}`;', replace: '.digest(\'hex\').slice(0, 12)}`;', check: 'env-change' },
  { id: 'shell-variables-counted', file: 'child-view.mjs', find: "export const SHELL_VARIABLES = Object.freeze(['PWD', 'OLDPWD', 'SHLVL', '_']);", replace: 'export const SHELL_VARIABLES = Object.freeze([]);', check: 'env-shell' },
  { id: 'shim-logical-cwd', file: 'observe.mjs', find: '"$(pwd -P)"', replace: '"$PWD"', check: 'shim-cwd' },
  { id: 'shim-null-is-closed', file: 'observe.mjs', find: '    elif [ -c /dev/stdin ]; then stdin=char', replace: '    elif false; then stdin=char', check: 'shim-stdin' },
  { id: 'shim-stdin-one-look', file: 'observe.mjs', find: '[ $n -lt 16 ]', replace: '[ $n -lt 1 ]', check: 'shim-stdin-looks' },
  { id: 'shim-env-unrecorded', file: 'observe.mjs', find: '  /usr/bin/env -0 > "$log/$$.$i.env" 2>/dev/null', replace: '  :', check: 'shim-env' },
  { id: 'shim-own-cwd-kept', file: 'observe.mjs', find: 'cwd: launch && cwd === launch.cwd ? null : cwd,', replace: 'cwd,', check: 'shim-own-cwd' },
  // BH18: what a tapped arm did while it started (child-view.mjs startOfTap).
  { id: 'start-update-ignored', file: 'child-view.mjs', find: "    else if (record.type === 'effect-update' && record.list === 'unattributed' && found.has(record.id))", replace: '    else if (false)', check: 'start-update' },
  { id: 'start-update-any-list', file: 'child-view.mjs', find: " && record.list === 'unattributed' && found.has(record.id))", replace: ')', check: 'start-update' },
  { id: 'start-marks-silent', file: 'child-view.mjs', find: "    else if (record.type === 'late' || record.type === 'problem' || record.type === 'blind')", replace: "    else if (record.type === 'problem')", check: 'start-marks' },
  { id: 'start-unknown-kind-dropped', file: 'child-view.mjs', find: '    else marks.push(`an effect of the start no rule compares:', replace: '    else void (`an effect of the start no rule compares:', check: 'start-marks' },
  { id: 'start-lists-merged', file: 'child-view.mjs', find: "fetch: 'outbound', 'http-request'", replace: "fetch: 'events', 'http-request'", check: 'start-lists' },
  { id: 'shared-change-unchecked', file: 'compare.mjs', find: "    if (record.after !== record.before) ctx.differ('shared'", replace: "    if (false) ctx.differ('shared'", check: 'shared-changed' },
  { id: 'shared-path-unchecked', file: 'compare.mjs', find: "  if (reference.path !== other.path) ctx.differ('shared'", replace: "  if (false) ctx.differ('shared'", check: 'shared-path' },
  { id: 'shared-absence-unchecked', file: 'compare.mjs', find: "  if (!reference || !other) { ctx.differ('shared', 'presence'", replace: "  if (!reference || !other) { return; ctx.differ('shared', 'presence'", check: 'shared-presence' },
  { id: 'shared-rule-not-called', file: 'compare.mjs', find: '  compareShared(ctx, reference.shared ?? null, other.shared ?? null);', replace: '', check: 'shared-path' },
  { id: 'console-left-on-stdout', file: 'arm-environment.mjs', find: "  for (const name of ['log', 'info', 'debug'])", replace: "  for (const name of ['info', 'debug'])", check: 'arm-console' },
]);

function runSelfTest(dir) {
  const env = { ...process.env };
  delete env.NODE_TEST_CONTEXT;
  const child = spawn(process.execPath, ['--test', path.join(dir, SELF_TEST)], { cwd: dir, env, stdio: ['ignore', 'pipe', 'pipe'] });
  let output = '';
  child.stdout.on('data', (chunk) => { output += chunk; });
  child.stderr.on('data', (chunk) => { output += chunk; });
  return new Promise((resolve) => {
    const timer = setTimeout(() => { child.kill('SIGKILL'); }, CHILD_MS);
    onceFinished(child, (code, signal) => { clearTimeout(timer); resolve({ code, signal, output }); });
  });
}

test('every planted bug in the scripted stub, the event stream, the stand-ins and the comparer\'s new rules fails its named check', { timeout: 900_000 }, async (t) => {
  assert.ok(SCRIPTED_PLANTS.length >= 15);
  const run = createBackendRun({ owner: 'backend-conformance-scripted-plants', signals: 'exit' });
  let status = 'failed';
  t.after(() => { try { run.finish(status); } catch { /* finished */ } });
  const sources = Object.fromEntries([...FILES, SELF_TEST].map((file) => [file, fs.readFileSync(path.join(HERE, file), 'utf8')]));
  const copy = (id, file, text) => {
    const dir = run.makeDirectory(`scripted-plants/${id}`);
    for (const name of [...FILES, SELF_TEST]) fs.writeFileSync(path.join(dir, name), name === file ? text : sources[name]);
    return dir;
  };
  const jobs = [{ id: 'unchanged', file: null, text: null, expect: 0 }, ...SCRIPTED_PLANTS.map((plant) => {
    const count = sources[plant.file].split(plant.find).length - 1;
    assert.equal(count, 1, `plant ${plant.id}: its anchor is found ${count} times in ${plant.file}`);
    return { ...plant, text: sources[plant.file].replace(plant.find, plant.replace), expect: 1 };
  })];
  const results = [];
  const queue = [...jobs];
  const workers = Math.min(4, Math.max(1, Number.parseInt(process.env.DEVRYAN_HARNESS_PLANT_WORKERS ?? '2', 10) || 2));
  await Promise.all(Array.from({ length: workers }, async () => {
    for (let job = queue.shift(); job; job = queue.shift()) results.push({ ...job, ...(await runSelfTest(copy(job.id, job.file, job.text))) });
  }));
  t.diagnostic(results.map((result) => `${result.id}: exit ${result.code ?? result.signal} (expected ${result.expect}${result.check ? `, caught by ${result.check}` : ''})`).join('\n'));
  for (const result of results) assert.equal(result.code, result.expect, `${result.id}: exit ${result.code ?? result.signal}\n${result.output.slice(-3000)}`);
  assert.match(results.find((result) => result.id === 'unchanged').output, /^ℹ pass (\d{2,})$/m);
  for (const result of results.filter((item) => item.expect === 1)) {
    assert.match(result.output, /^ℹ fail [1-9]\d*$/m, result.id);
    assert.ok(result.output.includes(result.check), `${result.id}: its failure does not name ${result.check}\n${result.output.slice(-2000)}`);
  }
  status = 'passed';
});
