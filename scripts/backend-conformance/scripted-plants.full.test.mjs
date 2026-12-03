// Planted bugs in BH10's harness parts (full suite and CI only, by its name): each is an anchored,
// exactly-once replacement in a copy of one of the five files scripted.test.mjs imports (the scripted
// stub, the hub event stream, the native stand-ins, the comparer), run with a copy of that self-test in a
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
const FILES = Object.freeze(['scripted-stub.mjs', 'hub-events.mjs', 'stand-ins.mjs', 'compare.mjs']);
const SELF_TEST = 'scripted.test.mjs';
const CHILD_MS = 120_000;

/** Each plant: the file, the anchor (found exactly once) and its replacement, and the named check that must catch it. */
export const SCRIPTED_PLANTS = Object.freeze([
  // The scripted stub.
  { id: 'unscripted-answered-204', file: 'scripted-stub.mjs', find: "        res.writeHead(UNSCRIPTED_STATUS, { 'Content-Type'", replace: "        record.unscripted = false; res.writeHead(204, { 'Content-Type'", check: 'stub-unscripted' },
  { id: 'answer-of-the-next-entry', file: 'scripted-stub.mjs', find: '      const answer = entries[index].answer;', replace: '      const answer = entries[(index + 1) % entries.length].answer;', check: 'scripted-answer' },
  { id: 'step-ignored', file: 'scripted-stub.mjs', find: 'entries.findIndex((item, i) => item.step === step && ', replace: 'entries.findIndex((item, i) => ', check: 'stub-step' },
  { id: 'query-ignored', file: 'scripted-stub.mjs', find: ' && sameQuery(item.query, query) && ', replace: ' && ', check: 'stub-query' },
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
