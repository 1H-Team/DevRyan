// Test-only, and an X2c blocker: the JavaScript ledger (lib/session-mutations.js)
// for the seam tests whose guarantee the session mutation host cannot carry
// yet. Each caller names its reason beside the call; docs/LEDGER_X2C_DELETION.md
// lists them. They are:
// - in-process fault injection: a spy on node:fs (open, lstat, mkdir,
//   readdir, statfs, writeFile) that cannot reach the devryan-ledger process,
//   where the test fails, or would pass without observing anything;
// - progress from a host observer (onMaterialize calling executionProgress)
//   that a call queued inside devryan-ledger does not see;
// - arguments the host encodes only once its process has started, so a first
//   call does not pin them before its caller changes them;
// - an error that crosses the wire as an equal error, not the same object.
// X2c deletes this file once each has a native hook or a native test.
import { createSessionMutationRuntime } from '../lib/session-mutations.js';

/** The in-process JavaScript ledger; `drain()` is its whole cleanup. */
export const javascriptLedger = (options) => createSessionMutationRuntime(options);
