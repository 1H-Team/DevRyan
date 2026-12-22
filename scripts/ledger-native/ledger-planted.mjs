#!/usr/bin/env node
// Planted bugs in the native ledger's runtime (plan package L3e's read-only
// methods: ledger.rs and lock.rs; L3f's maintenance: maintenance.rs and
// atomic_file.rs; L3f's mutating core and warm family: observe.rs, with the
// identifier protocol in seams.rs; L3f's view standbys, reconciliation and
// file-restore proof: views.rs and restore.rs; L3g's leases, views and
// publication: leases.rs, views.rs and restore.rs; L3h's revert, redo and
// file-restore transactions: transactions.rs and restore.rs; its native admission, removal, continuation
// and shell families and direct receipts: natives.rs; all under ledger-native/src): each is one
// small change to the Rust in a copy of the workspace, built as the product
// would have it (devryan-ledger), as its test-hooks build serving the ledger
// (the warm cases, compared under the identifier protocol) or, for the
// job-order cases, as the test probe
// (ledger-native-probe with test-hooks), then run against the case named
// for it: a fault-injection test (host-fault-tests.mjs, by its name), a
// segment replay (dual-run-segment-sweep.mjs with the scenario,
// cut or crash point given; the case is the row of that name, which must
// fail) or the job-order test (ledger-jobs-differential.mjs; the case is a
// test whose name matches, which must fail). The unchanged copy must pass
// every case first. Outside the gate: one build or one run at a time.
//
//   node scripts/ledger-native/ledger-planted.mjs [--only='<name>;<name>'] [--dry]
//
// Exit status 0 when every bug was caught by its named case, 1 otherwise; a
// JSON summary is the last line. `--dry` only checks that every plant's text
// occurs once in the worktree.
import { spawnSync } from 'node:child_process';
import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';

import { LEDGER_PROBE_VARIABLE, workspaceCopy } from '../build-ledger-native.mjs';
import { LEDGER_BUILD_ARGS, LEDGER_HOOKS_BUILD_ARGS, LEDGER_HOOKS_VARIABLE, LEDGER_VARIABLE } from './workspace.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');
const L = 'ledger-native/src/ledger.rs';
const K = 'ledger-native/src/lock.rs';
const M = 'ledger-native/src/maintenance.rs';
const A = 'ledger-native/src/atomic_file.rs';
const O = 'ledger-native/src/observe.rs';
const S = 'ledger-native/src/seams.rs';
const V = 'ledger-native/src/views.rs';
const F = 'ledger-native/src/restore.rs';
const G = 'ledger-native/src/leases.rs';
const T = 'ledger-native/src/transactions.rs';
const N = 'ledger-native/src/natives.rs';
const ST = 'ledger-native/src/store.rs';
const VA = 'ledger-native/src/value.rs';
const JS = 'ledger-native/src/js.rs';
const GI = 'ledger-native/src/git.rs';
const SWEEP = 'scripts/ledger-dual-run/dual-run-segment-sweep.mjs';
const JOBS = 'scripts/ledger-native/ledger-jobs-differential.mjs';
const SEGMENTS = 'scripts/ledger-native/ledger-segment-differential.mjs';
const HOST = 'scripts/ledger-native/host-transport-differential.mjs';
const PROBE_BUILD = ['build', '--locked', '--offline', '--package', 'ledger-native', '--features', 'test-hooks', '--bin', 'ledger-native-probe'];

/** A segment case: the sweep's arguments, and the row name that must fail. */
const segment = (args, row) => ({ kind: 'segment', args, row });
/**
 * smoke from its start, on the test-hooks build: since L3g made its lease native, its calls after cut 1 draw
 * identifiers that reach disk, so the plain build's row is not judged (`unseeded-draws`), judges nothing and
 * fails the unchanged build's check (R11, R12, R14, R15, R17).
 */
const smoke1 = { kind: 'hooks', args: ['--suite=scenarios', '--scenario=smoke', '--cuts=1'], row: /^smoke@1$/ };
const reopen17 = segment(['--suite=scenarios', '--scenario=reopen', '--cuts=17'], /^reopen@17$/);
const edges1 = segment(['--suite=scenarios', '--scenario=segment-edges', '--cuts=1'], /^segment-edges@1$/);
const crash = (index) => segment(['--suite=crash', `--crash=${index}`], new RegExp(`^crash-${index}-`));
const jobs = (test) => ({ kind: 'jobs', test });
/** A test of the fault-injection suite (host-fault-tests.mjs), by its name. The host differential runs the suite: isolated, on the test-hooks build. */
const fault = (name) => ({ kind: 'fault', test: new RegExp(name) });
const ancestryRace = fault('skips a document edited meanwhile');
const compaction1 = segment(['--suite=scenarios', '--scenario=segment-compaction', '--cuts=1'], /^segment-compaction@1$/);
/** A segment case of the test-hooks build serving the ledger (`native-hooks:`, the identifier protocol followed). */
const hooked = (args, row) => ({ kind: 'hooks', args, row });
const warm1 = hooked(['--suite=scenarios', '--scenario=segment-warm', '--cuts=1'], /^segment-warm@1$/);
const firstBuild1 = hooked(['--suite=scenarios', '--scenario=first-build', '--cuts=1'], /^first-build@1$/);
/** segment-prewarm before its corrupted prewarm (the JavaScript's prefix having warmed the one-file repository). */
const CORRUPT_CUT = 61;
const corrupt = hooked(['--suite=scenarios', '--scenario=segment-prewarm', `--cuts=${CORRUPT_CUT}`], new RegExp(`^segment-prewarm@${CORRUPT_CUT}$`));
const prewarm1 = hooked(['--suite=scenarios', '--scenario=segment-prewarm', '--cuts=1'], /^segment-prewarm@1$/);
const restore1 = hooked(['--suite=scenarios', '--scenario=segment-restore', '--cuts=1'], /^segment-restore@1$/);
/** segment-preview after its three confined edits (the JavaScript's), every proof native. */
const PREVIEW_CUT = 43;
const preview = hooked(['--suite=scenarios', '--scenario=segment-preview', `--cuts=${PREVIEW_CUT}`], new RegExp(`^segment-preview@${PREVIEW_CUT}$`));
/**
 * The segment differential's proof check (the test-hooks build): a proof digest hashes file stamps, so the replay
 * only pairs digests; the product's runtime proves each selection again over the native's ledger.
 */
const proofs = { kind: 'proof', test: /^standbys, restores and proofs/ };

/** The lease scenarios from their start (plan package L3g, the test-hooks build): every lease call native. */
const lease1 = hooked(['--suite=scenarios', '--scenario=segment-lease', '--cuts=1'], /^segment-lease@1$/);
const kinds1 = hooked(['--suite=scenarios', '--scenario=segment-lease-kinds', '--cuts=1'], /^segment-lease-kinds@1$/);
const open1 = hooked(['--suite=scenarios', '--scenario=segment-lease-open', '--cuts=1'], /^segment-lease-open@1$/);
/**
 * The segment differential's lease check (the test-hooks build): the replay pairs a view's stamps and identities,
 * so the product publishes the lease the native prepared and every untouched view file must match its base row.
 */
const crossRead = { kind: 'proof', test: /^leases, views and publication/, pattern: 'leases, views and publication' };

/** The transaction scenarios from their start (plan package L3h, the test-hooks build): every transaction call native. */
const revert1 = hooked(['--suite=scenarios', '--scenario=segment-revert', '--cuts=1'], /^segment-revert@1$/);
const fileRestore1 = hooked(['--suite=scenarios', '--scenario=segment-file-restore', '--cuts=1'], /^segment-file-restore@1$/);
const cancel1 = hooked(['--suite=scenarios', '--scenario=segment-revert-cancel', '--cuts=1'], /^segment-revert-cancel@1$/);
const tree1 = hooked(['--suite=scenarios', '--scenario=segment-revert-tree', '--cuts=1'], /^segment-revert-tree@1$/);
const stale1 = hooked(['--suite=scenarios', '--scenario=segment-file-restore-stale', '--cuts=1'], /^segment-file-restore-stale@1$/);
const restart1 = hooked(['--suite=scenarios', '--scenario=segment-revert-restart', '--cuts=1'], /^segment-revert-restart@1$/);
/** segment-restore-removed after its first removal completed (the native family's calls, unported, made by the JavaScript before the cut). */
const REMOVED_CUT = 45;
const removed = hooked(['--suite=scenarios', '--scenario=segment-restore-removed', `--cuts=${REMOVED_CUT}`], new RegExp(`^segment-restore-removed@${REMOVED_CUT}$`));
/** The segment differential's crash points on the revert path (the test-hooks build): both sides crashed, the stages compared. */
const revertCrash = { kind: 'proof', test: /^crash points on the revert path/, pattern: 'crash points on the revert path' };

/** The native families' scenarios from their start (plan package L3h, second part, the test-hooks build): every call native. */
const admission1 = hooked(['--suite=scenarios', '--scenario=segment-native-admission', '--cuts=1'], /^segment-native-admission@1$/);
const removal1 = hooked(['--suite=scenarios', '--scenario=segment-native-removal', '--cuts=1'], /^segment-native-removal@1$/);
const shell1 = hooked(['--suite=scenarios', '--scenario=segment-native-shell', '--cuts=1'], /^segment-native-shell@1$/);
const direct1 = hooked(['--suite=scenarios', '--scenario=segment-direct', '--cuts=1'], /^segment-direct@1$/);
const directBatch1 = hooked(['--suite=scenarios', '--scenario=segment-direct-batch', '--cuts=1'], /^segment-direct-batch@1$/);
/** segment-native-inherit before its adoption (the checkpoint names the state tree the JavaScript's prefix left). */
const INHERIT_CUT = 42;
const inheritRecover = hooked(['--suite=scenarios', '--scenario=segment-native-inherit', `--cuts=${INHERIT_CUT}`], new RegExp(`^segment-native-inherit@${INHERIT_CUT}$`));
/** The segment differential's crash points on the removal, admission and direct-receipt paths (the test-hooks build). */
const nativeCrash = { kind: 'proof', test: /^crash points on the removal/, pattern: 'crash points on the removal' };

/** `{ name, edits: [{ file, find, replace }], case }`. */
export const BUGS = Object.freeze([
  // --- answers: a wrong or missing field, a missing record ---
  { name: 'R01 a wrong field: executionOutcomes says never-started', edits: [{ file: L, find: 'outcome = "never_started";', replace: 'outcome = "never-started";' }],
    case: segment(['--suite=scenarios', '--scenario=guards', '--cuts=9'], /^guards@9$/) },
  { name: 'R02 a missing lease: activeLeases drops ready leases', edits: [{ file: L, find: 'one_of(&prop(&value, "state")?, &["preparing", "ready"])', replace: 'one_of(&prop(&value, "state")?, &["preparing"])' }], case: reopen17 },
  { name: 'R03 a missing lease: leaseForCall answers null', edits: [{ file: L, find: 'return Ok(Resolution::Promise(repo.get(&ctx, key("leases", &token)?)));', replace: 'return Ok(Resolution::Value(W::Null));' }],
    case: segment(['--suite=scenarios', '--scenario=coverage-views', '--cuts=13'], /^coverage-views@13$/) },
  { name: 'R04 a wrong field: a native hold names no session', edits: [{ file: L, find: 'copy.put("sessionID", id.clone());', replace: 'copy.put("sessionID", W::Null);' }],
    case: segment(['--suite=scenarios', '--scenario=coverage-admission', '--cuts=17'], /^coverage-admission@17$/) },
  { name: 'R05 a missing field: capturedSessionState without the generation', edits: [{ file: L, find: '            out.put("generation", prop(&session, "generation")?);\n', replace: '' }],
    case: segment(['--suite=scenarios', '--scenario=edits', '--cuts=81'], /^edits@81$/) },
  { name: 'R06 a wrong field: a receipt\'s createdAt from the lease\'s createdAt', edits: [{ file: L, find: 'out.put("createdAt", lease.get("reservedAt"));', replace: 'out.put("createdAt", lease.get("createdAt"));' }],
    case: segment(['--suite=scenarios', '--scenario=smoke', '--cuts=11'], /^smoke@11$/) },
  { name: 'R07 a wrong filter: pendingTransactions lists committed ones', edits: [{ file: L, find: '_ => seq_str(&prop(&value, "state")?, "prepared"),', replace: '_ => seq_str(&prop(&value, "state")?, "committed"),' }],
    case: segment(['--suite=scenarios', '--scenario=undo', '--cuts=35'], /^undo@35$/) },
  { name: 'R08 a wrong filter: nativeRemovals keeps completed removals', edits: [{ file: L, find: 'if !seq_str(&prop(&value, "state")?, "completed") {', replace: 'if !seq_str(&prop(&value, "state")?, "completed") || result.is_empty() {' }],
    case: segment(['--suite=scenarios', '--scenario=coverage-removal', '--cuts=35'], /^coverage-removal@35$/) },
  // --- repository resolution ---
  { name: 'R09 a stale cache: the repository answer outlives its .git', edits: [{ file: L, find: 'if git_marker(&cached.directory).await?.as_deref() != Some(cached.marker.as_str()) {', replace: 'if git_marker(&cached.directory).await?.is_none() && cached.marker.is_empty() {' }], case: edges1 },
  { name: 'R10 a project outside Git refused instead of taken as its own top level', edits: [{ file: L, find: 'if code_of(&cause) != "capture_not_git" {', replace: 'if code_of(&cause) != "capture_not_git_planted" {' }], case: edges1 },
  // --- the lock, the open, meta.json ---
  { name: 'R11 the owner lock not taken', edits: [{ file: K, find: 'let error = match publish_lock(&lock_path, raw.clone(), pid).await {', replace: 'let error = match js::value::<(), W>(()).await {' }], case: smoke1 },
  { name: 'R12 the owner lock names another pid', edits: [{ file: K, find: 'lock_bytes(owner_token, pid, created_at)', replace: 'lock_bytes(owner_token, pid + 1, created_at)' }], case: smoke1 },
  { name: 'R13 a dead holder\'s owner lock never reclaimed', edits: [{ file: K, find: 'if !is_process_alive(observed_pid) {', replace: 'if observed_pid < 0.0 && !is_process_alive(observed_pid) {' }], case: crash(5) },
  { name: 'R14 git init skipped where HEAD is absent', edits: [{ file: L, find: '                    git_dir.clone(),\n                ];\n                git::git(&ctx, &root, &args, &GitOptions::default()).await?;', replace: '                    git_dir.clone(),\n                ];\n                let _ = (&args, &GitOptions::default());' }], case: smoke1 },
  { name: 'R15 git init without --bare', edits: [{ file: L, find: '                    String::from("--bare"),\n', replace: '' }], case: smoke1 },
  // (A first R16, meta.json set again when unchanged, is equivalent: the store drops a set of the bytes it read.)
  { name: 'R16 meta.json written where the JavaScript does not write it (an evidence query makes the ledger)', edits: [{ file: L, find: '            if options.require_existing {\n', replace: '            if options.require_existing && requested.is_undefined() {\n' }], case: edges1 },
  { name: 'R17 meta.json not written on a new ledger', edits: [{ file: L, find: 'if stringify(&meta)? != original_meta {', replace: 'if stringify(&meta)? != original_meta && !matches!(stored_meta, W::Null) {' }], case: smoke1 },
  // --- recovery ---
  { name: 'R18 recovery skipped', edits: [{ file: L, find: 'move || Ok(Resolution::Promise(ledger.recover(&inner, repo))),', replace: 'move || { let _ = (&ledger, &inner, &repo); Ok(Resolution::Value(W::Undefined)) },' }], case: crash(2) },
  { name: 'R19 recovery without the onMaterialize callback', edits: [{ file: L, find: '                        ledger.on_materialize(&row).await?;\n', replace: '' }], case: crash(2) },
  { name: 'R20 recovery forgets the observation of what it wrote', edits: [{ file: L, find: '                        written.push((document, current));\n', replace: '' }], case: crash(2) },
  // --- the stream ---
  { name: 'R21 a stream chunked differently (64 KiB reads)', edits: [{ file: L, find: 'high_water_mark: 128 * 1024,', replace: 'high_water_mark: 64 * 1024,' }],
    case: segment(['--suite=scenarios', '--scenario=edits', '--cuts=75'], /^edits@75$/) },
  // --- errors ---
  { name: 'R22 an error code wrong: an unknown shell job', edits: [{ file: L, find: 'return Err(change_error("native_shell_job_unavailable", 409.0));', replace: 'return Err(change_error("native_shell_job_missing", 409.0));' }],
    case: segment(['--suite=scenarios', '--scenario=coverage-continuations', '--cuts=13'], /^coverage-continuations@13$/) },
  { name: 'R23 an error status wrong: an invalid session ID is 409', edits: [{ file: L, find: 'if !valid_id(&input.get("sessionID")) {\n                    return Err(change_error("invalid_capture_identity", 400.0));', replace: 'if !valid_id(&input.get("sessionID")) {\n                    return Err(change_error("invalid_capture_identity", 409.0));' }], case: edges1 },
  { name: 'R24 an error class wrong: Node\'s argument error as a plain Error', edits: [{ file: L, find: 'let mut error = crate::value::JsError::new("TypeError", &message);', replace: 'let mut error = crate::value::JsError::new("Error", &message);' }], case: edges1 },
  // --- phases and steps ---
  { name: 'R25 the queue phase misnamed', edits: [{ file: L, find: 'execution_phase(&ctx, js("queue_wait"), move || {', replace: 'execution_phase(&ctx, js("queue_waiting"), move || {' }], case: reopen17 },
  { name: 'R26 the lock_hold step not recorded', edits: [{ file: L, find: '            execution_step(&ctx, &js("lock_hold"), hold_ms, None);\n', replace: '' }], case: reopen17 },
  { name: 'R27 a snapshot read that holds the lock anyway', edits: [{ file: L, find: 'Snapshot::Value(value) => Ok(Resolution::Value(value)),', replace: 'Snapshot::Value(_) => Ok(Resolution::Promise(ledger.locked(&ctx, &label, &requested, body, options))),' }],
    case: segment(['--suite=scenarios', '--scenario=guards', '--cuts=3'], /^guards@3$/) },
  // --- job order ---
  { name: 'R28 an await merged: locked\'s await of the absent guard', edits: [{ file: L, find: '            await_assert_current(&options.assert_current).await?;\n            check_execution_admission(&ctx)?;\n            let resolved', replace: '            check_execution_admission(&ctx)?;\n            let resolved' }], case: jobs(/activeLeases: aborted before the call/) },
  // (A first R29, the snapshot's fallback to the lock awaited instead of returned, is equivalent: the lock's promise is
  // still pending when the async function returns it, so `return p` and `return await p` settle in the same job.)
  { name: 'R29 an await added: the refusal of a directory that is not a string a job late', edits: [{ file: L, find: '        other => Promise::reject(invalid_arg_type(format!(\n            "The \\"path\\" argument must be of type string or an instance of Buffer or URL. {}",\n            received(other)\n        ))),', replace: '        other => js::value::<W, W>(W::Undefined).then_ok({ let error = invalid_arg_type(format!(\n            "The \\"path\\" argument must be of type string or an instance of Buffer or URL. {}",\n            received(other)\n        )); move |_| Err(error) }).then_ok(|value| Ok(Resolution::Value(to_js_string(&value).to_string_lossy()))),' }], case: jobs(/capturedSessionState: an input with no directory/) },
  { name: 'R31 drain settles a job late', edits: [{ file: L, find: 'Promise::all_settled(items).then_ok(move |settled| {', replace: 'Promise::all_settled(items).then_ok(|settled| Ok(Resolution::Value(settled))).then_ok(move |settled| {' }], case: jobs(/drain: aborted before the call/) },
  // --- maintenance (plan package L3f) ---
  { name: 'M01 the loose-object repack skipped', edits: [{ file: M, find: '                    run(&["repack", "-d", "-q", "--no-write-bitmap-index"]).await?;\n', replace: '' }], case: compaction1 },
  { name: 'M02 the consolidating repack without -a', edits: [{ file: M, find: 'run(&["repack", "-a", "-d", "-q", "--no-write-bitmap-index"]).await?;', replace: 'run(&["repack", "-d", "-q", "--no-write-bitmap-index"]).await?;' }], case: compaction1 },
  { name: 'M03 prune with another expiry', edits: [{ file: M, find: 'let mut expiry = JsStr::from("--expire=");', replace: 'let mut expiry = JsStr::from("--expire=1.");' }], case: compaction1 },
  { name: 'M04 the pack bound read off by one (packs + 1 dropped)', edits: [{ file: M, find: 'if stats.get("packs").unwrap_or(0.0) + 1.0 >= to_number(&ledger.packs) {', replace: 'if stats.get("packs").unwrap_or(0.0) > to_number(&ledger.packs) {' }], case: compaction1 },
  { name: 'M05 a baseline marker\'s size wrong', edits: [{ file: M, find: '("size", W::Number(size as f64)),', replace: '("size", W::Number(size as f64 + 1.0)),' }], case: compaction1 },
  { name: 'M06 a compacted document keeps its inline pages', edits: [{ file: M, find: '                                for page in &candidate.pages {\n                                    repo.db.remove(page)?;\n                                }\n', replace: '' }], case: compaction1 },
  { name: 'M07 the baseline stamp never written', edits: [{ file: M, find: '            if skipped.get() == 0 {', replace: '            if skipped.get() == usize::MAX {' }], case: compaction1 },
  { name: 'M08 the ancestry stamp never written', edits: [{ file: M, find: '            if skipped == 0 {', replace: '            if skipped == usize::MAX {' }], case: compaction1 },
  { name: 'M09 a stamp not looked for (a second pass compacts again)', edits: [{ file: M, find: '            let stamp = odb::join(&[&root, ANCESTRY_COMPACTED]);\n            match nfs::access(&stamp, constants::F_OK).await {\n                Ok(()) => return Ok(Resolution::Value(W::Undefined)),', replace: '            let stamp = odb::join(&[&root, ANCESTRY_COMPACTED]);\n            match nfs::access(&stamp, constants::F_OK).await {\n                Ok(()) => {}' }], case: compaction1 },
  { name: 'M10 the reduced document unfenced', edits: [{ file: M, find: '                            repo.db.set(\n                                &baseline_page(&prefix),\n                                &from_core(&core_text::ancestry_format()),\n                            )?;\n', replace: '' }], case: compaction1 },
  { name: 'M11 the complexity left as recorded before the reduction', edits: [{ file: M, find: '                                    "runsComplexity",\n                                    object(vec![\n                                        ("entries", W::Number(reduction.after as f64)),', replace: '                                    "runsComplexity",\n                                    object(vec![\n                                        ("entries", W::Number(reduction.before as f64)),' }], case: compaction1 },
  { name: 'M12 unsupported ancestry reported under another code', edits: [{ file: M, find: '("code", text("ledger_ancestry_unsupported")),', replace: '("code", text("ledger_ancestry_invalid")),' }], case: compaction1 },
  { name: 'M13 the compaction lock under the caller\'s operation', edits: [{ file: M, find: '            let skipped = Rc::new(Cell::new(0usize));\n            let compaction = Label {\n                operation: js("ledger_compaction"),', replace: '            let skipped = Rc::new(Cell::new(0usize));\n            let compaction = Label {\n                operation: label.operation.clone(),' }], case: compaction1 },
  { name: 'M14 a content object written readable by others', edits: [{ file: A, find: 'observed(nfs::chmod(&file_path, 0o600)).await?;', replace: 'observed(nfs::chmod(&file_path, 0o644)).await?;' }], case: compaction1 },
  { name: 'M15 maintainLedger answers null while it runs', edits: [{ file: M, find: '                    Some(running) => Resolution::Promise(running),', replace: '                    Some(running) => { let _ = running; Resolution::Value(W::Null) }' }], case: compaction1 },
  { name: 'M16 maintainLedger\'s refusal of a null input worded as a property read', edits: [{ file: M, find: '"Cannot destructure property \'directory\' of \'object null\' as it is null.",', replace: '"Cannot read properties of null (reading \'directory\')",' }], case: jobs(/maintainLedger: a null input/) },
  { name: 'M17 the reduced document written over one published meanwhile', edits: [{ file: M, find: '                            if !truthy(&wanted) || !seq(&identity_of(&current, &prefix), &wanted) {\n                                return Ok(Resolution::Value(W::Bool(false)));\n                            }\n', replace: '                            let _ = (&current, &wanted);\n' }], case: ancestryRace },
  // --- L3f part 2: the mutating core and the warm family (observe.rs, seams.rs) ---
  { name: 'W01 a revision without its path', edits: [{ file: O, find: 'if !seq(&file_value, &base_path) {', replace: 'if seq(&file_value, &base_path) {' }], case: warm1 },
  { name: 'W02 a revision\'s binary flag inverted', edits: [{ file: O, find: 'revision.put("binary", W::Bool(binary));', replace: 'revision.put("binary", W::Bool(!binary));' }], case: warm1 },
  { name: 'W03 an outside change of another origin', edits: [{ file: O, find: '("origin", text("external")),', replace: '("origin", text("outside")),' }], case: warm1 },
  { name: 'W04 a dependency input walked and ingested', edits: [{ file: O, find: 'if INPUT_NAMES.contains(&entry.name.as_str()) {', replace: 'if INPUT_NAMES.contains(&entry.name.as_str()) && false {' }], case: warm1 },
  { name: 'W05 an ignored directory walked and ingested', edits: [{ file: O, find: 'level = if ignored.is_empty() {', replace: 'level = if true {' }], case: warm1 },
  { name: 'W06 a second warm builds again', edits: [{ file: O, find: '                Ok(()) => {\n                    if !refresh {', replace: '                Ok(()) => {\n                    if !refresh && false {' }], case: warm1 },
  { name: 'W07 a non-boolean refresh accepted', edits: [{ file: O, find: 'if !matches!(refresh, W::Bool(_))', replace: 'if matches!(refresh, W::Null)' }], case: warm1 },
  { name: 'W08 the file epoch not advanced', edits: [{ file: O, find: 'let epoch = number_or_zero(meta.get("fileEpoch")) + 1.0;', replace: 'let epoch = number_or_zero(meta.get("fileEpoch"));' }], case: warm1 },
  { name: 'W09 an outside change numbered twice', edits: [{ file: O, find: 'let sequence = to_number(&meta.get("sequence")) + 1.0;\n    assign(&mut meta, "sequence", W::Number(sequence));', replace: 'let sequence = to_number(&meta.get("sequence")) + 1.0;\n    assign(&mut meta, "sequence", W::Number(sequence + 1.0));' }], case: warm1 },
  { name: 'W10 the listing count off by one', edits: [{ file: O, find: 'let mut files = 0f64;', replace: 'let mut files = 1f64;' }], case: warm1 },
  { name: 'W11 the build marker never written', edits: [{ file: O, find: '&odb::join(&[&root, "observed"]),', replace: '&odb::join(&[&root, "observed-not"]),' }], case: warm1 },
  { name: 'W12 the byte budget not reported', edits: [{ file: O, find: '                        if ingested_bytes > options.max_bytes {\n                            skipped = Some("too-large");', replace: '                        if ingested_bytes > options.max_bytes {\n                            skipped = Some("bytes");' }], case: warm1 },
  { name: 'W13 the complexity ceiling ignored', edits: [{ file: O, find: 'None => ledger.complexity_whole(&repo, &doc).await?,', replace: 'None => ledger.complexity_whole(&repo, &doc).await? && false,' }], case: warm1 },
  { name: 'W14 the complexity warning not reported', edits: [{ file: O, find: '                        ledger.complexity_diagnostic("warning", &stored);\n', replace: '' }], case: warm1 },
  { name: 'W15 a restamped observation not stored', edits: [{ file: O, find: '                        repo.db.set(&key("files", &doc.get("id"))?, &doc)?;\n                        latest.set(&row.file, doc);', replace: '                        latest.set(&row.file, doc);' }], case: warm1 },
  { name: 'W16 a first build in the steady batches', edits: [{ file: O, find: '                let batch_rows = if fast && (paths.len() == 0 || restamp) {\n                    ledger.core.initial_install_batch', replace: '                let batch_rows = if fast && (paths.len() == 0 || restamp) {\n                    ledger.core.install_batch' }], case: firstBuild1 },
  { name: 'W17 runsUnfiltered always true', edits: [{ file: O, find: 'W::Bool(runs.iter().all(|run| run.deleted_by.is_empty())),', replace: 'W::Bool(true),' }], case: warm1 },
  { name: 'W18 a baseline marker one byte long', edits: [{ file: O, find: '.set(&page, &from_core(&core_text::marker_value(&hash, size)))?;', replace: '.set(&page, &from_core(&core_text::marker_value(&hash, size + 1)))?;' }], case: warm1 },
  { name: 'W19 document identifiers drawn at another site', edits: [{ file: O, find: 'draw_uuid("document")', replace: 'draw_uuid("operation")' }], case: warm1 },
  { name: 'W20 the protocol\'s draws not counted per call', edits: [{ file: S, find: '    let kind = format!("{call}:{site}");', replace: '    let kind = site.to_owned();' }], case: warm1 },
  // --- the view standbys (L3f, third part: views.rs) ---
  { name: 'V01 deleted files materialized into the standby', edits: [{ file: V, find: '!truthy(&doc.get("published").get("deleted"))', replace: 'truthy(&doc.get("published")) || truthy(&doc.get("published").get("deleted"))' }], case: preview },
  { name: 'V02 the standby loses an executable\'s mode', edits: [{ file: V, find: 'Some(W::Number(mode)) => mode as u32,', replace: 'Some(W::Number(_)) => 0o644,' }], case: prewarm1 },
  { name: 'V03 the standby outside view-standby', edits: [{ file: V, find: 'odb::join(&[&repo.root, "view-standby"])', replace: 'odb::join(&[&repo.root, "view-standbys"])' }], case: prewarm1 },
  { name: 'V04 a session with a standby prewarmed again', edits: [{ file: V, find: '*known == key && !list.is_empty());\n            if busy {', replace: '*known == key && list.is_empty());\n            if busy {' }], case: prewarm1 },
  { name: 'V05 the standby limit off by one', edits: [{ file: V, find: '&& (total > STANDBY_LIMIT', replace: '&& (total > STANDBY_LIMIT + 1' }], case: prewarm1 },
  { name: 'V06 a failed prewarm keeps its partial view', edits: [{ file: V, find: '                                        ledger.retire_view(&view);\n', replace: '' }], case: corrupt },
  { name: 'V07 a failed prewarm under another diagnostic phase', edits: [{ file: V, find: '("phase", text("view_standby"))', replace: '("phase", text("view_retire"))' }], case: prewarm1 },
  { name: 'V08 the prepared count off by one', edits: [{ file: V, find: 'let count = prepared.files.len();', replace: 'let count = prepared.files.len() + 1;' }], case: prewarm1 },
  { name: 'V09 standbys keyed by ledger, not by session', edits: [{ file: V, find: '    key.push_units(to_js_string(session_id).units());\n', replace: '' }], case: prewarm1 },
  // --- reconcile and restoreForeign (L3f, third part: restore.rs) ---
  { name: 'F01 a restored new file not reconciled', edits: [{ file: F, find: 'if doc.is_none() && !truthy(&entry) {', replace: 'if doc.is_none() {' }], case: restore1 },
  { name: 'F02 an outside operation with another origin', edits: [{ file: F, find: '("origin", text("external"))', replace: '("origin", text("restore"))' }], case: restore1 },
  { name: 'F03 a new document published at sequence 1', edits: [{ file: F, find: 'nullish_or(operation.get("sequence"), W::Number(0.0))', replace: 'nullish_or(operation.get("sequence"), W::Number(1.0))' }], case: restore1 },
  { name: 'F04 the file epoch not advanced', edits: [{ file: F, find: '                advance_file_epoch(&repo);\n            }\n            let inputs', replace: '            }\n            let inputs' }], case: restore1 },
  { name: 'F05 an addition reported as a modification', edits: [{ file: F, find: '} else if !truthy(&expected) {\n                            "added"', replace: '} else if !truthy(&expected) {\n                            "modified"' }], case: restore1 },
  { name: 'F06 a conflict written over', edits: [{ file: F, find: 'if !same(&current, &expected) {', replace: 'if current.is_undefined() && !same(&current, &expected) {' }], case: restore1 },
  { name: 'F07 an executable target written 0644', edits: [{ file: F, find: '                    0o755\n', replace: '                    0o644\n' }], case: restore1 },
  // --- the file-restore proof (L3f, third part: restore.rs) ---
  { name: 'P01 projection\'s text with the disabled runs visible', edits: [{ file: F, find: 'core_text::mutation_text(&runs, &disabled)', replace: 'core_text::mutation_text(&runs, &HashSet::new())' }], case: proofs },
  { name: 'P02 the proof without its redo flag', edits: [{ file: F, find: 'W::Bool(matches!(input.get("redo"), W::Bool(true))),', replace: 'W::Bool(false),' }], case: proofs },
  { name: 'P03 projection stores its bytes in a preview', edits: [{ file: F, find: '(Some(bytes), _) if preview =>', replace: '(Some(bytes), _) if !preview =>' }], case: preview },
  { name: 'P04 activePathsFor drops the overrides', edits: [{ file: F, find: '                map_set(&mut staged_map, document.clone(), value.clone());\n', replace: '' }], case: proofs },
  { name: 'P05 activePathsFor ignores the committed documents', edits: [{ file: F, find: 'if !staged_map.iter().any(|(known, _)| known == document) {', replace: 'if document.is_empty() && !staged_map.iter().any(|(known, _)| known == document) {' }], case: preview },
  { name: 'P06 the proof\'s rows in reverse order', edits: [{ file: F, find: 'locale_order(&js(a), &js(b))', replace: 'locale_order(&js(b), &js(a))' }], case: proofs },
  { name: 'P07 a redo proven as an undo', edits: [{ file: F, find: 'if truthy(&input.get("redo")) && truthy(&op.get("active")) {', replace: 'if truthy(&input.get("redo")) && truthy(&op.get("planted")) {' }], case: proofs },
  { name: 'P08 a later edit built on the selection allowed', edits: [{ file: F, find: '|| to_number(&base) >= to_number(&selected_sequence)', replace: '|| to_number(&base) < 0.0' }], case: preview },
  { name: 'P09 an unrecorded outside edit not refused', edits: [{ file: F, find: 'if !equal(&before, actual) {', replace: 'if !equal(&before, actual) && before.is_undefined() {' }], case: preview },
  { name: 'P10 the targets inspected outside preview', edits: [{ file: F, find: 'inspect_with(&ctx, &repo, file, preview)', replace: 'inspect_with(&ctx, &repo, file, false)' }], case: preview },
  { name: 'P11 the proof without the revisions identity', edits: [{ file: F, find: '["operations", "files", "runs", "revisions"]', replace: '["operations", "files", "runs"]' }], case: proofs },
  // --- leases, views and publication (L3g: leases.rs, views.rs, restore.rs) ---
  { name: 'G01 the lease\'s auxiliary directory misnamed', edits: [{ file: G, find: 'text(&odb::join(&[&repo.root, "context-cache"])),', replace: 'text(&odb::join(&[&repo.root, "context-caches"])),' }], case: lease1 },
  { name: 'G02 a prepared lease without its file epoch', edits: [{ file: G, find: '                                assign(\n                                    &lease,\n                                    "fileEpoch",\n                                    nullish_or(meta.get("fileEpoch"), W::Number(0.0)),\n                                );\n', replace: '' }], case: lease1 },
  { name: 'G03 base runs copied eagerly (lazyBaseRuns never set)', edits: [{ file: G, find: 'assign(&lease, "lazyBaseRuns", W::Bool(true));', replace: 'let _ = &lease;' }], case: lease1 },
  { name: 'G04 the view\'s alternates without their newline', edits: [{ file: G, find: 'let alternates = format!("{}\\n", odb::join(&[&common, "objects"]));', replace: 'let alternates = odb::join(&[&common, "objects"]);' }], case: open1 },
  { name: 'G05 a dependency input linked past its module overlay', edits: [{ file: G, find: 'Ok(()) => linked = overlay,', replace: 'Ok(()) => { let _ = overlay; }' }], case: lease1 },
  { name: 'G06 a conflict\'s proposals not stored', edits: [{ file: G, find: 'if !conflicts.is_empty() {\n                // Old readers project every normal revision.', replace: 'if conflicts.is_empty() {\n                // Old readers project every normal revision.' }], case: lease1 },
  { name: 'G07 a rejected change kept in the receipt', edits: [{ file: G, find: 'if !rejected.contains(file) && !equal(&before, &after) {', replace: 'if !equal(&before, &after) {' }], case: lease1 },
  { name: 'G08 a rename receipt\'s source published as deleted', edits: [{ file: G, find: '                    moved.insert(path_key(&prop(&from, "path")?));\n', replace: '' }], case: lease1 },
  { name: 'G09 a claim not recorded', edits: [{ file: G, find: '                    set_field(&mut lease, "executionKind", kind);\n', replace: '                    let _ = kind;\n' }], case: lease1 },
  { name: 'G10 a cancelled lease\'s cleanup not pending', edits: [{ file: G, find: '                    set_field(&mut lease, "cleanupPending", W::Bool(!cleaned));\n                    if !stopped.is_undefined() {', replace: '                    set_field(&mut lease, "cleanupPending", W::Bool(cleaned));\n                    if !stopped.is_undefined() {' }], case: kinds1 },
  { name: 'G11 an unstarted cancel not marked before start', edits: [{ file: G, find: '                        set_field(&mut lease, "cancelledBeforeStart", W::Bool(true));\n', replace: '' }], case: kinds1 },
  // G12 is equivalent under the default: the state tree holds `bases/<token>` pages only with DEVRYAN_LAZY_BASE_RUNS=0,
  // which the harness strips from every arm (armEnvironment); it is kept to show the survivor.
  { name: 'G12 a cleaned lease keeps its base pages', edits: [{ file: G, find: 'if let Err(reason) = repo.db.remove(&page.get("key")) {', replace: 'if let Err(reason) = Ok::<(), W>(()) {' }], case: lease1 },
  { name: 'G13 a cleaned lease keeps its snapshot ref', edits: [{ file: G, find: 'repo.db.release(&ctx, &token)?.await?;', replace: 'let _ = &token;' }], case: lease1 },
  { name: 'G14 a published view removed instead of parked', edits: [{ file: G, find: '                        .park_view(record, &view)\n', replace: '                        .park_view(record, &format!("{view}-not"))\n' }], case: lease1 },
  { name: 'G15 a standby adopted with nothing kept', edits: [{ file: V, find: '                        adoption.kept.borrow_mut().insert(file);', replace: '                        nfs::unlink(&target).await?;\n                        let _ = file;' }], case: lease1 },
  { name: 'G16 a prompt registered without its sequence', edits: [{ file: G, find: '                    ("messageID", input.get("userMessageID")),\n                    ("sequence", W::Number(next(&repo))),\n                    ("origins", W::Object(origins)),\n                ])\n            };', replace: '                    ("messageID", input.get("userMessageID")),\n                    ("sequence", W::Number(0.0)),\n                    ("origins", W::Object(origins)),\n                ])\n            };' }], case: lease1 },
  { name: 'G17 a child session without its parent generation', edits: [{ file: G, find: '                    record.put("parentGeneration", parent.get("generation"));\n', replace: '' }], case: kinds1 },
  { name: 'G18 a reviewed effect without its scope', edits: [{ file: G, find: '        set_field(&mut updated, "effectScope", effect_scope);\n', replace: '        let _ = effect_scope;\n' }], case: kinds1 },
  { name: 'G19 a control publication without its base sequence', edits: [{ file: G, find: '                    ("files", W::Array(Vec::new())),\n                    ("baseSequence", stored.get("baseSequence")),\n                ]);\n                repo.db', replace: '                    ("files", W::Array(Vec::new())),\n                ]);\n                repo.db' }], case: kinds1 },
  { name: 'G20 a valid termination receipt refused', edits: [{ file: G, find: '|| names.join(",") != "cancelled,confined,exitCode,terminated"', replace: '|| names.join(",") != "cancelled,confined,exitCode"' }], case: lease1 },
  { name: 'G21 a view base row stamping another file state', edits: [{ file: G, find: '("stamp", text(&mutation_stat_stamp(&stat))),', replace: '("stamp", text(&format!("{}0", mutation_stat_stamp(&stat)))),' }], case: crossRead },
  { name: 'G22 a view base row with another identity', edits: [{ file: G, find: '("identity", text(&format!("{}:{}", big.dev, big.ino))),', replace: '("identity", text(&format!("{}:{}", big.ino, big.dev))),' }], case: crossRead },
  { name: 'G23 a materialization row without its document', edits: [{ file: F, find: '                            row.push(("documentID", document.clone()));\n', replace: '' }], case: lease1 },
  { name: 'G24 published files in reverse order', edits: [{ file: F, find: 'files.sort_by(|(a, _), (b, _)| js(a).units().cmp(js(b).units()));', replace: 'files.sort_by(|(a, _), (b, _)| js(b).units().cmp(js(a).units()));' }], case: lease1 },
  { name: 'G25 untouched view files not recorded for the standby', edits: [{ file: G, find: '*record.files.borrow_mut() = Some(Rc::new(untouched.borrow().clone()));', replace: 'let _ = (record, untouched);' }], case: lease1 },
  // --- L3h: the revert, redo and file-restore transactions (transactions.rs, restore.rs) ---
  { name: 'H01 a pending Revert answered for another scope', edits: [{ file: T, find: '                            && seq(\n                                &previous.get("scope"),\n                                &nullish(scope.clone(), text("tree")),\n                            )\n', replace: '' }], case: revert1 },
  { name: 'H02 a later boundary\'s delayed retry prepared anew', edits: [{ file: T, find: 'if lt(&previous.get("boundarySequence"), &sequence)', replace: 'if gt(&previous.get("boundarySequence"), &sequence)' }], case: revert1 },
  { name: 'H03 a session-only Revert asked again expanded to the tree', edits: [{ file: T, find: '                            || seq_str(&scope, "session")\n', replace: '' }], case: revert1 },
  { name: 'H04 a tree Revert without the child sessions', edits: [{ file: T, find: '                                    members.push(session.get("id"));\n                                    grew = true;\n                                }\n                            }\n                        }\n                    }\n                    let mut selected', replace: '                                    let _ = session;\n                                }\n                            }\n                        }\n                    }\n                    let mut selected' }], case: tree1 },
  { name: 'H05 a removed child grown into the parent\'s Revert', edits: [{ file: T, find: '                                if !truthy(&prop(session, "nativeRemoved")?)\n                                    && has(&members, &session.get("parentID"))', replace: '                                if has(&members, &session.get("parentID"))' }], case: removed },
  { name: 'H06 a member fenced without a new generation', edits: [{ file: T, find: 'W::Number(generation + 1.0)', replace: 'W::Number(generation)' }], case: revert1 },
  { name: 'H07 a Revert that keeps the last redo', edits: [{ file: T, find: '                    repo.db.remove(&key("last-redos", &session_id)?)?;\n', replace: '' }], case: revert1 },
  { name: 'H08 a Revert stored without its default scope', edits: [{ file: T, find: '("scope", nullish(scope, text("tree"))),', replace: '("scope", scope),' }], case: revert1 },
  { name: 'H09 a cold-start cancel over a live lease', edits: [{ file: T, find: '                    if cancel_unstarted {\n', replace: '                    if cancel_unstarted && false {\n' }], case: cancel1 },
  { name: 'H10 a cold-start cancel over a lease whose cleanup is pending', edits: [{ file: T, find: ') || truthy(&lease.get("cleanupPending"))))', replace: ')))' }], case: cancel1 },
  { name: 'H11 a reverted publication\'s conflicts not reported', edits: [{ file: T, find: '                                            Ok(path) => conflicts\n                                                .borrow_mut()\n                                                .push(object(vec![("path", path)])),', replace: '                                            Ok(path) => {\n                                                let _ = path;\n                                            }' }], case: revert1 },
  { name: 'H12 a file restore that disables its operations', edits: [{ file: T, find: 'set_field(&mut op, "fileUndone", W::Bool(!redo));', replace: 'set_field(&mut op, "active", W::Bool(redo));' }], case: fileRestore1 },
  { name: 'H13 reverted prompts not marked', edits: [{ file: T, find: 'set_field(&mut prompt, "reverted", W::Bool(!redo));', replace: 'let _ = &mut prompt;' }], case: revert1 },
  { name: 'H14 the fence never withholds an ignored input', edits: [{ file: T, find: 'if !under_input(&path, &inputs) {', replace: 'if !under_input(&path, &inputs) || true {' }], case: tree1 },
  { name: 'H15 the settle\'s reconciliation skipped', edits: [{ file: T, find: 'inputs = ledger.reconcile(&ctx, &repo, None).await?;', replace: 'let _ = &ledger;' }], case: tree1 },
  { name: 'H16 a file restore settled over staged records', edits: [{ file: T, find: 'if staged.iter().any(|rows| truthy(&length_of(rows))) {', replace: 'if staged.iter().any(|rows| truthy(&length_of(rows))) && false {' }], case: stale1 },
  { name: 'H17 the settle\'s proof without the inputs', edits: [{ file: T, find: '                                    selection.operations.clone(),\n                                    inputs.clone(),\n', replace: '                                    selection.operations.clone(),\n                                    Rc::new(HashSet::new()),\n' }], case: stale1 },
  { name: 'H18 a proof row under an input accepted', edits: [{ file: F, find: 'if super::under_input(file, &inputs) {', replace: 'if super::under_input(file, &inputs) && false {' }], case: stale1 },
  { name: 'H19 a committed Revert not appended to the last reverts', edits: [{ file: T, find: '                                    ids.push(id);\n', replace: '                                    let _ = id;\n' }], case: revert1 },
  { name: 'H20 a committed redo not recorded as the last redo', edits: [{ file: T, find: '                                    repo.db.set(\n                                        &key("last-redos", &root)?,\n                                        &object(vec![("id", id)]),\n                                    )?;\n', replace: '                                    let _ = id;\n' }], case: revert1 },
  { name: 'H21 a settled member left pending', edits: [{ file: T, find: '                                        set_field(&mut session, "pending", W::Null);\n', replace: '' }], case: restart1 },
  { name: 'H22 redo offered after a redo', edits: [{ file: T, find: '                                            if committed {\n                                                W::Bool(!redo)', replace: '                                            if committed {\n                                                W::Bool(redo)' }], case: restart1 },
  { name: 'H23 a redo bounded by the latest boundary', edits: [{ file: T, find: 'boundary = js_min(boundary, to_number(&previous.get("boundarySequence")));', replace: 'boundary = if boundary.is_infinite() { to_number(&previous.get("boundarySequence")) } else { boundary.max(to_number(&previous.get("boundarySequence"))) };' }], case: revert1 },
  { name: 'H24 a redo without the reverted operations', edits: [{ file: T, find: 'set_add(&mut operations, op);', replace: 'let _ = op;' }], case: restart1 },
  { name: 'H25 a file restore receipt for other calls answered', edits: [{ file: T, find: 'if !seq(&receipt.get("fingerprint"), &fingerprint) {', replace: 'if !seq(&receipt.get("fingerprint"), &fingerprint) && false {' }], case: fileRestore1 },
  { name: 'H26 a cancelled file restore answered from its receipt', edits: [{ file: T, find: 'if truthy(&previous) && !seq_str(&previous.get("state"), "cancelled") {', replace: 'if truthy(&previous) {' }], case: stale1 },
  { name: 'H27 a proof with extra fields accepted', edits: [{ file: T, find: '.all(|(name, _)| *name == js("version") || *name == js("digest"));', replace: '.all(|_| true);' }], case: fileRestore1 },
  { name: 'H28 a file restore without its descendants fenced', edits: [{ file: T, find: '                                members.push(session.get("id"));\n                                grew = true;\n                            }\n                        }\n                    }\n                    for member in &members {', replace: '                                let _ = session;\n                            }\n                        }\n                    }\n                    for member in &members {' }], case: removed },
  { name: 'H29 a file restore receipt not stored', edits: [{ file: T, find: '                    repo.db.set(\n                        &key("file-restores", &identity)?,\n                        &object(vec![("id", text(&id)), ("fingerprint", fingerprint)]),\n                    )?;\n', replace: '                    let _ = (&identity, fingerprint);\n' }], case: fileRestore1 },
  { name: 'H30 a phase skipped from prepared to files', edits: [{ file: T, find: '"prepared" => &["stopped", "restoring"],', replace: '"prepared" => &["stopped", "restoring", "files"],' }], case: revert1 },
  { name: 'H31 the conversation phase entered without boundaries', edits: [{ file: T, find: 'if seq_str(&phase, "conversation") && !truthy(&tx.get("boundaries")) {', replace: 'if seq_str(&phase, "conversation") && !truthy(&tx.get("boundaries")) && false {' }], case: revert1 },
  { name: 'H32 a transaction read from another record', edits: [{ file: T, find: '                    key("transactions", &input.get("transactionID"))?,\n                )))', replace: '                    key("transaction", &input.get("transactionID"))?,\n                )))' }], case: restart1 },
  { name: 'H33 a Revert that leaves its operations active', edits: [{ file: T, find: 'set_field(&mut op, "active", field("redo"));', replace: 'set_field(&mut op, "active", W::Bool(true));' }], case: revertCrash },
  // --- L3h, second part: the native families and direct receipts (natives.rs) ---
  { name: 'N01 a native session re-registered under another parent', edits: [{ file: N, find: '&& !seq(&prop(&previous, "parentID")?, &or_null(parent_id.clone()))', replace: '&& seq(&prop(&previous, "parentID")?, &W::Bool(false))' }], case: admission1 },
  { name: 'N02 a native session recorded without its directory', edits: [{ file: N, find: '                                ("pending", W::Null),\n                                ("directory", text(&repo.logical_directory)),\n                            ]),', replace: '                                ("pending", W::Null),\n                            ]),' }], case: admission1 },
  { name: 'N03 a repeated hold drawing a new hold', edits: [{ file: N, find: '                    && (!truthy(&pending) || seq(&previous.get("transactionID"), &pending))', replace: '                    && seq(&previous.get("transactionID"), &pending)' }], case: admission1 },
  { name: 'N04 a hold of another retention instance granted', edits: [{ file: N, find: '                        || previous.as_ref().is_some_and(|previous| {\n                            !seq(&previous.get("retentionInstanceID"), &retention)\n                        }))', replace: '                        || previous.as_ref().is_some_and(|_| false))' }], case: admission1 },
  { name: 'N05 a release at a stale revision accepted', edits: [{ file: N, find: '                if !truthy(&state)\n                    || !seq(&prop(&state, "revision")?, &input.get("expectedRevision"))\n                {', replace: '                if !truthy(&state) {' }], case: admission1 },
  { name: 'N06 transient-hold recovery bounded at one session', edits: [{ file: N, find: 'if updates.len() >= 512 {', replace: 'if !updates.is_empty() {' }], case: admission1 },
  { name: 'N07 a continuation deferred twice kept twice', edits: [{ file: N, find: '                continuations.add(input.get("operation"));', replace: '                continuations.0.push(input.get("operation"));' }], case: admission1 },
  { name: 'N08 an acknowledged continuation kept', edits: [{ file: N, find: '.filter(|entry| !seq(entry, &operation))', replace: '.filter(|entry| !seq(entry, &operation) || seq_str(entry, "custom.operation"))' }], case: admission1 },
  { name: 'N09 a wake acknowledged at a stale revision', edits: [{ file: N, find: '                    && (!is_safe_integer(&expected) || !seq(&admission.get("revision"), &expected))', replace: '                    && !is_safe_integer(&expected)' }], case: admission1 },
  { name: 'N10 assertAdmission ignoring native holds', edits: [{ file: N, find: '                        return Err(invalid("invalid_capture_identity"));\n                    }\n                    assert_native_admission(&ctx, &repo, &input.get("sessionID")).await?;\n                    let mut session = repo\n                        .get(&ctx, key("sessions", &input.get("sessionID"))?)\n                        .await?;\n                    let directory = optional(&session, "directory");\n                    if truthy(&directory) && !seq_str(&directory, &repo.logical_directory) {\n                        return Err(refused("session_directory_mismatch"));\n                    }\n                    let mut seen = Seen::default();', replace: '                        return Err(invalid("invalid_capture_identity"));\n                    }\n                    let mut session = repo\n                        .get(&ctx, key("sessions", &input.get("sessionID"))?)\n                        .await?;\n                    let directory = optional(&session, "directory");\n                    if truthy(&directory) && !seq_str(&directory, &repo.logical_directory) {\n                        return Err(refused("session_directory_mismatch"));\n                    }\n                    let mut seen = Seen::default();' }], case: admission1 },
  { name: 'N11 an ancestor removal begun over a live descendant intent', edits: [{ file: N, find: '                            if seq(&id, &root_id) {\n                                return Err(refused("native_removal_in_progress"));\n                            }\n', replace: '' }], case: removal1 },
  { name: 'N12 another owner answered a live intent', edits: [{ file: N, find: 'return Err(refused("native_removal_owner_mismatch"));', replace: 'return Ok(Some(value.clone()));' }], case: removal1 },
  { name: 'N13 a removal hold without its revision', edits: [{ file: N, find: '    let revision = plus_one(&prop(&state, "revision")?);\n        let mut next', replace: '    let revision = prop(&state, "revision")?;\n        let mut next' }], case: removal1 },
  { name: 'N14 a removal committed over a changed parent', edits: [{ file: N, find: '                            || !seq(\n                                &or_null(session.get("parentID")),\n                                &or_null(member.get("parentID")),\n                            )\n', replace: '' }], case: removal1 },
  { name: 'N15 a removal committed without the final authorization', edits: [{ file: N, find: '                            super::super::await_call(call_input(&func, "input.beforeCommit"))\n                                .await?;', replace: '                            let _ = &func;\n                            super::super::await_undefined().await?;' }], case: removal1 },
  { name: 'N16 prepared members committed', edits: [{ file: N, find: '"preparing"\n                    } else {\n                        "committed"', replace: '"committed"\n                    } else {\n                        "committed"' }], case: removal1 },
  { name: 'N17 an acknowledged member not marked removed', edits: [{ file: N, find: '                    set_field(&mut session, "nativeRemoved", intent.get("id"));\n', replace: '' }], case: nativeCrash },
  { name: 'N18 a changed disposition accepted', edits: [{ file: N, find: 'if truthy(&previous) && stringify(&previous)? != stringify(&next)? {', replace: 'if truthy(&previous) && stringify(&previous)? == stringify(&next)? && previous.is_undefined() {' }], case: removal1 },
  { name: 'N19 a removal completed before every acknowledgement', edits: [{ file: N, find: '                    || !seq(\n                        &length_of(&intent.get("removed"))?,\n                        &length_of(&intent.get("members"))?,\n                    )\n', replace: '' }], case: removal1 },
  { name: 'N20 an abandoned quiet removal keeping its holds', edits: [{ file: N, find: '                        if !seq(&prop(hold, "ownerID")?, &owner) {\n                            kept.push(hold.clone());', replace: '                        if !seq(&prop(hold, "ownerID")?, &owner) || kept.is_empty() {\n                            kept.push(hold.clone());' }], case: removal1 },
  { name: 'N21 a quiet removal keeping the retention hold', edits: [{ file: N, find: '                            vec![("revision", revision), ("holds", W::Array(Vec::new()))],', replace: '                            vec![("revision", revision)],' }], case: removal1 },
  { name: 'N22 an adoption keeping the settled plain holds', edits: [{ file: N, find: 'if kept.len() != all.len() {', replace: 'if kept.len() != all.len() && kept.is_empty() {' }], case: inheritRecover },
  { name: 'N23 an adopted intent keeping its previous owner', edits: [{ file: N, find: '                        &spread_with(intent, vec![("ownerID", input.get("ownerID"))]),', replace: '                        intent,' }], case: inheritRecover },
  { name: 'N24 the source owner\'s plain holds not settled', edits: [{ file: N, find: 'for owner in [intent.get("ownerID"), input.get("sourceOwnerID")] {', replace: 'for owner in [intent.get("ownerID")] {' }], case: inheritRecover },
  { name: 'N25 a shell job bound to a lease of another generation', edits: [{ file: N, find: '                if !seq(&prop(&session, "generation")?, &lease.get("generation")) {', replace: '                if !seq(&prop(&session, "generation")?, &session.get("generation")) {' }], case: shell1 },
  { name: 'N26 a job pointer of another lease overwritten', edits: [{ file: N, find: 'if (truthy(&previous) && !seq(&previous.get("token"), &input.get("token")))', replace: 'if (truthy(&previous) && previous.is_undefined())' }], case: shell1 },
  { name: 'N27 a second notice bound to a job', edits: [{ file: N, find: 'if truthy(&previous) && !seq(&previous, &notification) {', replace: 'if truthy(&previous) && previous.is_undefined() {' }], case: shell1 },
  { name: 'N28 a notice\'s item hash not recorded', edits: [{ file: N, find: '                    pairs.push(("itemHash", hash));', replace: '                    let _ = &hash;' }], case: shell1 },
  { name: 'N29 a shell completion delivered before publication', edits: [{ file: N, find: '                    || !settled_lease(&lease)?\n                {\n                    return Err(refused("native_shell_job_unavailable"));\n                }\n                let job = lease.get("nativeShellJob");\n                set_field(', replace: '                {\n                    return Err(refused("native_shell_job_unavailable"));\n                }\n                let job = lease.get("nativeShellJob");\n                set_field(' }], case: shell1 },
  { name: 'N30 a shell continuation of another generation acknowledged', edits: [{ file: N, find: '                        || !seq(&lease.get("generation"), &session.get("generation"))\n', replace: '' }], case: shell1 },
  { name: 'N31 a direct call admitted on a provisional boundary', edits: [{ file: N, find: '                    if truthy(&optional(&boundary, "provisional")) {\n                        return Err(refused("prompt_boundary_uncommitted"));\n                    }\n', replace: '' }], case: direct1 },
  { name: 'N32 a retried direct finish refused', edits: [{ file: N, find: '            if same {\n                return Ok(Resolution::Value(prop(&lease, "result")?));\n            }\n', replace: '' }], case: direct1 },
  { name: 'N33 a direct finish of another generation recorded', edits: [{ file: N, find: 'if !seq(&session.get("generation"), &input.get("generation")) {', replace: 'if !seq(&session.get("generation"), &session.get("generation")) {' }], case: direct1 },
  { name: 'N34 a refused batch member\'s sequence kept', edits: [{ file: N, find: 'assign_all(&mut repo.meta.borrow_mut(), &previous_meta);', replace: 'let _ = &previous_meta;' }], case: directBatch1 },
  // N35 first planted the frame (`run_in_frame` with the batch's own frame): equivalent here, the frame only attributes a
  // member's draws to its call, and the replay pairs identifiers one to one; the named snapshot programs prove the frame.
  { name: 'N35 batch members staged in reverse order', edits: [{ file: N, find: 'let item = match batch.items.borrow().get(index) {', replace: 'let item = match { let items = batch.items.borrow(); items.len().checked_sub(index + 1).and_then(|at| items.get(at).cloned()) } {' }], case: directBatch1 },
  { name: 'N36 every direct finish committed on its own', edits: [{ file: N, find: 'same_signal(&batch.signal, &signal) && batch.items.borrow().len() < DIRECT_BATCH', replace: 'same_signal(&batch.signal, &signal) && batch.items.borrow().len() < 1' }], case: directBatch1 },
  // N37 first planted the validation's rejection thrown at the call instead: equivalent at the seam (the jobs
  // differential's finishDirect cases settle alike), replaced.
  { name: 'N37 a direct finish with an upper-case fingerprint accepted', edits: [{ file: N, find: '            || !hex_run(\n                &nullish(input.get("executionFingerprint"), text("")),\n                64,\n                64,\n                b"",\n            )\n        {', replace: '            || !hex_run(\n                &nullish(input.get("executionFingerprint"), text("")),\n                0,\n                64,\n                b"ABCDEF",\n            )\n        {' }], case: direct1 },
  // The census in a serial segment: the same answers, one Git command more.
  { name: 'N38 the checkpoint ref read twice (one more Git command, the same answers)', edits: [{ file: N, find: '                let oid = js_trim(&output_string(&output));', replace: '                let _ = git::git(\n                    &ctx,\n                    &repo.root,\n                    &[String::from("--git-dir"), git_dir.clone(), String::from("rev-parse"), String::from("--verify"), reference.clone()],\n                    &GitOptions::default(),\n                )\n                .await?;\n                let oid = js_trim(&output_string(&output));' }], case: inheritRecover },
  // --- plan package L3j's speedups (value.rs, js.rs, store.rs, leases.rs): each optimisation undone wrongly ---
  { name: 'J01 a write to a shared object lost (copy on write without the write)', edits: [{ file: VA, find: '        let entries = Rc::make_mut(&mut self.0);', replace: '        let mut lost = (*self.0).clone();\n        let entries = &mut lost;' }], case: warm1 },
  { name: 'J02 a settled value moved into the first of several reactions', edits: [{ file: JS, find: '                let mut outcome = Some(outcome);\n                let last = all.len().saturating_sub(1);', replace: '                let mut outcome = Some(outcome);\n                let last = 0;' }], case: warm1 },
  { name: 'J03 the whole listing read in reverse order', edits: [{ file: ST, find: '                        rows.sort_by(|a, b| row_key_units(a).cmp(&row_key_units(b)));', replace: '                        rows.sort_by(|a, b| row_key_units(b).cmp(&row_key_units(a)));' }], case: warm1 },
  { name: 'J04 a listing row\'s object id taken from its type field', edits: [{ file: ST, find: 'let oid = fields.nth(2).map_or(W::Undefined, |field| {', replace: 'let oid = fields.nth(1).map_or(W::Undefined, |field| {' }], case: warm1 },
  { name: 'J05 publication takes every view file for a renamed one', edits: [{ file: G, find: 'if (seq_str(&from.get_ref("path"), file) && equal(&from.get_ref("entry"), entry))', replace: 'if (seq_str(&from.get_ref("entry"), file) && equal(&from.get_ref("entry"), entry))' }], case: lease1 },
  { name: 'J06 a property read by its first unit only', edits: [{ file: VA, find: '            .find(|(existing, _)| units_are(existing.units(), key))', replace: '            .find(|(existing, _)| existing.units().first() == key.encode_utf16().next().as_ref())' }], case: warm1 },
  // --- plan package L3k's speedups (js.rs, value.rs, store.rs, observe.rs, git.rs): each undone wrongly. Those no segment
  // reaches (a reaction order, a resolver set acting twice, a frame, the caches' keys, the visible-runs share, a size
  // in base 16, a mode compared with itself) are pinned by the crate's unit tests and the job-layer differential instead.
  { name: 'K01 a promise settled without its value while other handles hold it', edits: [{ file: JS, find: '        Rc::strong_count(&self.promise.0) == 1', replace: '        Rc::strong_count(&self.promise.0) >= 1' }], case: warm1 },
  { name: 'K02 a key read where only the lengths match', edits: [{ file: VA, find: '        std::cmp::Ordering::Equal => {\n            text.is_ascii()\n                && units\n                    .iter()\n                    .zip(text.bytes())\n                    .all(|(unit, byte)| *unit == u16::from(byte))\n        }', replace: '        std::cmp::Ordering::Equal => text.is_ascii(),' }], case: warm1 },
  { name: 'K03 a staged value of the baseline\'s length suppressed', edits: [{ file: ST, find: 'Some(Some(known)) if *known == data);', replace: 'Some(Some(known)) if known.len() == data.len());' }], case: warm1 },
  { name: 'K04 a page\'s size counted without its strings\' quotes', edits: [{ file: ST, find: '            self.0 += units.len() + 2;', replace: '            self.0 += units.len();' }], case: warm1 },
  { name: 'K05 a saved row\'s values given to its keys in reverse', edits: [{ file: GI, find: '        values.reverse();\n', replace: '' }], case: warm1 },
  { name: 'K06 a listed row reused for a row of the same key', edits: [{ file: ST, find: '            Some((known, parsed)) if known.units() == text.units() => {', replace: '            Some((known, parsed)) if row_text_key(known.units()) == row_text_key(text.units()) => {' }], case: warm1 },
  { name: 'K07 a string path upper-cased', edits: [{ file: O, find: '        W::String(text) => text.to_string_lossy(),', replace: '        W::String(text) => text.to_string_lossy().to_uppercase(),' }], case: warm1 },
  { name: 'R30 the admission check of a snapshot read skipped', edits: [{ file: L, find: '        async_fn(async move {\n            check_execution_admission(&ctx)?;\n            let result = match ledger.read_snapshot', replace: '        async_fn(async move {\n            let result = match ledger.read_snapshot' }], case: jobs(/nativeRemovals: aborted before the call/) },
]);

function run(command, args, options) {
  const result = spawnSync(command, args, { encoding: 'utf8', maxBuffer: 1 << 28, ...options });
  return { ok: result.status === 0 && !result.error, status: result.status, output: `${result.stdout ?? ''}${result.stderr ?? ''}${result.error ? String(result.error) : ''}` };
}

/** The rows a sweep reports failed or inconclusive, and the tests a node:test run reports failed. */
function failures(output) {
  return [...[...output.matchAll(/\[segment\] (?:FAIL|INCONCLUSIVE) (\S+)/g)].map((match) => match[1]),
    ...[...output.matchAll(/(?:^|\n)\s*\(fail\) ([^\n]+?)(?: \[[^\]\n]*\])?(?=\n)/g)].map((match) => match[1].trim()),
    ...[...output.matchAll(/(?:^|\n)\s*✖ ([^\n]+?)(?: \(\d[^)]*\))?(?=\n)/g)].map((match) => match[1].trim())];
}

function withBug(copy, bug, check) {
  const originals = new Map();
  try {
    for (const edit of bug.edits) {
      const file = path.join(copy.workspace, edit.file);
      if (!originals.has(file)) originals.set(file, readFileSync(file, 'utf8'));
      const text = readFileSync(file, 'utf8');
      const count = text.split(edit.find).length - 1;
      if (count !== 1) throw new Error(`planted bug "${bug.name}": its text occurs ${count} times in ${edit.file}`);
      writeFileSync(file, text.replace(edit.find, edit.replace));
    }
    return check();
  } finally {
    for (const [file, original] of originals) writeFileSync(file, original);
  }
}

export function main(argv = process.argv.slice(2)) {
  const only = argv.find((arg) => arg.startsWith('--only='))?.slice('--only='.length).split(';');
  const bugs = only ? BUGS.filter((bug) => only.some((name) => bug.name.includes(name))) : BUGS;
  if (argv.includes('--dry')) {
    const native = path.join(root, 'packages/harness-runtime/native/ledger');
    const wrong = [];
    for (const bug of bugs) {
      const texts = new Map();
      for (const edit of bug.edits) {
        const text = texts.get(edit.file) ?? readFileSync(path.join(native, edit.file), 'utf8');
        const count = text.split(edit.find).length - 1;
        if (count !== 1) wrong.push(`${bug.name}: ${count} in ${edit.file}`);
        texts.set(edit.file, text.replace(edit.find, edit.replace));
      }
    }
    console.log(wrong.length ? wrong.join('\n') : `every one of ${bugs.length} plants applies once`);
    return wrong.length ? 1 : 0;
  }
  const copy = workspaceCopy();
  const bin = path.join(copy.scratch, 'plant-bin');
  mkdirSync(bin, { recursive: true });
  const ledger = path.join(bin, 'devryan-ledger'), hooks = path.join(bin, 'devryan-ledger-test-hooks'), probe = path.join(bin, 'ledger-native-probe');
  let failed = true;
  const rows = [];
  try {
    const build = (kind) => {
      const hooksBuild = kind === 'hooks' || kind === 'proof' || kind === 'fault';
      const built = run(copy.cargo, kind === 'jobs' ? PROBE_BUILD : hooksBuild ? LEDGER_HOOKS_BUILD_ARGS : LEDGER_BUILD_ARGS, { cwd: copy.workspace, env: copy.env });
      if (built.ok) {
        const name = kind === 'jobs' ? 'ledger-native-probe' : 'devryan-ledger';
        copyFileSync(path.join(copy.scratch, 'target', 'debug', name), kind === 'jobs' ? probe : hooksBuild ? hooks : ledger);
      }
      return built;
    };
    const check = (testCase) => (testCase.kind === 'proof'
      // The proof test reads only the test-hooks build; the plain variable is checked to exist.
      ? run(process.execPath, ['--import=./scripts/test-isolation-preload.mjs', '--test', `--test-name-pattern=${testCase.pattern ?? 'standbys, restores and proofs'}`, SEGMENTS], { cwd: root, env: { ...process.env, [LEDGER_VARIABLE]: hooks, [LEDGER_HOOKS_VARIABLE]: hooks }, timeout: 900_000, killSignal: 'SIGKILL' })
      : testCase.kind === 'fault'
      ? run(process.execPath, ['--import=./scripts/test-isolation-preload.mjs', '--test', '--test-name-pattern=fault-injection tests pass', HOST], { cwd: root, env: { ...process.env, [LEDGER_VARIABLE]: hooks, [LEDGER_HOOKS_VARIABLE]: hooks }, timeout: 900_000, killSignal: 'SIGKILL' })
      : testCase.kind === 'jobs'
      ? run(process.execPath, ['--import=./scripts/test-isolation-preload.mjs', '--test', JOBS], { cwd: root, env: { ...process.env, [LEDGER_PROBE_VARIABLE]: probe }, timeout: 900_000, killSignal: 'SIGKILL' })
      : run(process.execPath, [SWEEP, testCase.kind === 'hooks' ? `--implementation=native-hooks:${hooks}` : `--implementation=native:${ledger}`, ...testCase.args], { cwd: root, env: process.env, timeout: 900_000, killSignal: 'SIGKILL' }));
    // A caught row with the first difference the sweep printed under it.
    const caughtBy = (testCase, output) => failures(output).filter((name) => (testCase.test ? testCase.test.test(name) : testCase.row.test(name)))
      .map((name) => { const at = output.indexOf(`FAIL ${name} `); const first = at === -1 ? null : output.slice(at).split('\n')[1]; return first?.startsWith('    ') ? `${name} (${first.trim().slice(0, 160)})` : name; });
    // The unchanged build passes every case.
    for (const kind of new Set(bugs.map((bug) => bug.case.kind))) {
      if (!build(kind).ok) throw new Error(`the unchanged ${kind === 'jobs' ? 'probe' : 'devryan-ledger'} does not build`);
      const seen = new Set();
      for (const bug of bugs.filter((entry) => entry.case.kind === kind)) {
        const key = JSON.stringify(bug.case.args ?? bug.case.pattern ?? bug.case.kind);
        if (seen.has(key)) continue;
        seen.add(key);
        const baseline = check(bug.case);
        if (!baseline.ok) throw new Error(`the unchanged build fails the case of "${bug.name}": ${failures(baseline.output).join('; ')}\n${baseline.output.slice(-2000)}`);
      }
    }
    for (const bug of bugs) {
      const row = withBug(copy, bug, () => {
        const built = build(bug.case.kind);
        if (!built.ok) return { name: bug.name, caught: false, byNamed: false, seconds: 0, by: `DOES NOT BUILD: ${built.output.slice(-600)}` };
        const started = Date.now(), result = check(bug.case);
        const named = caughtBy(bug.case, result.output);
        return { name: bug.name, caught: !result.ok, byNamed: named.length > 0, seconds: Math.round((Date.now() - started) / 1000), by: (named.length ? named : failures(result.output)).slice(0, 3).join('; ').slice(0, 300) };
      });
      rows.push(row);
      console.log(`${row.byNamed ? 'caught  ' : row.caught ? 'OTHER   ' : 'SURVIVED'} ${row.name} (${row.seconds} s)${row.by ? `: ${row.by}` : ''}`);
    }
    failed = false;
    console.log(JSON.stringify({ platform: `${process.platform} ${process.arch}`, planted: rows.length, caughtByNamed: rows.filter((row) => row.byNamed).length, caught: rows.filter((row) => row.caught).length, survived: rows.filter((row) => !row.caught).map((row) => row.name) }));
    return rows.every((row) => row.byNamed) ? 0 : 1;
  } finally {
    copy.dispose(failed);
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try { process.exitCode = main(); } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 1;
  }
}
