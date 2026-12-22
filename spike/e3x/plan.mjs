// What each case does, what file 40 §4.2 and the installer's code say will happen, and how a run is judged.
export const TEST_VERSION = '2.99.0'; // newer than any release and never one

// How a start of the old Electron version ends, by what its updater answers (main.mjs `whenReady` and
// `startDesktopRuntime`): a refused `beginStartup` comes before any window and ends in app.exit(1).
export const describeStart = ({ begin, accept }) => begin !== 'ok' ? 'exits without a window' : accept !== 'ok' ? 'shows a startup failure' : 'starts';

/** phase: the installer's last word; installed: what is in Applications; wayBack: the old version put back by hand. */
export const EXPECTED = Object.freeze({
  accept: { phase: 'complete', installed: 'new', wayBack: 'shows a startup failure' },
  'no-window': { phase: 'complete', installed: 'new', wayBack: 'shows a startup failure' },
  refuse: { phase: 'rolled-back', installed: 'old', wayBack: 'starts' },
  hang: { phase: 'rolled-back', installed: 'old', wayBack: 'starts' },
  silent: { phase: 'rollback-blocked', installed: 'new', wayBack: 'exits without a window' },
  crash: { phase: 'rollback-blocked', installed: 'new', wayBack: 'exits without a window' },
  'crash-late': { phase: 'rollback-blocked', installed: 'new', wayBack: 'exits without a window' },
});

/** The runs on the disposable Mac. ownHome: the account's own home and no launch environment, as a user has it. */
export const RUNS = Object.freeze({
  accept: { scenario: 'accept', secondStart: true, wayBack: 'starts' },
  'accept-own-home': { scenario: 'accept', ownHome: true, wayBack: 'shows a startup failure', remedy: true },
  refuse: { scenario: 'refuse' },
  hang: { scenario: 'hang' },
  crash: { scenario: 'crash', secondStart: true, wayBack: 'exits without a window', remedy: true },
  'crash-late': { scenario: 'crash-late' },
  silent: { scenario: 'silent' },
  'no-window': { scenario: 'no-window', secondStart: true },
});

/** Every difference between what a run showed and what was predicted; empty means as predicted. */
export function differences(name, seen) {
  const run = RUNS[name], expected = EXPECTED[run.scenario], found = [];
  const check = (what, actual, wanted) => { if (actual !== wanted) found.push(`${what}: ${actual ?? 'nothing'}, expected ${wanted}`); };
  if (seen.error) found.push(`error: ${seen.error}`);
  check('installer', seen.phase, expected.phase);
  check('installed version', seen.installed, expected.installed === 'new' ? TEST_VERSION : seen.baseline);
  check('user data missing files', seen.data?.missing?.length, 0);
  check('user data sentinel', seen.data?.sentinel, 'unchanged');
  check('user settings', seen.data?.settings, 'kept');
  if (run.wayBack && !seen.error) check('user data after the way back', seen.wayBack?.data?.missing.length, 0);
  if (expected.installed === 'old') check('old version after the rollback', seen.after?.electron?.means, 'starts');
  if (run.scenario === 'accept') check('window', seen.after?.window, 'first-frame');
  if (run.scenario === 'no-window') check('window', seen.after?.window, 'window-failed');
  if (run.wayBack) check('way back', seen.wayBack?.means, run.wayBack);
  if (run.remedy) check('way back after the update file is moved aside', seen.remedy?.means, 'starts');
  return found;
}

/** Milliseconds between the installer's `launching` and the program's answer, against the installer's 120 s. */
export function margin(phases, program) {
  const launching = phases.find(row => row.phase === 'launching')?.at, answered = program.find(row => row.event === 'accepted')?.at;
  return launching && answered ? { answeredAfterMs: answered - launching, limitMs: 120_000 } : null;
}
