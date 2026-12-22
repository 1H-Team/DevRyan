# Deleting the JavaScript ledger (X2c)

The session mutation ledger runs in `devryan-ledger` behind `createSessionMutationHost` (X2b, X2w). This file is what plan package X2c deletes, what stays, and what blocks it, as prepared by X2c-prep, and (below) what X2c did.

## Done in X2c (2026-12-18)

X2c deleted the files listed under "Files X2c deletes", `test/javascript-ledger.js` with them, moved the types to `session-mutation-host.d.ts` and the barrel to it, and removed the WebAssembly half of the ledger core (the crate's export layer, its `cdylib` build, the module, its provenance and loader). The deleted files were byte-identical at `LEDGER_REFERENCE_COMMIT` and at the deletion's parent, so the frozen reference needed no new pin. The fates below held, with these changes:
- The hand-written sequences of `session-mutation-text.test.js` are `hand` rows of `text.tsv` (`generate-text.mjs` `handCases`, replayed by `packages/harness-runtime/native/ledger-core/tests/text.rs`), each with the test's own expectations asserted at generation.
- Every "to re-express at the seam" case is in `lib/session-mutations.preparation-switches.test.js`, on the host: verified object identities across a restart (and a corrupted object refused), the persistent verification kill switch, a cancelled fast preparation, restamp batches (`DEVRYAN_LEDGER_RESTAMP_BATCH`), the ancestry compaction kill switch (rows decoded with the reference's codec), a lease ref that no longer names the view tree, and the read-only shell. "Synchronous walks build the same views" stays dropped, covered by the dual run.
- `session-mutations.revert-restore`'s "guarded negative cancellation rechecks queued authority" runs on the host and asserts the copied error (`message`, `code`) and that the guard ran twice; the identity check (`toBe(cause)`) pinned the inline path, which no longer exists.
- `object-durability.test.js` imported `session-mutation-files.js`, which this list missed. Its "known content is hashed without another copy, sync or link" case is dropped (the object differential's system-call traces cover it); its pending-directory case marks the directory with `markObjectDirectoryPending` instead.
- `scripts/build-ledger-core.mjs` stays as the crate's check (`--verify`: fmt, clippy, `cargo test`), with its CI step, its `validate` entry and its `test-select` line: the crate's own tests are the only gate on it outside `devryan-ledger`'s build. The rebuild check, `--check` and the provenance tests went.
- `scripts/cache-guard.mjs` lets the folders above an output appear with it: `lib/native` held only tracked WebAssembly files and the gitignored binary, and now has no tracked file.

## The frozen reference

The harnesses that judge the native ledger against the JavaScript one no longer read the JavaScript from the working tree. `scripts/ledger-native/ledger-reference.mjs` names the reference commit (`LEDGER_REFERENCE_COMMIT`, `396bc2610f99d4b5df01eb9e8c9889276a976210`, the program branch before X2c-prep) and checks out `packages/harness-runtime/package.json` and `packages/harness-runtime/lib` at that commit with `git worktree add --detach --no-checkout` under `<os tmpdir>/devryan-ledger-reference/`, once per run. The checkout is removed on success, failure and interruption (`createRunRoot`). Child processes reuse it through `LEDGER_REFERENCE_ROOT`; a harness that clears `LEDGER_*` from a child's environment passes it back explicitly, so a child killed by a crash point never owns a checkout. On CI the commit is fetched first, because CI's clone is shallow. A second commit, `RELEASE_REFERENCE_COMMIT` (v2.0.14, the last release whose ledger was JavaScript), is checked out the same way by `ledger-release-differential.mjs` and by any harness run with `LEDGER_REFERENCE_SELECT=release`; it does not depend on the working tree's JavaScript ledger either.

The following read the reference:
- the dual-run reference arm and replays;
- the segment replay's JavaScript prefix writer;
- the mutants;
- the crash-point and contention suites;
- the native differentials that `--verify` runs;
- the perf scripts (`--runtime` still overrides);
- the aged-profile corpus writer;
- the text vector generator (`generate-text.mjs`);
- the old comparator of `session-mutations.restore-order.test.js`.

These keep reading the working tree, because X2c keeps their modules:
- the codec and host-transport differentials, which test the product's own transport;
- the lock, store, object-database and child arms (`atomic-js-arm`, `atomic-js-worker`, `store-js-arm`, `odb-js-arm`, `child-js-arm`), which judge the Rust against `atomic-file.js`, the store and its trees, the Git runner and `object-durability.js`.

The context arm (`ctx-js-arm`) is the exception: it shares `stub-interpreter.mjs` with the prototype arms, which run the reference's worker in the same process, so it reads the reference's `execution-admission.js` and stall clock. Those two stay in the product, and a later change to them is not cross-checked by this arm. The cost is one partial checkout per run, about 0.15 s.

## Files X2c deletes

In `packages/harness-runtime/lib`:
- `session-mutations.js` (3,326 lines) and `session-mutations.d.ts`, once its types have moved (below);
- `session-mutation-files.js`;
- `session-mutation-text.js`;
- `session-mutation-worker.js`;
- `ledger-core.js`, and `native/ledger-core.wasm` and `native/ledger-core.json`;
- the internal tests:
  - `session-mutations-views.test.js`;
  - `session-mutations.ancestry-compaction.test.js`;
  - `session-mutations.baseline-cache.test.js`;
  - `session-mutations.latency-budget.test.js`;
  - `session-mutation-text.test.js`;
  - `session-mutation-text.reference.test.js`;
  - `ledger-core.test.js`;
  - `object-durability.test.js`, only if `object-durability.js` goes.

The fate of each test's assertions is given below.

Also deleted:
- `javascript-ledger.js` in `packages/harness-runtime/test/`, after its blockers are gone (below).
- The WebAssembly half of `scripts/build-ledger-core.mjs`, its `--verify` rebuild check, the CI step `ci.yml:46-60`, `validate.mjs:99-103` (`isLedgerCoreInput`) and `test-select.mjs:60`. The crate stays, because the native ledger and `packages/native` compile it by path. `CRATE_DIR` and the toolchain helpers that `check-native.test.mjs` and `toolchain-pins.test.mjs` import stay or move.

These stay until X2d:
- `session-changes-git.js`, `-store.js`, `-trees.js`, `-snapshot.js`;
- `object-durability.js`, `atomic-file.js`, `execution-io-pool.js`, `host-stall-clock.js`;
- `session-mutation-wire.js` and `session-mutation-line.js`.

The tests of these modules are not affected.

## Importers left after X2c-prep

None outside the reference worktree, except the following.

Product type imports (`import type`) move to `session-mutation-host.d.ts`:
- `index.d.ts:1`;
- `session-mutation-host.d.ts:1`;
- `session-reboot-recovery.d.ts:1`;
- `session-revert-coordinator.d.ts:1`;
- in `packages/web/server/lib/opencode/runtime-host/`: `native-admission-owner.d.ts`, `native-context-assets.d.ts`, `native-cursor-owner.d.ts`, `native-cursor-recovery.d.ts`, `native-interview-document.d.ts`, `native-plan-denial-owner.d.ts`, `native-recovered-input.d.ts:12`, `native-session-removal.d.ts`;
- `scripts/opencode-v2-native/admission-gates.test.ts:21`.

Test imports, the X2c blockers:
- `javascript-ledger.js` in `packages/harness-runtime/test/`;
- the internal tests above.

Configuration that names the files:
- `scripts/feature-test-matrix.mjs:20,49,57-58,344`;
- `scripts/packaged-app.config.mjs:16,42,49-50` and `scripts/check-packaged-app.test.mjs:104-118,195-196`;
- `packages/electron/tests/packaging-payload.test.mjs:124`;
- `scripts/test-runner-utils.test.mjs:347-383`;
- `scripts/js-lint-baseline.json` (`session-mutation-text.test.js`) and `scripts/test-unit-timings.json` (the deleted tests).

## The types that move to the host's `.d.ts`

From `session-mutations.d.ts` to `session-mutation-host.d.ts`:
- `NativeRemovalMember`, `NativeRemovalDisposition`, `NativeRemovalIntent`, `NativeAdmissionState`;
- `MutationScope`, `MutationLeaseAttempt`, `ReviewedToolEffectInput`, `MutationFile`, `MutationPublication`, `MutationLease`, `MutationTarget`, `MutationRevertResult`, `MutationBoundary`, `MutationTransaction`, `MutationTransactionReference`;
- `SessionMutationRuntime`;
- the options of `createSessionMutationRuntime`, as the host's own options type. `createSessionMutationHost` takes `Parameters<typeof createSessionMutationRuntime>[0]` today. Drop the options the host does not forward: `preparedBaselines`, `synchronousWalks`, `ownerLockClaims`, `windowsOwner`, `windowsLauncher`, and `gitRunner`, which the host refuses.

`createSessionMutationRuntime` and `preparedBaselineUsage` go with the file.

## The barrel lines

- `index.d.ts:1`: `export type * from './lib/session-mutations.js';` becomes the same from `./lib/session-mutation-host.js`.
- `index.js` exports only `createSessionMutationHost` (`:22`), so it keeps that line.

## The 13 Windows references in `session-mutations.js`

All of them go with the file. Nothing else in the repository passes `windowsOwner` or `windowsLauncher`, and the native ledger runs on macOS and Linux only.

- `:305`: the `windowsOwner` and `windowsLauncher` options of `createSessionMutationRuntime`.
- `:417`: `syncPendingObjectDirectory(root, { windowsLauncher })`.
- `:429-430`: the `win32` storage directory, and `writeFileAtomic(..., { windowsOwner })`.
- `:541-543`: `private_windows_storage_authority_unavailable` and `ensureDirectory(storage)`.
- `:560`: the owner lock's `windowsLauncher`.
- `:579-580`: the root and `objects` directories.
- `:2275-2290`: the `win32` view and working-directory creation of a lease.

## What `packages/harness-runtime/DOCUMENTATION.md` loses

- `:546-551`: the JavaScript ledger worker kept as the reference. This becomes the frozen reference of this file.
- `:710-712`: the `gitRunner` paragraph and its latency-budget test. `:2631` and `:3224` keep only the host's refusal.
- `:273-276`, `:471`, `:1694`, `:2747`: `createSessionMutationRuntime`. These become `createSessionMutationHost`.
- `:805`: the baseline-cache test. `:738` names the view-reuse seam test, which stays.
- `:948`: the latency-budget test.
- "Rust ledger core" (`:957` on):
  - the WebAssembly module, its loader and provenance (`:960-1084`, `ledger-core.js`, `ledger-core.{wasm,json}`, `build-ledger-core.mjs`, `ledger-core.test.js`, `session-mutation-text.reference.test.js`);
  - `:1152-1163`, where it names the JavaScript tests.

  The crate's own sections stay.
- The JavaScript source citations in "Ordering" (`:1253`), "The codecs in the crate" (`:1327-1386`), "Native ledger process" (`:1672`, `:1899-1938`, `:2240`), "The content object store" (`:2679-2723`), "The read-only runtime" (`:2747`), "Ledger maintenance" (`:2837`) and "The mutating core" (`:2892`). Each becomes "the reference's `session-mutations.js`" with its commit, or goes.

## What `docs/TESTING.md` loses

- `:25` and `:46`: the ledger core check and its CI step (`build-ledger-core.mjs --verify` and the tracked module).
- `:215`: the worker protocol's "Field meanings as in `session-mutation-worker.js`". This becomes the reference's file.
- `:243`, `:275`: the citations of `session-mutations.js` and `session-mutation-files.js`. These become the reference's.
- `:166-167`: "against the product worker". The self-test and the full run already replay the reference.

## X2c blockers: seam tests still on the JavaScript ledger

X2c-prep moved every seam-class test to the host, except for 16 tests in 7 files. X2b-fix moved to the host the three concurrency-receipts progress tests (observer progress now reaches queued calls), direct-receipts "queued finish pins…" (the host encodes a call when it is made), and the native graph fixture with its 13 graph tests (the product build writes nothing on stderr; the fixture, which most graphs run bundled, names the repository's binary, because a bundled `session-mutation-native.js` is not beside `lib/native`, and no product path bundles the host). One test is still marked `X2c blocker (<reason>)` beside its `javascriptLedger` call; its assertions are unchanged, and X2c decides its fate.

**In-process fault injection: moved to the test-hooks build in X2b-fix.** A `spyOn` on `node:fs` cannot reach `devryan-ledger`. The test-hooks build has fault seams instead (`seams.rs`, no-ops in the product's `seams_off.rs`): with the host's test-only `fsFaults: { ops, on }` it asks the host before each named call (`fs-fault`) and `on({ op, path })` answers as the spy did (a throw fails the call, an object is what `statfs` reports). The 15 tests left their suites for `scripts/ledger-native/host-fault-tests.mjs`, which the native verify runs under `bun test` on that build (`host-transport-differential.mjs`), with a sixteenth X2c moved there (ancestry compaction, below); with the seams disarmed 13 of the 15 fail, and the two that passed without observing anything now assert that the spy reached the ledger. Their other assertions are the suites' own. Three mechanics changed, each stated beside its test: the `readdir` tests run with `DEVRYAN_LEDGER_SYNC_WALKS=0`, the asynchronous walks they were written against (the worker, like the native ledger by default, lists with `readdirSync`, which no spy saw); "a real call never settles for a dirty warm pass" finds the install re-check as the file's fourth stat, not by `inspectMutationFile` in a stack; and "slow unchanged workspace enumeration" matches the project's real path, where on macOS the suite's `/var/...` prefix matched none of the ledger's calls. The tests, by the suite they came from:
- `session-mutations-lock-timing`: "native registration outside any execution context reports lock wait and hold time" (`mkdir`).
- `session-mutations-inputs`: "a real call never settles for a dirty warm pass" (`lstat`).
- `session-mutations.concurrency-receipts`:
  - "slow reconciliation retains I/O ownership" (`open`);
  - "exhausted storage cancels preparation" (`statfs`);
  - "changing file stamps stop preparation" (`lstat`);
  - "concurrent ledger changes are bounded" (`lstat`);
  - "slow unchanged workspace enumeration keeps concurrent preparation making progress" (`readdir`).
- `session-mutations.direct-receipts`:
  - "maintenance compacts inline baselines in place" (`lstat`);
  - "a failed shared commit acknowledges no call" (`writeFile`, a loose object's included).
- `session-mutations.git-ingest`:
  - "a writer committing between first-build batches is re-read" (`open`);
  - "a warm first build yields its lock to a queued call" (`lstat`);
  - "warm enumeration is bounded even for empty directories" (`readdir`);
  - "foreground observation stops a slow warm walk" (`readdir`).
- `session-mutations.lease-ownership`:
  - "read-only lease and outcome lookups do not stage Git metadata" (`writeFile`);
  - "control admission and finish never inspect or copy project files" (`readdir`).

**A view parked across processes.** View reuse parks a published lease's view only when the runtime that finishes it holds the view's record from its preparation (`viewRecords`, `session-mutations.js:2054`, checked at `:2716-2724`), in memory. The worker host before X2b ran that runtime in its worker (267ce650, `session-mutation-worker.js:39`) and started a new worker after an exit with empty records, so a view prepared before a worker restart and completed after it was not parked either. The native ledger keeps the records per process the same way; no change. `view-reuse` completes its leases inside the `withLedgerEnv` block that prepared them.

**Behaviour the host does not have.** These are product findings, not fixture limits:
- `session-mutations.revert-restore`: "guarded negative cancellation rechecks queued authority". The guard's error comes back as an equal error, not the guard's own object (`rejects.toBe(cause)`). Passing on the host would need `toBe` weakened to `toMatchObject`. X2b-fix found this is not a port defect: the product's JavaScript path before X2b, the worker host, also handed back a copy (at 267ce650, `session-mutation-host.js:148` encoded the guard's error into `callback-result`, the worker's `session-mutation-worker.js:105` rejected with `decodeWireError`, and `session-mutation-host.js:132` rejected the call with a second `decodeWireError`, a new `Error` each time, `session-mutation-wire.js:61`). The test pins the inline path only (Bun, Windows, `DEVRYAN_LEDGER_WORKER=0`), and X2c decides whether it is dropped with that path or re-expressed for the copy.

## The internal tests: each assertion's fate

"Seam" names a test that now runs on the host. "Dual run" names a scenario or segment that judges the native ledger against the frozen reference (`docs/TESTING.md`, the dual-run section).

**Moved to the seam in X2c-prep, unchanged.** They now run on the host:
- `session-mutations.ancestry-format.test.js`, both tests. The "format 1 reader" in them is `session-changes-store.js`'s list, the older host's reader, and it stays.
- `session-mutations.complexity-guard.test.js`, all 5 tests. The host forwards `complexity` and the native ledger reads `DEVRYAN_LEDGER_COMPLEXITY_GUARD`.

**`session-mutations-views.test.js`**
- "the fast materializer builds the same view, publication reuses untouched stamps": *dropped*. `createViewMaterializer` is the JavaScript's materializer. The guarantee now lives in:
  - the seam `view-reuse` "a prewarmed child view ... equals a full copy" and `view-freshness`;
  - dual run `coverage-views`, `segment-lease` and `segment-prewarm`, which compare views, stamps and publications against the reference.
- "never writes through planted links and defers existing entries": *dropped* for the materializer. Planted links are covered by the seam `view-reuse` "only provably untouched parked files are adopted, never through a planted link" and by dual run `segment-edges` (a symbolic link).
- "synchronous walks build the same views": *dropped*. `synchronousWalks` is the worker's mode, which the host does not forward. The native ledger reads `DEVRYAN_LEDGER_SYNC_WALKS`, and dual run `worker` against `process` covers both walks. X2c can re-express it at the seam with `withLedgerEnv`.
- "verified object identities survive a restart" and "the persistent verification kill switch": *to re-express at the seam*. The native ledger reads `DEVRYAN_PERSISTENT_OBJECT_VERIFY`, and the assertions read only summary steps and files: run them on the host with `withLedgerEnv` and a second host for the restart. Not done in X2c-prep.
- "a cancelled fast preparation cleans up": *to re-express at the seam*. It uses only seam calls. Not done.
- "identical-content re-stamps install in large batches": *to re-express at the seam*. It counts summary steps under `DEVRYAN_LEDGER_RESTAMP_BATCH`, which the native ledger reads. Not done.

**`session-mutations.ancestry-compaction.test.js`**
- "maintenance reduces stored closures ...": *moved to the test-hooks build* (`scripts/ledger-native/host-fault-tests.mjs`), because no other test has a writer publish the document while the pass runs: dual run `segment-compaction` and `text.tsv`'s compaction cases reduce a ledger at rest. Its `fs.access` spy is now the `writeFile` seam, asked when the pass writes the reduced pages outside the lock; one more edit after the planted closures makes those pages new, since a page already stored is not written. Its rows are decoded by the frozen reference's `session-mutation-text.js`. `ledger-planted.mjs` M17 takes the identity check out of `maintenance.rs` and this test catches it.
- "the kill switch leaves stored closures": *to re-express at the seam*. The native ledger reads `DEVRYAN_LEDGER_ANCESTRY_COMPACTION`. Not done.

**`session-mutations.baseline-cache.test.js`**: *dropped*. `preparedBaselineUsage` is a module counter of the JavaScript, and `preparedBaselines` is an option the host does not forward. The reuse is off unless `DEVRYAN_PREPARED_BASELINE_REUSE=1`, and no dual run or segment replay sets it (the harness clears `DEVRYAN_*`), so they cover only the durable rows. One test turns it on: `session-mutations.preparation-switches.test.js`, "a lease ref that no longer names the committed view tree publishes from the durable rows", which also holds that an untouched lease publishes from memory. Evictions and a restart with the reuse on have no test. By hand on 2026-12-22, with the reuse on in the reference and in the native ledger, `segment-lease`, `edits` and `reopen` replayed with no difference; with it off in the native ledger alone, only the `finish_baseline_prepared` step was missing. Its "the lease ref no longer names the view tree" case writes the store directly, and is *to re-express at the seam* with the B1 store.

**`session-mutations.latency-budget.test.js`**: *dropped*. It counts Git processes and object reads through `gitRunner`, which the host refuses. The native ledger's Git commands are counted by the segment replay's Git census (`LEDGER_DUAL_RUN_GIT_CENSUS`), which fails a row on any extra command after the cut. The "read-only shell: no reconciliation, no view copy" case is *to re-express at the seam* through summary steps.

**`session-mutation-text.test.js`** (22 tests): *dropped*. They test `applyMutationText`, the row codec, `visibleMutationRuns`, `minimizeMutationAncestry` and compaction, all in `session-mutation-text.js`. Their guarantee lives in `ledger-core/tests/text.rs`, which replays `text.tsv`: histories, codecs, minimization traces and compaction, generated by `generate-text.mjs` from the reference's `session-mutation-text.js`, now read from the frozen reference. The hand-written sequences (CRLF and UTF-8, stale inserts, surviving replacements, the 70 overlapping rewrites) are not `text.tsv` cases yet. X2c adds them to `generate-text.mjs` before deleting the file.

**`session-mutation-text.reference.test.js`**: *dropped* with the WebAssembly module. The same reference pairs are checked against the Rust core by `ledger-core/tests/diff_corpus.rs`: `scripts/build-ledger-core.mjs --verify` unpacks `mutation-diff-reference.jsonl.gz` and replays every pair and budget. The by-hand random-pair script (mutation-diff-differential, in `scripts/perf`) is deleted: after X2c it compared the frozen JavaScript with the frozen WebAssembly module, never this tree's Rust core.

**`ledger-core.test.js`** (the loader): *dropped* with the module, which it alone tests. Its "reproduces every frozen JavaScript vector" case lives on in `vectors.rs`.

**`object-durability.test.js`**: *kept*. `object-durability.js` stays until X2d.
