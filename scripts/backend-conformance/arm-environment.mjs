// What a scenario's environment may give an arm, and where an arm's console goes (BH16). Pure but for the default
// writer, so the self-test (scripted.test.mjs) runs it alone. Node built-ins only.
//
// The isolation guard refuses a process whose environment holds a variable that selects a location outside the
// guard's private root (scripts/test-isolation-check.mjs). A scenario's environment (driver.mjs armEnvironment)
// may name a place inside the arm's own run roots (its HOME or its data root, both private directories of the
// harness's scratch family): the pwa-static group reads its dist folder from DEVRYAN_DIST_DIR. The group host checks
// the guard with such variables set aside; any other selector, a relative or blank one among them, is still refused.
import path from 'node:path';
import { format } from 'node:util';

const within = (child, parent) => child === parent || child.startsWith(parent.endsWith(path.sep) ? parent : `${parent}${path.sep}`);

/**
 * `env` without the selector variables (`isSelector(name)`) whose value is an absolute path inside one of `roots`;
 * a root counts only when it is an absolute path strictly inside `scratch` (the harness's scratch family), so a
 * root given from outside the harness's runs exempts nothing. Answers `{ env, exempt }` (the names set aside).
 */
export function exemptRunSelectors(env, { roots, scratch, isSelector }) {
  const family = typeof scratch === 'string' && path.isAbsolute(scratch) ? path.resolve(scratch) : null;
  const runRoots = family === null ? [] : roots.filter((root) => typeof root === 'string' && path.isAbsolute(root))
    .map((root) => path.resolve(root)).filter((root) => root !== family && within(root, family));
  const kept = {};
  const exempt = [];
  for (const [name, value] of Object.entries(env)) {
    if (isSelector(name) && typeof value === 'string' && path.isAbsolute(value) && runRoots.some((root) => within(path.resolve(value), root))) { exempt.push(name); continue; }
    kept[name] = value;
  }
  return { env: kept, exempt };
}

/**
 * Sends the group's console output (log, info, debug) to `write` (stderr): an arm's stdout carries its protocol,
 * whose first line is its ready record (the static routes print the dist folder they serve as they register).
 */
export function consoleToStderr(target = console, write = (text) => process.stderr.write(text)) {
  for (const name of ['log', 'info', 'debug']) target[name] = (...args) => { write(`${format(...args)}\n`); };
}
