// What each case does, what the shipped installer's code says will happen, and how a run is judged.
export const TEST_VERSION = '2.99.0'; // newer than any release and never one

// How a start of the old Electron version ends, by what its updater answers (main.mjs `whenReady` and
// `startDesktopRuntime`): a refused `beginStartup` comes before any window and ends in app.exit(1).
export const describeStart = ({ begin, accept }) => begin !== 'ok' ? 'exits without a window' : accept !== 'ok' ? 'shows a startup failure' : 'starts';

const updated = { phase: 'complete', installed: 'new', wayBack: 'starts' };
const restored = { phase: 'rolled-back', installed: 'old', wayBack: 'starts' };
const stuck = { phase: 'rollback-blocked', installed: 'new', wayBack: 'exits without a window' };
const guarded = (name, end, more = {}) => ({ case: name, guardian: true, ...end, ...more });
const control = (name, end) => ({ case: name, guardian: false, ...end });

/**
 * case, guardian, kill: sealed into the test bundle (app/src/main.rs, guard/src/main.rs).
 * phase: the installer's last word; installed: what is in Applications; wayBack: the old version put back by hand at once.
 * freeze: every process of the update stands still for longer than the installer's limit, as in a sleeping Mac.
 * reopen: the user opens the app again, `stuck` after the installer gave up or `early` while it waits.
 */
export const SCENARIOS = Object.freeze({
  accept: guarded('accept', updated),
  refuse: guarded('refuse', restored),
  hang: guarded('hang', restored),
  silent: guarded('silent', restored),
  crash: guarded('crash', restored),
  'crash-late': guarded('crash-late', restored),
  'crash-after-frame': guarded('crash-after-frame', restored),
  'no-window': guarded('no-window', restored),
  // The guardian killed at each stage. After acceptance the update stays.
  'guard-killed-unrecorded': guarded('accept', restored, { kill: 'unrecorded' }),
  'guard-killed-recorded': guarded('accept', restored, { kill: 'recorded' }),
  'guard-killed-frame': guarded('accept', restored, { kill: 'frame' }),
  'guard-killed-accepted': guarded('accept', updated, { kill: 'accepted' }),
  // Nobody is left to answer: the next start does.
  'launcher-killed': guarded('accept', stuck, { kill: 'launcher', reopen: 'stuck' }),
  'launcher-killed-early': guarded('accept', updated, { kill: 'launcher', reopen: 'early' }),
  'both-killed': guarded('crash', stuck, { kill: 'failed', reopen: 'stuck' }),
  // Asleep before the acceptance: the installer finds its time over and has the first word. Asleep right after it: the
  // installer may give up on an accepted update; the guardian then ends it.
  sleep: guarded('accept', restored, { freeze: 'app-drew' }),
  'sleep-accepted': guarded('accept', updated, { freeze: 'accepted', or: { ...updated, phase: 'rollback-blocked' } }),
  'sleep-before-frame': guarded('hang', restored, { freeze: 'app-start' }),
  // The same app without the guardian.
  'control-accept': control('accept', { ...updated, wayBack: 'shows a startup failure' }),
  'control-no-window': control('no-window', { ...updated, wayBack: 'shows a startup failure' }),
  'control-crash-after-frame': control('crash-after-frame', { ...updated, wayBack: 'shows a startup failure' }),
  'control-refuse': control('refuse', restored),
  'control-silent': control('silent', stuck),
  'control-crash': control('crash', stuck),
  'control-crash-late': control('crash-late', stuck),
});

/** The runs on the disposable Mac. ownHome: the account's own home and no launch environment, as a user has it. */
export const RUNS = Object.freeze({
  accept: { wayBack: true },
  'accept-own-home': { scenario: 'accept', ownHome: true, starts: true },
  'crash': {}, 'crash-late': {}, 'crash-after-frame': {}, silent: {}, 'no-window': {},
  'guard-killed-unrecorded': {}, 'guard-killed-recorded': {}, 'guard-killed-frame': {}, 'guard-killed-accepted': { wayBack: true },
  'launcher-killed': {}, 'launcher-killed-early': {}, 'both-killed': {}, sleep: {},
  'control-accept': { wayBack: true, remedy: true }, 'control-crash': { wayBack: true, remedy: true }, 'control-crash-late': {}, 'control-no-window': {},
});
export const scenarioOf = name => RUNS[name].scenario ?? name;

/** The end a run is held to: the predicted one, or the other allowed one if the installer said that. */
export function expectedEnd(scenario, phase) {
  const plan = SCENARIOS[scenario];
  return plan.or && plan.or.phase === phase ? plan.or : plan;
}

/** Every difference between what a run showed and what was predicted; empty means as predicted. */
export function differences(name, seen) {
  const run = RUNS[name], plan = SCENARIOS[scenarioOf(name)], expected = expectedEnd(scenarioOf(name), seen.phase), found = [];
  const check = (what, actual, wanted) => { if (actual !== wanted) found.push(`${what}: ${actual ?? 'nothing'}, expected ${wanted}`); };
  if (seen.error) found.push(`error: ${seen.error}`);
  if (seen.cleanup?.length) found.push('cleanup failed');
  check('installer', seen.phase, expected.phase);
  check('installed version', seen.installed, expected.installed === 'new' ? TEST_VERSION : seen.baseline);
  check('user data missing files', seen.data?.missing?.length, 0);
  check('user data sentinel', seen.data?.sentinel, 'unchanged');
  check('user settings', seen.data?.settings, 'kept');
  if (expected.installed === 'old') { check('old version after the rollback', seen.after?.electron?.means, 'starts'); check('apps in the Dock', seen.after?.docked, 1); }
  if (plan.case === 'accept' && expected.phase === 'complete') { check('window', seen.after?.window, 'first-frame'); check('apps in the Dock', seen.after?.docked, 1); }
  if (plan.guardian && expected.phase === 'complete') { check('update record left', seen.after?.intentLeft, false); check('installer folder left', seen.after?.stageLeft, 0); check('processes beside the app', seen.after?.beside, 0); }
  if (name === 'control-no-window') check('window', seen.after?.window, 'window-failed');
  if (plan.reopen === 'stuck') { check('version after opening the app again', seen.reopened?.installed, seen.baseline); check('old version then', seen.reopened?.electron?.means, 'starts'); check('user data then', seen.reopened?.data?.missing.length, 0); }
  if (run.starts) for (const key of ['normal', 'second']) { check(`${key} start: apps in the Dock`, seen.starts?.[key]?.docked, 1); check(`${key} start: app processes`, seen.starts?.[key]?.processes, 1); }
  if (run.wayBack) { check('way back', seen.wayBack?.means, expected.wayBack); check('user data after the way back', seen.wayBack?.data?.missing.length, 0); }
  if (run.remedy) check('way back after the update file is moved aside', seen.remedy?.means, 'starts');
  return found;
}

/** Milliseconds between the installer's `launching` and the answer, against the installer's 120 s. */
export function margin(phases, program) {
  const launching = phases.find(row => row.phase === 'launching')?.at, answered = program.find(row => ['accepted', 'rollback-requested', 'refused'].includes(row.event))?.at;
  return launching && answered ? { answeredAfterMs: answered - launching, limitMs: 120_000 } : null;
}
