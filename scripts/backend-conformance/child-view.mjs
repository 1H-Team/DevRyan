// What the harness sees of a child process from outside, and how the tap writes the same from inside (BH18): a
// candidate's children are seen through its PATH shim (observe.mjs), the reference's through the tap (tap.mjs), and
// the comparer holds the reference's to what the shim can see (compare.mjs outsideView). Node built-ins only: the
// tap loads it as a preload, and scripted.test.mjs runs a copy of it alone (scripted-plants.full.test.mjs).
import crypto from 'node:crypto';
import fs from 'node:fs';

/** Variables a POSIX shell sets or exports itself (the shim's, not the candidate's): never compared. */
export const SHELL_VARIABLES = Object.freeze(['PWD', 'OLDPWD', 'SHLVL', '_']);

/** The digest a child's environment value is written as (the tap's and the shim's alike). */
export const digestOf = (value) => `sha256:${crypto.createHash('sha256').update(String(value)).digest('hex').slice(0, 16)}`;

/**
 * What changed from environment `launch` (an object) to `pairs` (NAME=value strings): `{ inherited: false, set,
 * unset }`, each value set as its digest; the shell's own variables left out.
 */
export function environmentChange(launch, pairs) {
  const given = new Map();
  for (const pair of pairs) { const at = pair.indexOf('='); if (at > 0) given.set(pair.slice(0, at), pair.slice(at + 1)); }
  const set = {};
  for (const [key, value] of given) if (!SHELL_VARIABLES.includes(key) && launch[key] !== value) set[key] = digestOf(value);
  const unset = Object.keys(launch).filter((key) => launch[key] !== undefined && !given.has(key) && !SHELL_VARIABLES.includes(key)).sort();
  return { inherited: false, set, unset };
}

/**
 * What a child's stdin is, from its spawn options' `stdio`, in the shim's words: a pipe (Node's 'pipe', a socket
 * pair on macOS), 'char' for 'ignore' (/dev/null, a character device), or 'inherited' (the spawning process's own,
 * which a candidate's own differs from).
 */
export function stdinKindOf(stdio) {
  const first = Array.isArray(stdio) ? stdio[0] : stdio;
  const type = first && typeof first === 'object' ? first.type : first;
  if (type === undefined || type === null || type === 'pipe' || type === 'overlapped') return 'pipe';
  if (type === 'ignore') return 'char';
  return 'inherited';
}

/** A working directory as the child's own `pwd -P` names it; null when none is given or it cannot be resolved. */
export function realCwd(cwd) {
  if (!cwd) return null;
  try { return fs.realpathSync(String(cwd)); } catch { return null; }
}

/** How many of `effects` (an exchange's, in order) are children still running: 0 when a new child starts alone. */
export const alongsideOf = (effects) => effects.filter((item) => item.kind === 'child' && item.finished === false).length;

/** The comparer's list of each effect kind the tap writes (rule effects). */
const LIST_OF_KIND = Object.freeze({ hub: 'events', fetch: 'outbound', 'http-request': 'outbound', child: 'children' });
/**
 * What a tapped arm did while it started (BH18: a server that initializes the group's state at start, such as the
 * evidence ledger's prune, which runs `git update-ref -d` before the group is registered), from the tap's records
 * written before its first request: each `unattributed` effect in its final state (the effect-update records naming
 * it applied), as the comparer's lists `{ events, outbound, children }`. `marks`: what must never pass silently at
 * the start (a late, problem or blind record, an unattributed effect of a kind no rule compares), as texts.
 */
export function startOfTap(records) {
  const found = new Map();
  const marks = [];
  for (const record of records) {
    if (record.type === 'unattributed') found.set(record.id, record.effect);
    else if (record.type === 'effect-update' && record.list === 'unattributed' && found.has(record.id)) found.set(record.id, record.effect);
    else if (record.type === 'late' || record.type === 'problem' || record.type === 'blind') marks.push(`a ${record.type} record at the start: ${JSON.stringify(record).slice(0, 300)}`);
  }
  const effects = { events: [], outbound: [], children: [] };
  for (const effect of found.values()) {
    const list = LIST_OF_KIND[effect?.kind];
    if (list) effects[list].push(effect);
    else marks.push(`an effect of the start no rule compares: ${JSON.stringify(effect).slice(0, 300)}`);
  }
  return { effects, marks };
}
