// The `pause` step (BH16): the driver waits a stated time on every arm, so a group's time-bounded state (the PWA
// manifest's 5 s session-shortcut cache) can be judged both while it holds and after it has lapsed. Pure apart from
// the timer, so the self-test (scripted.test.mjs) runs it alone. Node built-ins only.

/** The longest pause a step may ask for (a row's wait stays short; the cache it serves is 5 s). */
export const PAUSE_MAX_MS = 10_000;

/** The problems of a pause step's duration (an integer of milliseconds, 1 to PAUSE_MAX_MS). */
export function pauseProblems(where, ms) {
  if (!Number.isInteger(ms) || ms < 1 || ms > PAUSE_MAX_MS) return [`${where}: a pause waits an integer of milliseconds from 1 to ${PAUSE_MAX_MS}`];
  return [];
}

/**
 * Waits `ms` and answers how long the wait took by `now` (a timer may fire early by a millisecond's rounding; the
 * wait is repeated until the clock says `ms` has passed, so a pause is never shorter than it says).
 */
export async function pauseFor(ms, now = Date.now) {
  const start = now();
  for (let left = ms; left > 0; left = ms - (now() - start)) await new Promise((resolve) => { setTimeout(resolve, left); });
  return now() - start;
}
