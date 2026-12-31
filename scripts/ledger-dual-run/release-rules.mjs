// The intended differences between the previous release and this build (plan
// package M1-U): with `LEDGER_REFERENCE_SELECT=release` the dual-run
// harnesses compare against v2.0.14, which differs from the native services
// in ways that were decided. Each is a rule here, with its reason; anything
// no rule covers fails as before. A row covered whole ends `intended`, never
// `passed`, and names its rules.
//
// Two kinds. An exact rule names the check, the call and both values. The
// order rule tolerates no value at all: the row is judged again against the
// release with nothing changed but its path comparers (`localeCompare` made
// a comparison by code unit, `codeUnitRelease`), and must then agree byte
// for byte. A comparer can neither lose a path nor change a count, so what
// that second reference agrees with is the same paths in another order and
// what is derived from the order (fingerprints, revisions, proofs). The two
// references must differ on the row themselves, or the order explains nothing.
// It never judges a scenario whose calls race (`row.concurrent`): there two
// references differ by which call came first, and the row is replayed instead.
//
// The same-place rule (`same-place`) is of the second kind and holds against
// the frozen JavaScript reference too: where two operations changed the same
// place of a text the JavaScript mixed both texts and this build names a
// conflict. It judges only the scenarios and paths of `SAME_PLACE_CASES`,
// again against the reference with nothing changed but that its publication
// names the conflict for exactly those paths (`namedConflictReference`).
//
// Every rule has `plants`: wrong results that must not pass under it. The
// first row a rule covers is judged again with each plant applied to the
// candidate; a plant that is not caught fails the run. `expected` says which
// runs must use the rule: there an unused rule fails the run too.
import { cpSync, existsSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { releaseSelected } from '../ledger-native/ledger-reference.mjs';

export const ORDER_RULE = 'path-order';
export const SAME_PLACE_RULE = 'same-place';
/** Each scenario in which two operations change the same place of a text, and the paths they do it at. */
export const SAME_PLACE_CASES = Object.freeze({
  // The third lease and an outside write each replace the whole text of the file.
  'segment-lease': ['src/m8/f8.js'],
});
const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
const error = (code, status) => ({ name: 'Error', message: code, code, status });
const lost = (cause) => ({ ...error('session_changes_unavailable', 503), cause });
/** The methods X2d-0 removed from the change runtime. */
export const REMOVED_METHODS = Object.freeze(['legacyBlob', 'legacyHistory']);

/**
 * The rules of the change-runtime mode. `matches(difference, row)`: `row` is
 * `{ observers, crashed }` (the recording's `changes.open` observers; whether
 * a crash point ran). `plants`: `[what, (candidate) => void]` on
 * `{ calls, methods, state }`.
 */
export const CHANGE_RULES = Object.freeze([
  { id: 'legacy-methods-removed', suites: ['scenarios'],
    reason: 'X2d-0 deleted legacyBlob and legacyHistory: only the 1.x Revert path called them, and no 2.x release has it',
    matches: ({ check, where, detail }) => check === 'call-result' && where === 'ready' && same(detail, { missing: REMOVED_METHODS }),
    plants: [['a third method gone', ({ methods }) => { methods.splice(methods.indexOf('changes.diff'), 1); }]] },
  { id: 'worker-exit-cause', suites: ['segments'],
    reason: 'v2.0.14 runs the change runtime in the host, so a killed one answers nothing: the first error is the harness\'s own, the second the ledger owner\'s, which adds the exit and a code to the cause; no product decision reads that cause',
    matches: ({ check, detail }, { crashed }) => crashed && check === 'call-error'
      && same(detail, { first: lost({ name: 'Error', message: 'worker_exit' }), second: lost({ name: 'Error', message: 'worker exited with SIGKILL', code: 'worker_exit' }) }),
    plants: [
      ['another cause code', ({ calls }) => { failed(calls, 'session_changes_unavailable').cause.code = 'mutation_storage_corrupt'; }],
      ['another error code', ({ calls }) => { failed(calls, 'session_changes_unavailable').code = 'mutation_runtime_unavailable'; }],
    ] },
  { id: 'legacy-restore-removed', suites: ['scenarios', 'segments'],
    reason: 'X2d-0 deleted the change runtime\'s own restore: without restoreOwned a restore is refused; the one composition of the product (application.js) always passes it',
    matches: ({ check, where, detail }, { observers }) => observers?.restoreOwned === false && / restore$/.test(where)
      && ((check === 'call-error' && same(detail, { first: error('working_tree_changed', 409), second: error('mutation_runtime_unsupported', 409) }))
        || (check === 'steps' && same(detail, { first: [['changes_queue_wait', 1], ['changes_transaction', 1]], second: [] }))),
    plants: [['another refusal', ({ calls }) => { failed(calls, 'mutation_runtime_unsupported').code = 'mutation_storage_corrupt'; }]] },
  { id: ORDER_RULE, suites: ['scenarios', 'segments'],
    reason: 'X2a: v2.0.14 orders a receipt\'s and a restore\'s paths by locale, this build by code unit; the order enters fingerprints, revisions and proofs',
    plants: [
      ['a path lost from a summary', ({ calls }) => { summary(calls).splice(0, 1); }],
      ['a changed count', ({ calls }) => { summary(calls).find((file) => Number.isInteger(file.additions)).additions += 1; }],
      ['a path lost from a stored row', ({ state }) => { stored(state).splice(0, 1); }],
      ['a wrong error code', ({ calls }) => { failed(calls, 'summary_detail_expired').code = 'mutation_storage_corrupt'; }],
    ] },
]);
const otherBytes = ({ dir }) => { const file = projectFile(path.join(dir, 'project')), bytes = readFileSync(file); writeFileSync(file, Buffer.concat([bytes, Buffer.from('x')])); return () => writeFileSync(file, bytes); };
/** The rules of the mutation ledger's segment replay. Plants act on `{ run, after, dir }` (the replay, its calls after the cut, its parked stage) in place and return their undo. */
export const LEDGER_RULES = Object.freeze([
  { id: ORDER_RULE,
    reason: 'X2a: a file restore\'s proof is a digest over its paths in order (v2.0.14 by locale, this build by code unit), so a proof one version took is stale to the other',
    plants: [
      ['a wrong error code', ({ run, after }) => undoable(refusal(run, after, 'restore_proof_stale'), 'code', 'mutation_storage_corrupt')],
      ['a file left with other bytes', otherBytes],
    ] },
  { id: SAME_PLACE_RULE,
    reason: 'the JavaScript mixed the texts of two operations that changed the same place, letter by letter, and named nothing; this build keeps the present text and names a conflict',
    plants: [
      ['a conflict not named', ({ run, after }) => { const value = conflicted(run, after); return undoable(value, 'conflicts', value.conflicts.slice(1)); }],
      ['a file left with other bytes', otherBytes],
    ] },
]);
/** The first published call after the cut whose answer names a conflict. */
const conflicted = (run, after) => {
  for (const name of after) {
    const call = run.calls[name];
    const entry = call && run.generations[call.generation]?.entries.find(({ dir, message }) => dir === 'w2h' && message.type === 'result' && message.id === call.seamID && !message.failed && message.value?.conflicts?.length);
    if (entry) return entry.message.value;
  }
  throw new NotHere();
};
const undoable = (object, key, value) => { const old = object[key]; object[key] = value; return () => { object[key] = old; }; };
/** The first file of the parked project, outside its .git. */
const projectFile = (project) => {
  const entry = existsSync(project) && readdirSync(project, { recursive: true, withFileTypes: true })
    .filter((file) => file.isFile() && !path.relative(project, file.parentPath).split(path.sep).includes('.git')).sort((a, b) => (a.name < b.name ? -1 : 1))[0];
  if (!entry) throw new NotHere();
  return path.join(entry.parentPath, entry.name);
};
/** The error of the first call after the cut refused with `code`. */
const refusal = (run, after, code) => {
  for (const name of after) {
    const call = run.calls[name];
    const entry = call && run.generations[call.generation]?.entries.find(({ dir, message }) => dir === 'w2h' && message.type === 'result' && message.id === call.seamID && message.failed && message.error?.code === code);
    if (entry) return entry.message.error;
  }
  throw new NotHere();
};
/** Thrown by a plant whose target the row does not hold: it is tried on the rule's next row. */
class NotHere extends Error {}
const failed = (calls, code) => {
  const outcome = Object.values(calls).find((entry) => entry?.ok === false && entry.error?.code === code);
  if (!outcome) throw new NotHere();
  return outcome.error;
};
/** The files of the first successful answer that lists some (`{ files: [{ path, additions, ... }] }`). */
const summary = (calls) => {
  const files = Object.values(calls).map((entry) => (entry?.ok ? entry.value?.files : null)).find((list) => Array.isArray(list) && list.some((file) => Number.isInteger(file?.additions)));
  if (!files) throw new NotHere();
  return files;
};
/** A stored `rows/…` page of the candidate's state, as a list written back when the plant is done. */
const stored = (state) => {
  const key = [...state.keys()].find((name) => name.startsWith('rows/') && JSON.parse(state.get(name)).length > 1);
  if (!key) throw new NotHere();
  const list = JSON.parse(state.get(key));
  return { splice: (...args) => { list.splice(...args); state.set(key, JSON.stringify(list)); } };
};

/** The release's path comparers: each file, and how many `localeCompare` calls it holds. */
const COMPARERS = Object.freeze({ 'session-changes-receipts.js': 2, 'session-changes-store.js': 2, 'session-mutations.js': 2 });
const orderedLibs = new Map();
/** A copy of the release's `libDir` whose ledger and change store order by code unit, nothing else changed. */
export function codeUnitRelease(workspace, libDir) {
  const key = `${workspace.dir}\0${libDir}`;
  if (orderedLibs.has(key)) return orderedLibs.get(key);
  const target = path.join(workspace.dir, 'code-unit-release', String(orderedLibs.size), 'lib');
  rmSync(target, { recursive: true, force: true });
  cpSync(libDir, target, { recursive: true });
  cpSync(path.join(libDir, '../package.json'), path.join(target, '../package.json'));
  const holding = readdirSync(target).filter((name) => /^session-(changes|mutation)/.test(name) && !name.endsWith('.test.js') && readFileSync(path.join(target, name), 'utf8').includes('.localeCompare('));
  if (!same(holding.sort(), Object.keys(COMPARERS))) throw new Error(`code-unit release: locale comparers in ${holding.join(', ')}, expected ${Object.keys(COMPARERS).join(', ')}`);
  for (const [name, count] of Object.entries(COMPARERS)) {
    const file = path.join(target, name);
    let replaced = 0;
    const source = readFileSync(file, 'utf8').replace(/\b(\w+(?:\.\w+)?)\.localeCompare\((\w+(?:\.\w+)?)\)/g, (_, left, right) => { replaced += 1; return `(${left} < ${right} ? -1 : ${left} > ${right} ? 1 : 0)`; });
    if (replaced !== count) throw new Error(`code-unit release: ${replaced} comparers replaced in ${name}, expected ${count}`);
    writeFileSync(file, source);
  }
  orderedLibs.set(key, target);
  return target;
}

/** The reference's last ground for a conflict; the named conflict is added before it. */
const LAST_GROUND = '          || changesMode && permissions(current) !== permissions(before)';
const namedLibs = new Map();
/** A copy of the reference's `libDir` whose publication names a conflict where `paths` were changed since by another operation, nothing else changed. */
export function namedConflictReference(workspace, libDir, paths) {
  const key = `${workspace.dir}\0${libDir}\0${paths.join('\0')}`;
  if (namedLibs.has(key)) return namedLibs.get(key);
  const target = path.join(workspace.dir, 'named-conflict-reference', String(namedLibs.size), 'lib');
  rmSync(target, { recursive: true, force: true });
  cpSync(libDir, target, { recursive: true });
  cpSync(path.join(libDir, '../package.json'), path.join(target, '../package.json'));
  const file = path.join(target, 'session-mutations.js'), parts = readFileSync(file, 'utf8').split(LAST_GROUND);
  if (parts.length !== 2) throw new Error(`named-conflict reference: ${parts.length - 1} places to name a conflict, expected 1`);
  writeFileSync(file, parts.join(`          || entry && changesContent && ${JSON.stringify(paths)}.includes(file) && (current?.hash ?? null) !== (before?.hash ?? null) && current?.hash !== entry.hash\n${LAST_GROUND}`));
  namedLibs.set(key, target);
  return target;
}

/**
 * Judges rows by `rules`. `judge(row, compare)`: `compare({ ordered, named, plant })`
 * resolves the differences of the candidate against the reference (with
 * `ordered` the code-unit release, with `named` the reference naming the
 * conflicts of `row.scenario`'s same-place paths) with `plant` applied to the
 * candidate, or null when the row has no such reference;
 * `referencesDiffer(which)` whether that reference differs from the unchanged
 * one. Resolves `{ rules, differences }`: what no rule covers. Unless the
 * run's reference is the release only the same-place rule is active.
 */
export function createRuleJudge(rules, { log = () => {}, samePlace = SAME_PLACE_CASES } = {}) {
  const used = new Map(), planted = new Set(), failures = [];
  const has = (id) => rules.some((rule) => rule.id === id);
  const exact = (differences, row) => {
    const names = new Set(), rest = [];
    for (const difference of differences) {
      const rule = releaseSelected() && rules.find((entry) => entry.matches?.(difference, row));
      if (rule) names.add(rule.id); else rest.push(difference);
    }
    return { names, rest };
  };
  /** The changed references a row may be judged against, the smallest change first. */
  const references = (row) => {
    if (row.concurrent) return [];
    const ordered = releaseSelected() && has(ORDER_RULE), named = has(SAME_PLACE_RULE) && Object.hasOwn(samePlace, row.scenario ?? '');
    return [...(ordered ? [{ ordered: true, named: false }] : []), ...(named ? [{ ordered: false, named: true }] : []), ...(ordered && named ? [{ ordered: true, named: true }] : [])];
  };
  const verdict = async (row, compare, plant) => {
    const first = exact(await compare({ ordered: false, named: false, plant }), row);
    if (!first.rest.length) return first;
    let left;
    for (const which of references(row)) {
      const differences = await compare({ ...which, plant });
      if (!differences || !(await compare.referencesDiffer(which))) continue;
      const again = exact(differences, row);
      if (!again.rest.length) return { names: new Set([...first.names, ...(which.ordered ? [ORDER_RULE] : []), ...(which.named ? [SAME_PLACE_RULE] : [])]), rest: [] };
      left = again.rest;
    }
    return left ? { ...first, ordered: left } : first;
  };
  return {
    get active() { return releaseSelected(); },
    async judge(row, compare) {
      const { names, rest, ordered } = await verdict(row, compare);
      if (rest.length) return { rules: [], differences: rest, ...(ordered ? { ordered } : {}) };
      for (const id of names) {
        used.set(id, [...(used.get(id) ?? []), row.name]);
        for (const [what, plant] of rules.find((rule) => rule.id === id).plants) {
          const key = `${id}: ${what}`;
          if (planted.has(key)) continue;
          try {
            const caught = (await verdict(row, compare, plant)).rest.length > 0;
            planted.add(key);
            if (!caught) failures.push(`rule ${key} was not caught on ${row.name}`);
            log(`${caught ? 'passed' : 'failed'} rule ${key}: ${caught ? 'still fails' : 'SWALLOWED'} on ${row.name}`);
          } catch (cause) { if (!(cause instanceof NotHere)) throw cause; }
        }
      }
      return { rules: [...names], differences: [] };
    },
    /** `{ used: {rule: rows}, problems }`: `expected` rule ids must have been used, each used rule's plants all applied and caught. */
    finish(expected = []) {
      const problems = [...failures];
      for (const id of expected) if (!used.has(id)) problems.push(`rule ${id} covered no row: remove it`);
      for (const id of used.keys()) for (const [what] of rules.find((rule) => rule.id === id).plants) if (!planted.has(`${id}: ${what}`)) problems.push(`rule ${id}: no row could hold its plant (${what})`);
      return { used: Object.fromEntries(used), problems };
    },
  };
}
