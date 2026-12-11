// Test-only, and an X2c blocker: the JavaScript ledger (lib/session-mutations.js)
// for the seam test whose guarantee the session mutation host cannot carry.
// Its caller names the reason beside the call; docs/LEDGER_X2C_DELETION.md
// lists it: an error that crosses the wire as an equal error, not the same
// object (the worker host before X2b handed back a copy too: inline-only).
// The fault-injection tests that were here moved to the test-hooks build's
// fault seams in X2b-fix (scripts/ledger-native/host-fault-tests.mjs).
// X2c deletes this file once that test is dropped or re-expressed.
import { createSessionMutationRuntime } from '../lib/session-mutations.js';

/** The in-process JavaScript ledger; `drain()` is its whole cleanup. */
export const javascriptLedger = (options) => createSessionMutationRuntime(options);
