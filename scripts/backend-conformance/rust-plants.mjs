#!/usr/bin/env node
// Planted behaviour changes in the Rust candidate of a group (BH6, BH7; docs/TESTING.md,
// "Backend route-group conformance harness"): each plant is one switch of the
// crate's test-only `plants` feature (its `--plant <id>`), run as the candidate
// against its scenario's R, R' and J recordings, and must do what its `expect`
// says: be caught by the named component and rule (or fault) at the named step,
// or escape for the stated reason. Too heavy for a test file, so it is a command:
//
//   (first, outside the guard: the Rust candidate's build command with --plants)
//   node scripts/test-isolation-guard.mjs node scripts/backend-conformance/rust-plants.mjs [--group=<name>] [--plant=<id>,...] [--keep-artifacts]
//
// (the group defaults to magic-prompts, the pilot; plans is BH11's.)
//
// The scenarios run once on R, R' and J (each row must be passed or the open row its scenario waives), and
// once on the unplanted Rust candidate (every row passed or open in the same way); then every plant. One
// line per row mismatch and per plant, and a last line with every count. Exit 0: everything as expected;
// 1: a mismatch; 64: refused (outside the guard, the binary missing or stale).
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { runClosure } from './closure.mjs';
import { interruptTeardown } from './driver.mjs';
import { GROUPS } from './groups.mjs';
import { plantResult } from './plants.mjs';
import { rustCandidateCommand } from './rust-candidate.mjs';
import { RunRefused, createBackendRun } from './run-scratch.mjs';
import { FILE_STATES, READS_AND_WRITES, REQUEST_FORMS, RESTARTS, ROUTES_AND_FORMS, OVERLAPPING_WRITES, TEXTS_AND_FILES, UMASK, WRITE_LOCK, WRITE_ORDER } from './scenarios/magic-prompts.mjs';
import * as SF from './scenarios/session-folders.mjs';
import * as PL from './scenarios/plans.mjs';
import * as AM from './scenarios/global-agents-md.mjs';
import * as TH from './scenarios/themes.mjs';
import * as IA from './scenarios/image-assets.mjs';
import * as PS from './scenarios/pwa-static.mjs';
import * as PI from './scenarios/project-icons.mjs';
import * as EV from './scenarios/evidence.mjs';
import { SCENARIOS_BY_GROUP } from './scenario-rows.mjs';

const RW = READS_AND_WRITES.id;
const WL = WRITE_LOCK.id;
const RS = RESTARTS.id;
const RF = REQUEST_FORMS.id;
const RAF = ROUTES_AND_FORMS.id;
const FS = FILE_STATES.id;
const WO = WRITE_ORDER.id;
const TF = TEXTS_AND_FILES.id;
const NO_MKDIR = 'the data file\'s folder is the data root itself, which the harness makes and which also holds the reference\'s own edge files (its vault key): no data-root state the harness can make removes it, so the runtime\'s mkdir never has anything to make';
const ORDER = 'the order of different header names is the transport\'s framing, which the comparer does not compare (design §2.2; the comparer\'s header rule)';

/** Each plant: the `--plant` id of the crate (its plant switch list), its scenario, and what must happen. */
export const RUST_PLANTS = Object.freeze([
  { id: 'status-422', scenario: RW, step: 'put-id-161', component: 'status', rule: 'bytes' },
  { id: 'etag-dropped', scenario: RW, step: 'get-empty', component: 'headers.etag', rule: 'headers' },
  { id: 'headers-reordered', scenario: RW, expect: 'by-design', why: ORDER },
  { id: 'extra-header', scenario: RW, step: 'get-empty', component: 'headers.x-powered-by', rule: 'headers' },
  { id: 'content-type-no-charset', scenario: RW, step: 'get-empty', component: 'headers.content-type', rule: 'headers' },
  { id: 'version-string', scenario: RW, step: 'get-empty', component: 'body', rule: 'bytes' },
  { id: 'error-text', scenario: RW, step: 'put-text-number', component: 'body', rule: 'bytes' },
  { id: 'trailing-newline', scenario: RW, step: 'put-visible', component: 'tree.magic-prompts.json.bytes', rule: 'bytes' },
  { id: 'file-mode-600', scenario: RW, step: 'put-visible', component: 'tree.magic-prompts.json.mode', rule: 'inode' },
  { id: 'replaced-not-in-place', scenario: RW, step: 'put-replace', component: 'tree.magic-prompts.json.replaced', rule: 'inode' },
  { id: 'temporary-left-behind', scenario: RW, step: 'put-visible', component: 'tree.magic-prompts.json.tmp', rule: 'inode' },
  { id: 'missing-write', scenario: RW, step: 'put-visible', component: 'tree.magic-prompts.json', rule: 'inode' },
  { id: 'no-write-lock', scenario: WL, step: 'two-puts', component: 'concurrency(not admissible)', rule: 'concurrency' },
  { id: 'no-write-lock-plain', scenario: OVERLAPPING_WRITES.id, step: 'overlapping-puts-1', component: 'tree.magic-prompts.json.bytes', rule: 'bytes' },
  { id: 'id-limit-159', scenario: RW, step: 'put-id-160', component: 'status', rule: 'bytes' },
  { id: 'text-limit-off-by-one', scenario: RW, step: 'put-text-200000', component: 'status', rule: 'bytes' },
  { id: 'lone-surrogate-rejected', scenario: RW, step: 'put-text-lone-surrogate', component: 'status', rule: 'bytes' },
  { id: 'stale-cache', scenario: RS, step: 'get-after-external', component: 'body', rule: 'bytes' },
  { id: 'answered-before-durable', scenario: RW, step: 'put-visible', component: 'tree.magic-prompts.json', rule: 'inode' },
  { id: 'rust-error-text', scenario: FS, step: 'put-directory', component: 'body', rule: 'bytes' },
  { id: 'duplicate-key-first-wins', scenario: RW, step: 'put-duplicate-keys', component: 'body', rule: 'bytes' },
  { id: 'case-sensitive-routes', scenario: RF, step: 'get-other-case', component: 'status', rule: 'bytes' },
  { id: 'never-not-modified', scenario: RF, step: 'get-if-none-match', component: 'status', rule: 'bytes' },
  { id: 'content-length-off-by-one', scenario: RW, step: 'get-empty', fault: 'response-incomplete' },
  { id: 'brotli-unsupported', scenario: RAF, step: 'put-brotli', component: 'status', rule: 'bytes' },
  { id: 'envelope-echoed', scenario: RW, step: 'get-empty', component: 'headers.x-devryan-harness-seq', rule: 'headers' },
  { id: 'head-with-body', scenario: RF, step: 'head', fault: 'response-trailing' },
  // Fix round 1: the order of writes the JavaScript gives timelines of bytes, and the review's plants that escaped (S7).
  { id: 'tickets-at-body-end', scenario: WO, step: 'unread-body-delete-all', component: 'tree.magic-prompts.json.bytes', rule: 'bytes' },
  { id: 'compressed-ticket-at-body-end', scenario: WO, step: 'compressed-and-plain', component: 'tree.magic-prompts.json.bytes', rule: 'bytes' },
  { id: 'accept-order', scenario: WO, step: 'readable-together', component: 'tree.magic-prompts.json.bytes', rule: 'bytes' },
  { id: 'get-waits-for-turn', scenario: WO, step: 'read-during-write', component: 'body', rule: 'bytes' },
  { id: 'no-trim-delete', scenario: TF, step: 'delete-id-space', component: 'status', rule: 'bytes' },
  { id: 'visible-ascii-trim', scenario: TF, step: 'put-visible-unicode-spaces', component: 'status', rule: 'bytes' },
  { id: 'length-in-utf8-bytes', scenario: TF, step: 'put-text-emoji-200000', component: 'status', rule: 'bytes' },
  { id: 'proto-kept-on-read', scenario: TF, step: 'get-proto-file', component: 'body', rule: 'bytes' },
  { id: 'read-bom-stripped', scenario: TF, step: 'get-bom-file', component: 'body', rule: 'bytes' },
  { id: 'gzip-first-member-only', scenario: TF, step: 'put-gzip-two-members', component: 'status', rule: 'bytes' },
  { id: 'no-mkdir', scenario: TF, expect: 'by-design', why: NO_MKDIR },
  // Fix round 1 of BH7 (S4): a mode the umask no longer gives; equal under 022, so judged under 027.
  { id: 'mode-fixed-644', scenario: UMASK.id, step: 'put-new', component: 'tree.magic-prompts.json.mode', rule: 'inode' },
].map((plant) => ({ expect: 'caught', ...plant })));

const SF_RW = SF.READS_AND_WRITES.id;
const SF_WO = SF.WRITE_ORDER.id;
const SF_RS = SF.RESTARTS.id;
const SF_FS = SF.FILE_STATES.id;
const SF_TF = SF.TEMPORARY_FILES.id;
const SF_RF = SF.REQUEST_FORMS.id;
const DOC = 'tree.sessions-directories.json';
const SF_OS = SF.OVERLAPPING_SAVES.id;
const SF_U027 = SF.UMASK_027.id;
const VECTORS = 'held by the crate\'s vectors instead: ROUTE_PLANT=<id> cargo test -p devryan-route-session-folders --features plants --test vectors fails';
/** The second group's plants: the shared request path's 14 switches on its scenarios, and its own. */
export const SESSION_FOLDERS_PLANTS = Object.freeze([
  { id: 'etag-dropped', scenario: SF_RW, step: 'get-empty', component: 'headers.etag', rule: 'headers' },
  { id: 'headers-reordered', scenario: SF_RW, expect: 'by-design', why: ORDER },
  { id: 'extra-header', scenario: SF_RW, step: 'get-empty', component: 'headers.x-powered-by', rule: 'headers' },
  { id: 'content-type-no-charset', scenario: SF_RW, step: 'get-empty', component: 'headers.content-type', rule: 'headers' },
  { id: 'duplicate-key-first-wins', scenario: SF_RW, step: 'post-values', component: `${DOC}.bytes`, rule: 'bytes' },
  { id: 'never-not-modified', scenario: SF_RF, step: 'get-if-none-match', component: 'status', rule: 'bytes' },
  { id: 'content-length-off-by-one', scenario: SF_RW, step: 'get-empty', fault: 'response-incomplete' },
  { id: 'brotli-unsupported', scenario: SF_RF, step: 'post-brotli', component: 'status', rule: 'bytes' },
  { id: 'envelope-echoed', scenario: SF_RW, step: 'get-empty', component: 'headers.x-devryan-harness-seq', rule: 'headers' },
  { id: 'head-with-body', scenario: SF_RF, step: 'head', fault: 'response-trailing' },
  { id: 'tickets-at-body-end', scenario: SF_WO, step: 'unread-body-get', component: 'body', rule: 'bytes' },
  { id: 'compressed-ticket-at-body-end', scenario: SF_WO, step: 'compressed-and-plain', component: `${DOC}.bytes`, rule: 'bytes' },
  { id: 'accept-order', scenario: SF_WO, step: 'readable-together', component: `${DOC}.bytes`, rule: 'bytes' },
  { id: 'gzip-first-member-only', scenario: SF_RF, step: 'post-gzip-two-members', component: 'status', rule: 'bytes' },
  { id: 'status-422', scenario: SF_RW, step: 'post-array', component: 'status', rule: 'bytes' },
  { id: 'error-text', scenario: SF_RW, step: 'post-array', component: 'body', rule: 'bytes' },
  { id: 'limit-off-by-one', scenario: SF_RW, step: 'post-at-limit', component: 'status', rule: 'bytes' },
  { id: 'limit-in-utf16-units', scenario: SF_RW, step: 'post-over-limit-utf8', component: 'status', rule: 'bytes' },
  { id: 'trailing-newline', scenario: SF_RW, step: 'post-document', component: `${DOC}.bytes`, rule: 'bytes' },
  { id: 'indent-4', scenario: SF_RW, step: 'post-document', component: `${DOC}.bytes`, rule: 'bytes' },
  { id: 'file-mode-600', scenario: SF_RW, step: 'post-document', component: `${DOC}.mode`, rule: 'inode' },
  { id: 'written-in-place', scenario: SF_RW, step: 'post-replace', component: `${DOC}.replaced`, rule: 'inode' },
  { id: 'temporary-left-behind', scenario: SF_FS, step: 'post-directory', component: `${DOC}.tmp-`, rule: 'inode' },
  { id: 'temporary-name-without-pid', scenario: SF_FS, step: 'post-directory', component: 'body', rule: 'bytes' },
  { id: 'shared-temporary-name', scenario: SF_FS, step: 'post-directory', component: 'body', rule: 'bytes' },
  { id: 'no-cleanup', scenario: SF_TF, step: 'post-fails-after-cleaning', component: `${DOC}.tmp-`, rule: 'inode' },
  { id: 'cleanup-follows-links', scenario: SF_TF, step: 'post-fails-after-cleaning', component: `${DOC}.tmp-6-link`, rule: 'inode' },
  { id: 'cleanup-ignores-age', scenario: SF_TF, step: 'post-fails-after-cleaning', component: `${DOC}.tmp-2-fresh`, rule: 'inode' },
  { id: 'cleanup-after-write', scenario: SF_TF, step: 'post-fails-after-cleaning', component: `${DOC}.tmp-`, rule: 'inode' },
  { id: 'missing-write', scenario: SF_RW, step: 'post-document', component: DOC, rule: 'inode' },
  { id: 'answered-before-durable', scenario: SF_RW, step: 'post-document', component: DOC, rule: 'inode' },
  { id: 'get-waits-for-turn', scenario: SF_WO, step: 'read-during-write', component: 'body', rule: 'bytes' },
  { id: 'stale-cache', scenario: SF_RS, step: 'get-after-external', component: 'body', rule: 'bytes' },
  { id: 'case-sensitive-routes', scenario: SF_RF, step: 'get-other-case', component: 'status', rule: 'bytes' },
  { id: 'read-bom-stripped', scenario: SF_FS, step: 'get-bom-file', component: 'body', rule: 'bytes' },
  { id: 'replacement-per-byte', scenario: SF_FS, step: 'get-not-utf8-file', component: 'body', rule: 'bytes' },
  { id: 'lone-surrogate-raw', scenario: SF_RW, step: 'post-values', component: `${DOC}.bytes`, rule: 'bytes' },
  { id: 'index-keys-in-place', scenario: SF_RW, step: 'post-values', component: `${DOC}.bytes`, rule: 'bytes' },
  { id: 'duplicate-key-last-place', scenario: SF_RW, step: 'post-values', component: `${DOC}.bytes`, rule: 'bytes' },
  { id: 'proto-dropped', scenario: SF_RW, step: 'post-values', component: `${DOC}.bytes`, rule: 'bytes' },
  { id: 'negative-zero-kept', scenario: SF_RW, step: 'post-values', component: `${DOC}.bytes`, rule: 'bytes' },
  { id: 'rust-error-text', scenario: SF_FS, step: 'post-directory', component: 'body', rule: 'bytes' },
  { id: 'read-errors-as-empty', scenario: SF_FS, step: 'get-directory', component: 'body', rule: 'bytes' },
  { id: 'depth-limit-100', scenario: SF_FS, step: 'get-deep-ok', component: 'body', rule: 'bytes' },
  { id: 'form-holes-kept', scenario: SF_RF, step: 'post-form-shapes', component: `${DOC}.bytes`, rule: 'bytes' },
  { id: 'empty-json-refused', scenario: SF_RW, step: 'post-empty-json', component: 'status', rule: 'bytes' },
  // The independent review's 42 plants (BH7 fix round 1), each with the row that catches it now, or why none can and
  // what holds it instead (VECTORS: tests/vectors.rs of the crate, run with the plants feature and ROUTE_PLANT).
  { id: 'rv-empty-doc-order', scenario: SF_RW, step: 'get-empty', component: 'headers.etag', rule: 'etag' },
  // Under Electron's Node a directory read's EISDIR text names no path (BHN), so the plant shows first at EACCES.
  { id: 'rv-get-text-no-path', scenario: SF_FS, step: 'get-unreadable', component: 'body', rule: 'bytes' },
  { id: 'rv-get-loop-empty', scenario: SF_FS, step: 'get-link-loop', component: 'status', rule: 'bytes' },
  { id: 'rv-tmp-in-subdir', scenario: SF_RW, step: 'post-document', component: 'tree..tmp', rule: 'inode' },
  { id: 'rv-tmp-in-os-tmpdir', scenario: SF_FS, step: 'post-directory', component: 'body', rule: 'bytes' },
  { id: 'rv-mode-640', scenario: SF_RW, step: 'post-document', component: `${DOC}.mode`, rule: 'inode' },
  { id: 'rv-no-mkdir', scenario: SF_RW, expect: 'by-design', why: NO_MKDIR },
  { id: 'rv-cleanup-recurses', scenario: SF_TF, step: 'post-read-only-root', component: 'tree.folder', rule: 'inode' },
  { id: 'rv-cleanup-on-get', scenario: SF_TF, step: 'get-before', component: `${DOC}.tmp-`, rule: 'inode' },
  { id: 'rv-get-trailing-newline', scenario: SF_RW, step: 'get-after-post', component: 'headers.etag', rule: 'etag' },
  { id: 'rv-get-pretty', scenario: SF_RW, step: 'get-after-post', component: 'headers.etag', rule: 'etag' },
  { id: 'rv-get-non-object-empty', scenario: SF_FS, step: 'get-null-file', component: 'headers.etag', rule: 'etag' },
  { id: 'rv-get-raw-bytes', scenario: SF_RW, step: 'get-after-post', component: 'headers.etag', rule: 'etag' },
  { id: 'rv-post-accepts-array', scenario: SF_RW, step: 'post-array', component: 'status', rule: 'bytes' },
  { id: 'rv-size-before-type', scenario: SF_RW, step: 'post-array-over-limit', component: 'status', rule: 'bytes' },
  { id: 'rv-limit-ignores-newlines', scenario: SF_RW, step: 'post-form-over-limit', component: 'status', rule: 'bytes' },
  { id: 'rv-success-extra-key', scenario: SF_RW, step: 'post-document', component: 'headers.etag', rule: 'etag' },
  { id: 'rv-error-key-message', scenario: SF_FS, step: 'post-directory', component: 'body', rule: 'bytes' },
  { id: 'rv-no-save-lock', scenario: SF_OS, step: 'two-saves-1', component: `${DOC}.bytes`, rule: 'bytes' },
  { id: 'rv-rename-through-link', scenario: SF_FS, step: 'post-over-dangling-link', component: `${DOC}.type`, rule: 'inode' },
  { id: 'rv-rename-text-from-only', scenario: SF_FS, step: 'post-directory', component: 'body', rule: 'bytes' },
  { id: 'rv-uuid-v7', scenario: SF_FS, step: 'post-directory', component: 'body', rule: 'bytes' },
  { id: 'rv-uuid-constant', scenario: SF_FS, step: 'post-read-only-root', component: 'body', rule: 'bytes' },
  { id: 'rv-mode-fixed-644', scenario: SF_U027, step: 'post-new', component: `${DOC}.mode`, rule: 'inode' },
  { id: 'rv-cleanup-boundary-strict', scenario: SF_TF, expect: 'by-design', why: `the day boundary needs a clock both arms share; ${VECTORS} (cleanup.tsv: the files exactly a day before the clock)` },
  { id: 'rv-cleanup-continues', scenario: SF_TF, expect: 'by-design', why: 'a removal refused while a later one succeeds needs an unremovable file in a writable folder (an immutable flag), which neither a data-root state nor the vectors (an unprivileged scratch folder) can make; the JavaScript defect 6' },
  { id: 'rv-cleanup-removes-dirs', scenario: SF_TF, step: 'post-fails-after-cleaning', component: `${DOC}.tmp-3-stale-dir`, rule: 'inode' },
  { id: 'rv-cleanup-prefix-no-dash', scenario: SF_TF, step: 'post-fails-after-cleaning', component: `${DOC}.tmp`, rule: 'inode' },
  { id: 'rv-cleanup-uses-ctime', scenario: SF_TF, step: 'post-fails-after-cleaning', component: `${DOC}.tmp-`, rule: 'inode' },
  { id: 'rv-cleanup-any-file-prefix', scenario: SF_TF, step: 'post-fails-after-cleaning', component: 'tree.other.json.tmp-4-stale', rule: 'inode' },
  { id: 'rv-read-nofollow', scenario: SF_FS, step: 'get-dangling-link', component: 'status', rule: 'bytes' },
  { id: 'rv-escape-del', scenario: SF_RW, step: 'post-values', component: `${DOC}.bytes`, rule: 'bytes' },
  { id: 'rv-escape-2028', scenario: SF_RW, step: 'post-values', component: `${DOC}.bytes`, rule: 'bytes' },
  { id: 'rv-transcode-nested-number-raw', scenario: SF_RW, step: 'post-values', component: `${DOC}.bytes`, rule: 'bytes' },
  { id: 'rv-transcode-escape-raw', scenario: SF_RW, step: 'post-values', component: `${DOC}.bytes`, rule: 'bytes' },
  { id: 'rv-index-key-01', scenario: SF_RW, step: 'post-values-in-order', component: `${DOC}.bytes`, rule: 'bytes' },
  { id: 'rv-index-key-max', scenario: SF_RW, step: 'post-values', component: `${DOC}.bytes`, rule: 'bytes' },
  { id: 'rv-canonical-integer-any-length', scenario: SF_RW, step: 'post-values', component: `${DOC}.bytes`, rule: 'bytes' },
  { id: 'rv-form-number-coerce', scenario: SF_RF, step: 'post-form', component: `${DOC}.bytes`, rule: 'bytes' },
  { id: 'rv-bom-kept', scenario: SF_RF, step: 'post-utf16', component: 'status', rule: 'bytes' },
  { id: 'rv-param-limit-1001', scenario: SF_RF, expect: 'by-design', why: `1 001 parameters are refused by the edge (body-parser's 413 page), and an edge exchange is never sent to a candidate; ${VECTORS} (requests.tsv: 1 000 and 1 001 parameters, plain and gzip)` },
  { id: 'rv-chunk-ext-refused', scenario: SF_RF, step: 'post-chunked-extension', component: 'status', rule: 'bytes' },
].map((plant) => ({ expect: 'caught', ...plant })));

const PL_RW = PL.READS_AND_WRITES.id;
const PL_SS = PL.SELECTED_SOURCE.id;
const PL_RF = PL.REQUEST_FORMS.id;
const PL_FS = PL.FILE_STATES.id;
const PLAN = 'tree.projects/path_L2RldnJ5YW4taGFybmVzcy9wbGFucy1wcm9qZWN0/plans';
const UNREACHED = 'no scenario reaches the switch: the scripted identities always match the route policy\'s patterns and no native runtime answers continuation receipts; the crate\'s unit tests and the JavaScript\'s own tests hold the branch';
const NO_TRACE = 'the lock and the temporary file live and go within one exchange and leave the tree as the JavaScript leaves it; the harness compares trees, not file-system calls. BH9\'s storage differential holds them call for call (its plants write-without-lock, lock-file-renamed and temporary-renamed)';
const PLANS_ORDER = 'the plans group takes no place in the order of writes (its lock is the storage core\'s) and a scripted scenario refuses concurrent and staged steps (BH10\'s named limit), so no plans row judges the order of writes; the first two groups\' write-order rows judge it';
/** The third group's plants (BH11): its own (src/plant.rs of devryan-route-plans) and two of the shared path. */
export const PLANS_PLANTS = Object.freeze([
  { id: 'web-operation-skipped', scenario: PL_RW, step: 'get-missing', component: 'scripted', rule: 'scripted' },
  { id: 'location-header-dropped', scenario: PL_RW, step: 'get-missing', component: 'scripted', rule: 'scripted' },
  { id: 'auth-header-dropped', scenario: PL_RW, step: 'get-missing', component: 'scripted', rule: 'scripted' },
  { id: 'project-list-skipped', scenario: PL_RW, step: 'get-missing', component: 'scripted', rule: 'scripted' },
  { id: 'message-page-skipped', scenario: PL_RW, step: 'get-missing', component: 'scripted', rule: 'scripted' },
  { id: 'privileged-page-skipped', scenario: PL_RW, step: 'get-missing', component: 'scripted', rule: 'scripted' },
  { id: 'registered-after-sequence', scenario: PL_RW, step: 'get-missing', component: 'scripted', rule: 'scripted' },
  { id: 'primary-before-receipts', scenario: PL_RW, step: 'get-missing', component: 'scripted', rule: 'scripted' },
  { id: 'receipts-for-source', scenario: PL_RW, step: 'get-missing', component: 'scripted', rule: 'scripted' },
  { id: 'settlement-skipped', scenario: PL_RW, step: 'get-missing', component: 'scripted', rule: 'scripted' },
  { id: 'settlement-on-selected', scenario: PL_SS, step: 'get-missing', fault: 'stub-unscripted' },
  { id: 'web-operation-without-directory', scenario: PL_RW, step: 'get-missing', component: 'scripted', rule: 'scripted' },
  { id: 'route-patterns-ignored', scenario: PL_RW, expect: 'by-design', why: UNREACHED },
  { id: 'canonical-diagnostic-dropped', scenario: PL_RW, step: 'get-opencode-500', component: 'events', rule: 'effects' },
  { id: 'cause-category-transport', scenario: PL_RW, step: 'get-opencode-500', component: 'events', rule: 'effects' },
  { id: 'diagnostic-session-dropped', scenario: PL_RW, step: 'get-opencode-500', component: 'events', rule: 'effects' },
  { id: 'sentinel-ignored', scenario: PL_RW, step: 'get-missing', component: 'status', rule: 'bytes' },
  { id: 'stale-source-allowed', scenario: PL_SS, step: 'post-stale-source', component: 'status', rule: 'bytes' },
  { id: 'continuation-chain-unbounded', scenario: PL_RW, expect: 'by-design', why: UNREACHED },
  { id: 'current-inverted', scenario: PL_RW, step: 'get-missing', component: 'scripted', rule: 'scripted' },
  { id: 'mismatch-status-400', scenario: PL_RW, step: 'put-identity-mismatch', component: 'status', rule: 'bytes' },
  { id: 'owner-changed-text', scenario: PL_RW, step: 'put-source-moved', component: 'body', rule: 'bytes' },
  { id: 'get-fallback-text', scenario: PL_RW, step: 'get-unsettled-plain', component: 'body', rule: 'bytes' },
  { id: 'reason-dropped', scenario: PL_RW, step: 'get-unsettled', component: 'body', rule: 'bytes' },
  { id: 'put-echoes-canonical', scenario: PL_RW, step: 'put-edit', component: 'body', rule: 'bytes' },
  { id: 'eacces-as-500', scenario: PL_FS, step: 'get-unreadable', component: 'status', rule: 'bytes' },
  { id: 'path-relative', scenario: PL_RW, step: 'post-create', component: 'body', rule: 'bytes' },
  { id: 'event-dropped', scenario: PL_RW, step: 'post-create', component: 'events', rule: 'effects' },
  { id: 'event-on-existing', scenario: PL_RW, step: 'post-again', component: 'events', rule: 'effects' },
  { id: 'stage-renamed', scenario: PL_RW, step: 'post-create', component: 'events', rule: 'effects' },
  { id: 'refused-code-dropped', scenario: PL_RW, step: 'put-stale', component: 'events', rule: 'effects' },
  { id: 'stages-reordered', scenario: PL_RW, step: 'post-create', component: 'events', rule: 'effects' },
  { id: 'request-id-per-stage', scenario: PL_RW, step: 'post-create', component: 'events', rule: 'effects' },
  { id: 'trigger-ignored', scenario: PL_RW, step: 'post-create', component: 'events', rule: 'effects' },
  { id: 'diagnostics-dropped', scenario: PL_RW, step: 'post-create', component: 'events', rule: 'effects' },
  { id: 'plan-mode-644', scenario: PL_RW, step: 'post-create', component: `${PLAN}/1700000000000-ses_plan1-msg_a1.md.mode`, rule: 'inode' },
  { id: 'mkdir-mode-700', scenario: PL_RW, step: 'post-create', component: 'tree.projects', rule: 'inode' },
  { id: 'lock-left', scenario: PL_RW, step: 'post-create', component: `${PLAN}/1700000000000-ses_plan1-msg_a1.md.lock`, rule: 'inode' },
  { id: 'lock-skipped', scenario: PL_RW, expect: 'by-design', why: NO_TRACE },
  { id: 'temporary-misnamed', scenario: PL_RW, expect: 'by-design', why: NO_TRACE },
  // The shared path's 14.
  { id: 'etag-dropped', scenario: PL_RW, step: 'get-missing', component: 'headers.etag', rule: 'headers' },
  { id: 'head-with-body', scenario: PL_RF, step: 'head', fault: 'response-trailing' },
  { id: 'headers-reordered', scenario: PL_RW, expect: 'by-design', why: ORDER },
  { id: 'extra-header', scenario: PL_RW, step: 'get-missing', component: 'headers.x-powered-by', rule: 'headers' },
  { id: 'content-type-no-charset', scenario: PL_RW, step: 'get-missing', component: 'headers.content-type', rule: 'headers' },
  { id: 'content-length-off-by-one', scenario: PL_RW, step: 'get-missing', fault: 'response-incomplete' },
  { id: 'brotli-unsupported', scenario: PL_RF, step: 'put-encoding-br', component: 'status', rule: 'bytes' },
  { id: 'envelope-echoed', scenario: PL_RW, step: 'get-missing', component: 'headers.x-devryan-harness-seq', rule: 'headers' },
  { id: 'duplicate-key-first-wins', scenario: PL_RF, expect: 'by-design', why: 'the switch lives in the shared path\'s JSON readers; this group reads a JSON body with the ledger\'s JSON.parse (devryan-js-layer), which the switch does not reach; the row put-json-duplicate-key judges that parser\'s last-wins' },
  { id: 'never-not-modified', scenario: PL_RF, expect: 'by-design', why: 'no conditional GET is fresh on every arm (its ETag covers the arm\'s absolute path: census waiver conditional-fresh), so no row expects a 304' },
  { id: 'tickets-at-body-end', scenario: PL_RW, expect: 'by-design', why: PLANS_ORDER },
  { id: 'compressed-ticket-at-body-end', scenario: PL_RW, expect: 'by-design', why: PLANS_ORDER },
  { id: 'accept-order', scenario: PL_RW, expect: 'by-design', why: PLANS_ORDER },
  { id: 'gzip-first-member-only', scenario: PL_RF, expect: 'by-design', why: 'no plans form sends a gzip body of two members (the first two groups\' rows judge the shared inflater)' },
].map((plant) => ({ expect: 'caught', ...plant })));


const AM_RW = AM.READS_AND_WRITES.id;
const AM_LIM = AM.LIMIT.id;
const AM_FS = AM.FILE_STATES.id;
const AM_RF = AM.REQUEST_FORMS.id;
const AM_FILE = 'tree.home:.config/opencode/AGENTS.md';
const AM_ORDER = 'the group has no concurrent or staged scenario (named limit: the admissible serialisations compare raw answers that carry the coordinator\'s changedAt and in-memory revision, so no reference concurrent result is linearisable), so no row judges the order of writes';
/** The fourth group's plants (BH12): its own (src/plant.rs of devryan-route-global-agents-md) and the shared path's 14. */
export const AGENTS_MD_PLANTS = Object.freeze([
  { id: 'no-final-newline', scenario: AM_RW, step: 'put-first', component: 'body', rule: 'bytes' },
  { id: 'trim-ascii-only', scenario: AM_RW, step: 'put-unicode-spaces', component: 'body', rule: 'bytes' },
  { id: 'limit-off-by-one', scenario: AM_LIM, step: 'put-form-at-limit', component: 'status', rule: 'bytes' },
  { id: 'limit-in-units', scenario: AM_LIM, step: 'put-form-two-byte-over', component: 'status', rule: 'bytes' },
  { id: 'limit-status-400', scenario: AM_LIM, step: 'put-form-over-limit', component: 'status', rule: 'bytes' },
  { id: 'limit-text', scenario: AM_LIM, step: 'put-form-over-limit', component: 'body', rule: 'bytes' },
  { id: 'always-write', scenario: AM_RW, step: 'put-same', component: AM_FILE, rule: 'last-writer' },
  { id: 'revision-on-unchanged', scenario: AM_RW, step: 'put-empty-first', component: 'body', rule: 'bytes' },
  { id: 'changed-at-missing', scenario: AM_RW, step: 'put-first', component: 'body', rule: 'bytes' },
  { id: 'changed-at-on-unchanged', scenario: AM_RW, step: 'put-same', component: 'body', rule: 'bytes' },
  { id: 'no-mark-when-unchanged', scenario: AM_RW, step: 'put-empty-first', component: 'body', rule: 'bytes' },
  { id: 'scope-agents', scenario: AM_RW, step: 'put-first', component: 'body', rule: 'bytes' },
  { id: 'can-force-false', scenario: AM_RW, step: 'put-first', component: 'body', rule: 'bytes' },
  { id: 'revision-starts-at-1', scenario: AM_RW, step: 'put-empty-first', component: 'body', rule: 'bytes' },
  { id: 'clear-truncates', scenario: AM_RW, step: 'put-whitespace', component: AM_FILE, rule: 'inode' },
  { id: 'no-mkdir', scenario: AM_RW, step: 'put-first', component: 'status', rule: 'bytes' },
  { id: 'folder-mode-700', scenario: AM_RW, step: 'put-first', component: 'tree.home:.config', rule: 'inode' },
  { id: 'file-mode-600', scenario: AM_RW, step: 'put-first', component: `${AM_FILE}.mode`, rule: 'inode' },
  { id: 'replaced-not-in-place', scenario: AM_RW, step: 'put-edit', component: AM_FILE, rule: 'inode' },
  { id: 'bom-stripped', scenario: AM_FS, step: 'get-bom-and-invalid', component: 'body', rule: 'bytes' },
  { id: 'invalid-bytes-dropped', scenario: AM_FS, step: 'get-bom-and-invalid', component: 'body', rule: 'bytes' },
  { id: 'missing-is-404', scenario: AM_RW, step: 'get-missing', component: 'status', rule: 'bytes' },
  { id: 'exists-when-missing', scenario: AM_RW, step: 'get-missing', component: 'body', rule: 'bytes' },
  { id: 'error-status-400', scenario: AM_FS, step: 'get-unreadable', component: 'status', rule: 'bytes' },
  { id: 'error-text-without-path', scenario: AM_FS, step: 'get-unreadable', component: 'body', rule: 'bytes' },
  { id: 'number-as-string', scenario: AM_RW, step: 'put-number', component: 'body', rule: 'bytes' },
  { id: 'form-ignored', scenario: AM_RF, step: 'put-form', component: 'body', rule: 'bytes' },
  { id: 'key-order', scenario: AM_RW, step: 'get-after-put', component: 'body', rule: 'bytes' },
  { id: 'echo-saved', scenario: AM_RW, step: 'put-lone-surrogate', component: 'body', rule: 'bytes' },
  { id: 'compare-bytes', scenario: AM_RW, step: 'put-lone-surrogate-again', component: 'body', rule: 'bytes' },
  { id: 'case-sensitive-routes', scenario: AM_RF, step: 'get-other-case', component: 'status', rule: 'bytes' },
  { id: 'no-save-order', scenario: AM_RW, expect: 'by-design', why: AM_ORDER },
  { id: 'rm-text', scenario: AM_FS, step: 'put-clear-read-only-folder', component: 'body', rule: 'bytes' },
  // The shared path's 14.
  { id: 'etag-dropped', scenario: AM_RW, step: 'get-missing', component: 'headers.etag', rule: 'headers' },
  { id: 'head-with-body', scenario: AM_RF, step: 'head', fault: 'response-trailing' },
  { id: 'headers-reordered', scenario: AM_RW, expect: 'by-design', why: ORDER },
  { id: 'extra-header', scenario: AM_RW, step: 'get-missing', component: 'headers.x-powered-by', rule: 'headers' },
  { id: 'content-type-no-charset', scenario: AM_RW, step: 'get-missing', component: 'headers.content-type', rule: 'headers' },
  { id: 'content-length-off-by-one', scenario: AM_RW, step: 'get-missing', fault: 'response-incomplete' },
  { id: 'brotli-unsupported', scenario: AM_RF, step: 'put-brotli', component: 'status', rule: 'bytes' },
  { id: 'envelope-echoed', scenario: AM_RW, step: 'get-missing', component: 'headers.x-devryan-harness-seq', rule: 'headers' },
  { id: 'duplicate-key-first-wins', scenario: AM_RF, step: 'put-duplicate-keys', component: 'body', rule: 'bytes' },
  { id: 'never-not-modified', scenario: AM_RF, step: 'get-if-none-match', component: 'status', rule: 'bytes' },
  { id: 'tickets-at-body-end', scenario: AM_RW, expect: 'by-design', why: AM_ORDER },
  { id: 'compressed-ticket-at-body-end', scenario: AM_RW, expect: 'by-design', why: AM_ORDER },
  { id: 'accept-order', scenario: AM_RW, expect: 'by-design', why: AM_ORDER },
  { id: 'gzip-first-member-only', scenario: AM_RF, expect: 'by-design', why: 'no form of this group sends a gzip body of two members (the first two groups\' rows judge the shared inflater)' },
].map((plant) => ({ expect: 'caught', ...plant })));

const TH_RD = TH.READS.id;
const TH_VA = TH.VALIDATION.id;
const TH_VL = TH.VALUES.id;
const TH_FS = TH.FILE_STATES.id;
const TH_LR = TH.LEGACY_ROOT.id;
const TH_RF = TH.REQUEST_FORMS.id;
const TH_NO_WRITES = 'the group writes nothing: its ticket is given back as the exchange starts, so no row judges the order of writes';
/** The fifth group's plants (BH14): its own (src/plant.rs of devryan-route-themes) and the shared path's 14. */
export const THEMES_PLANTS = Object.freeze([
  { id: 'case-sensitive-route', scenario: TH_RF, step: 'get-other-case', component: 'status', rule: 'bytes' },
  { id: 'legacy-ignored', scenario: TH_LR, step: 'get-legacy-folder', component: 'body', rule: 'bytes' },
  { id: 'legacy-dangling-taken', scenario: TH_LR, step: 'get-dangling-legacy', component: 'body', rule: 'bytes' },
  { id: 'trim-ascii-only', scenario: TH_VA, step: 'get-validated', component: 'body', rule: 'bytes' },
  { id: 'variant-any-case', scenario: TH_VA, step: 'get-validated', component: 'body', rule: 'bytes' },
  { id: 'line-number-optional', scenario: TH_VA, step: 'get-validated', component: 'body', rule: 'bytes' },
  { id: 'blank-color-accepted', scenario: TH_VA, step: 'get-validated', component: 'body', rule: 'bytes' },
  { id: 'id-untrimmed', scenario: TH_VA, step: 'get-validated', component: 'body', rule: 'bytes' },
  { id: 'name-untrimmed', scenario: TH_VA, step: 'get-validated', component: 'body', rule: 'bytes' },
  { id: 'tags-unfiltered', scenario: TH_VA, step: 'get-validated', component: 'body', rule: 'bytes' },
  { id: 'no-description-default', scenario: TH_VA, step: 'get-validated', component: 'body', rule: 'bytes' },
  { id: 'version-trimmed', scenario: TH_VA, step: 'get-validated', component: 'body', rule: 'bytes' },
  { id: 'version-default-10', scenario: TH_VA, step: 'get-validated', component: 'body', rule: 'bytes' },
  { id: 'metadata-keys-appended', scenario: TH_VA, step: 'get-validated', component: 'body', rule: 'bytes' },
  { id: 'duplicate-untrimmed', scenario: TH_RD, step: 'get-duplicates', component: 'body', rule: 'bytes' },
  { id: 'metadata-moved-last', scenario: TH_RD, step: 'get-one', component: 'body', rule: 'bytes' },
  { id: 'links-followed', scenario: TH_FS, step: 'get-links', component: 'body', rule: 'bytes' },
  { id: 'order-case-insensitive', scenario: TH_RD, step: 'get-ordered', component: 'body', rule: 'bytes' },
  { id: 'order-unsorted', scenario: TH_RD, step: 'get-ordered', component: 'body', rule: 'bytes' },
  { id: 'extension-case-sensitive', scenario: TH_RD, step: 'get-ordered', component: 'body', rule: 'bytes' },
  { id: 'limit-off-by-one', scenario: TH_FS, step: 'get-limit', component: 'body', rule: 'bytes' },
  { id: 'limit-ignored', scenario: TH_FS, step: 'get-limit', component: 'body', rule: 'bytes' },
  { id: 'bom-stripped', scenario: TH_VL, step: 'get-refused', component: 'body', rule: 'bytes' },
  { id: 'missing-folder-fails', scenario: TH_RD, step: 'get-no-folder', component: 'status', rule: 'bytes' },
  { id: 'unreadable-fails', scenario: TH_FS, step: 'get-unreadable-file', component: 'status', rule: 'bytes' },
  { id: 'duplicate-last-wins', scenario: TH_RD, step: 'get-duplicates', component: 'body', rule: 'bytes' },
  { id: 'bare-list', scenario: TH_RD, step: 'get-one', component: 'body', rule: 'bytes' },
  // The shared path's 14.
  { id: 'etag-dropped', scenario: TH_RD, step: 'get-no-folder', component: 'headers.etag', rule: 'headers' },
  { id: 'head-with-body', scenario: TH_RF, step: 'head', fault: 'response-trailing' },
  { id: 'headers-reordered', scenario: TH_RD, expect: 'by-design', why: ORDER },
  { id: 'extra-header', scenario: TH_RD, step: 'get-no-folder', component: 'headers.x-powered-by', rule: 'headers' },
  { id: 'content-type-no-charset', scenario: TH_RD, step: 'get-no-folder', component: 'headers.content-type', rule: 'headers' },
  { id: 'content-length-off-by-one', scenario: TH_RD, step: 'get-no-folder', fault: 'response-incomplete' },
  { id: 'brotli-unsupported', scenario: TH_RF, expect: 'by-design', why: 'no body is decoded on this path (no shared parser takes it and the route reads none), so no form of this group sends a compressed body (the first two groups\' rows judge the shared inflater)' },
  { id: 'envelope-echoed', scenario: TH_RD, step: 'get-no-folder', component: 'headers.x-devryan-harness-seq', rule: 'headers' },
  { id: 'duplicate-key-first-wins', scenario: TH_VL, step: 'get-keys', component: 'body', rule: 'bytes' },
  { id: 'never-not-modified', scenario: TH_RF, step: 'get-if-none-match', component: 'status', rule: 'bytes' },
  { id: 'tickets-at-body-end', scenario: TH_RD, expect: 'by-design', why: TH_NO_WRITES },
  { id: 'compressed-ticket-at-body-end', scenario: TH_RD, expect: 'by-design', why: TH_NO_WRITES },
  { id: 'accept-order', scenario: TH_RD, expect: 'by-design', why: TH_NO_WRITES },
  { id: 'gzip-first-member-only', scenario: TH_RF, expect: 'by-design', why: 'no form of this group sends a gzip body (the first two groups\' rows judge the shared inflater)' },
].map((plant) => ({ expect: 'caught', ...plant })));

const IA_MS = IA.MESSAGES.id;
const IA_SO = IA.SOURCES.id;
const IA_RF = IA.REQUEST_FORMS.id;
const IA_NO_WRITES = 'the image-assets group writes nothing and releases its place in the order of writes at once, so no row of it judges the order of writes; the first two groups\' write-order rows judge it';
/** The sixth group's plants (BH15): its own (src/plant.rs of devryan-route-image-assets) and the shared path's 14. */
export const IMAGE_ASSETS_PLANTS = Object.freeze([
  { id: 'case-sensitive-route', scenario: IA_RF, step: 'letter-case', component: 'status', rule: 'bytes' },
  { id: 'route-limit-shared', scenario: IA_RF, expect: 'by-design', why: 'only a body over the route\'s 64 KiB and under the shared 50 MiB shows the limit, and the reference refuses it through Express\'s finalhandler, whose page prints the error\'s stack (composition text no candidate is held to), so no scenario sends one (the named limit of BH15); the row body-at-route-limit judges that a body at the limit is read, and the crate\'s unit tests hold the limit' },
  { id: 'ids-untrimmed', scenario: IA_MS, step: 'ids-trimmed', component: 'status', rule: 'bytes' },
  { id: 'max-sources-off-by-one', scenario: IA_MS, step: 'sources-thirteen', component: 'status', rule: 'bytes' },
  { id: 'blank-source-accepted', scenario: IA_MS, step: 'source-blank', component: 'status', rule: 'bytes' },
  { id: 'web-operation-skipped', scenario: IA_MS, step: 'sources-twelve', component: 'scripted', rule: 'scripted' },
  { id: 'auth-header-dropped', scenario: IA_MS, step: 'sources-twelve', component: 'scripted', rule: 'scripted' },
  { id: 'message-page-skipped', scenario: IA_MS, step: 'sources-twelve', component: 'scripted', rule: 'scripted' },
  { id: 'route-patterns-ignored', scenario: IA_MS, step: 'message-id-not-msg', component: 'status', rule: 'bytes' },
  { id: 'deny-diagnostic-dropped', scenario: IA_MS, step: 'message-id-not-msg', component: 'events', rule: 'effects' },
  { id: 'not-found-throws', scenario: IA_MS, expect: 'by-design', why: 'the route asks sessions.message with allowNotFound, so a missing record is null; without it the client throws its not-found error, whose statusCode 404 the route\'s catch also turns into null (runtime.js:237-244): the same 404 Message not found either way' },
  { id: 'client-errors-are-502', scenario: IA_MS, step: 'message-host-500', component: 'status', rule: 'bytes' },
  { id: 'role-unchecked', scenario: IA_MS, step: 'user-message', component: 'status', rule: 'bytes' },
  { id: 'completed-zero-accepted', scenario: IA_MS, step: 'completed-zero', component: 'status', rule: 'bytes' },
  { id: 'incomplete-status-400', scenario: IA_MS, step: 'incomplete', component: 'status', rule: 'bytes' },
  { id: 'unfinished-tool-accepted', scenario: IA_SO, step: 'temporary', component: 'body', rule: 'bytes' },
  { id: 'mime-case-sensitive', scenario: IA_SO, step: 'temporary', component: 'body', rule: 'bytes' },
  { id: 'text-wins-over-tool', scenario: IA_SO, step: 'temporary', component: 'body', rule: 'bytes' },
  { id: 'canonical-prepared', scenario: IA_SO, step: 'absolute', component: 'body', rule: 'bytes' },
  { id: 'traversal-ignored', scenario: IA_SO, step: 'paths', component: 'body', rule: 'bytes' },
  { id: 'remote-check-case-sensitive', scenario: IA_SO, step: 'paths', component: 'body', rule: 'bytes' },
  { id: 'dot-dot-name-inside', scenario: IA_SO, step: 'paths', component: 'body', rule: 'bytes' },
  { id: 'temporary-for-text', scenario: IA_SO, step: 'temporary', component: 'body', rule: 'bytes' },
  { id: 'link-escape-ignored', scenario: IA_SO, step: 'refused', component: 'body', rule: 'bytes' },
  { id: 'extension-case-sensitive', scenario: IA_SO, step: 'ready', component: 'body', rule: 'bytes' },
  { id: 'size-limit-inclusive', scenario: IA_SO, step: 'ready', component: 'body', rule: 'bytes' },
  { id: 'mismatch-accepted', scenario: IA_SO, step: 'refused', component: 'body', rule: 'bytes' },
  { id: 'directory-lexical', scenario: IA_SO, step: 'linked-workspace', component: 'body', rule: 'bytes' },
  { id: 'token-dashes-kept', scenario: IA_SO, step: 'temporary', component: 'body', rule: 'bytes' },
  { id: 'filename-from-source', scenario: IA_SO, step: 'ready', component: 'body', rule: 'bytes' },
  // The shared path's 14.
  { id: 'etag-dropped', scenario: IA_MS, step: 'no-message-id', component: 'headers.etag', rule: 'headers' },
  { id: 'head-with-body', scenario: IA_RF, expect: 'by-design', why: 'the route takes POST only: a HEAD is a tail exchange no candidate is sent, so no row of this group judges a HEAD answer (the first groups\' rows judge it)' },
  { id: 'headers-reordered', scenario: IA_MS, expect: 'by-design', why: ORDER },
  { id: 'extra-header', scenario: IA_MS, step: 'no-message-id', component: 'headers.x-powered-by', rule: 'headers' },
  { id: 'content-type-no-charset', scenario: IA_MS, step: 'no-message-id', component: 'headers.content-type', rule: 'headers' },
  { id: 'content-length-off-by-one', scenario: IA_MS, step: 'no-message-id', fault: 'response-incomplete' },
  { id: 'brotli-unsupported', scenario: IA_RF, step: 'encoding-br', component: 'status', rule: 'bytes' },
  { id: 'envelope-echoed', scenario: IA_MS, step: 'no-message-id', component: 'headers.x-devryan-harness-seq', rule: 'headers' },
  { id: 'duplicate-key-first-wins', scenario: IA_RF, expect: 'by-design', why: 'the switch lives in the shared path\'s JSON readers; this group reads a JSON body with the ledger\'s JSON.parse (devryan-js-layer, through devryan-route-plans\'s reader), which the switch does not reach; the row json-duplicate-key judges that parser\'s last-wins' },
  { id: 'never-not-modified', scenario: IA_RF, expect: 'by-design', why: 'the route answers POST only and a POST is never answered 304, so no row expects one' },
  { id: 'tickets-at-body-end', scenario: IA_MS, expect: 'by-design', why: IA_NO_WRITES },
  { id: 'compressed-ticket-at-body-end', scenario: IA_MS, expect: 'by-design', why: IA_NO_WRITES },
  { id: 'accept-order', scenario: IA_MS, expect: 'by-design', why: IA_NO_WRITES },
  { id: 'gzip-first-member-only', scenario: IA_RF, expect: 'by-design', why: 'no form of this group sends a gzip body of two members (the first two groups\' rows judge the shared inflater)' },
].map((plant) => ({ expect: 'caught', ...plant })));

// The pwa-static group (BH16): the manifest, the settings read, the static files.
const PS_MS = PS.MANIFEST_READS.id;
const PS_SS = PS.STORED_SETTINGS.id;
const PS_PR = PS.PROJECTS.id;
const PS_ST = PS.STATIC_FILES.id;
const PS_ND = PS.NO_DIST.id;
const PS_RQ = PS.REQUEST_FORMS.id;
const PS_STALE = PS.BROKEN.find((scenario) => scenario.id === 'pwa-static.stale-temporary').id;
const PS_ICON = PS.BROKEN.find((scenario) => scenario.id === 'pwa-static.icon-manifest-invalid').id;
const PS_ONE_AT_A_TIME = 'every scenario of this group sends one request at a time, so a request\'s place in the order of writes is never contended (the first groups\' rows judge the shared ordering)';
const PS_SETTINGS = 'tree.settings.json.bytes';
export const PWA_STATIC_PLANTS = Object.freeze([
  { id: 'name-white-space-kept', scenario: PS_MS, step: 'pwa-name', component: 'body', rule: 'bytes' },
  { id: 'path-arrays-kept', scenario: PS_SS, step: 'migrate', component: PS_SETTINGS, rule: 'bytes' },
  { id: 'project-configs-not-merged', scenario: PS_PR, step: 'migrate', component: `tree.projects/${PS.projectId('/usr/bin')}.json.bytes`, rule: 'bytes' },
  { id: 'legacy-ids-kept', scenario: PS_PR, step: 'migrate', component: PS_SETTINGS, rule: 'bytes' },
  { id: 'orphans-every-read', scenario: PS_PR, expect: 'by-design', why: 'the orphan configs the first read leaves are the ones no project matches, and no scenario changes the projects between two reads of one process, so a second recovery finds nothing to move: running it again changes no file and no answer' },
  { id: 'sweep-skipped', scenario: PS_STALE, step: 'read', component: 'tree.settings.json.tmp-1-1-old', rule: 'inode' },
  { id: 'migrations-skipped', scenario: PS_SS, step: 'migrate', component: PS_SETTINGS, rule: 'bytes' },
  { id: 'settings-not-written', scenario: PS_SS, step: 'migrate', component: PS_SETTINGS, rule: 'bytes' },
  { id: 'icon-version-ignored', scenario: PS_ICON, step: 'read', component: 'body', rule: 'bytes' },
  { id: 'icon-image-kept', scenario: PS_PR, step: 'migrate', component: PS_SETTINGS, rule: 'bytes' },
  { id: 'type-case-sensitive', scenario: PS_ST, step: 'upper-extension', component: 'headers.content-type', rule: 'headers' },
  { id: 'text-without-charset', scenario: PS_ST, step: 'root', component: 'headers.content-type', rule: 'headers' },
  { id: 'dotfiles-served', scenario: PS_ST, step: 'dotfile', component: 'body', rule: 'bytes' },
  { id: 'static-path-undecoded', scenario: PS_ST, step: 'space', component: 'body', rule: 'bytes' },
  { id: 'assets-not-immutable', scenario: PS_ST, step: 'asset-js', component: 'headers.cache-control', rule: 'headers' },
  { id: 'service-worker-cached', scenario: PS_ST, step: 'sw', component: 'headers.cache-control', rule: 'headers' },
  { id: 'fallback-cache-dropped', scenario: PS_ST, step: 'deep-link', component: 'headers.cache-control', rule: 'headers' },
  { id: 'redirect-query-dropped', scenario: PS_ST, step: 'docs-redirect-query', component: 'headers.location', rule: 'headers' },
  { id: 'ranges-ignored', scenario: PS_ST, step: 'range-start', component: 'status', rule: 'bytes' },
  { id: 'multiple-ranges-first', scenario: PS_ST, step: 'range-multiple', component: 'status', rule: 'bytes' },
  { id: 'if-range-ignored', scenario: PS_ST, step: 'if-range-stale', component: 'status', rule: 'bytes' },
  { id: 'if-match-ignored', scenario: PS_ST, step: 'if-match-fails', component: 'status', rule: 'bytes' },
  { id: 'not-modified-keeps-type', scenario: PS_ST, step: 'if-none-match-fresh', component: 'headers.content-type', rule: 'headers' },
  { id: 'etag-strong', scenario: PS_ST, step: 'root', component: 'headers.etag', rule: 'etag' },
  { id: 'unsatisfiable-full', scenario: PS_ST, step: 'range-unsatisfiable', component: 'status', rule: 'bytes' },
  { id: 'final-page-without-stack', scenario: PS_ST, step: 'if-match-fails', component: 'body', rule: 'bytes' },
  { id: 'manifest-case-sensitive', scenario: PS_RQ, step: 'manifest-letter-case', component: 'body', rule: 'bytes' },
  { id: 'manifest-strict-slash', scenario: PS_RQ, step: 'manifest-trailing-slash', component: 'body', rule: 'bytes' },
  { id: 'query-array-last', scenario: PS_MS, step: 'name-array', component: 'body', rule: 'bytes' },
  { id: 'orientation-unmapped', scenario: PS_MS, step: 'app-name-portrait', component: 'body', rule: 'bytes' },
  { id: 'short-name-uncut', scenario: PS_MS, step: 'name-long', component: 'body', rule: 'bytes' },
  { id: 'title-uncut', scenario: PS_MS, step: 'fresh', component: 'body', rule: 'bytes' },
  { id: 'session-url-unencoded', scenario: PS_MS, step: 'pwa-name', component: 'body', rule: 'bytes' },
  { id: 'four-shortcuts', scenario: PS_MS, step: 'fresh', component: 'body', rule: 'bytes' },
  { id: 'manifest-cacheable', scenario: PS_MS, step: 'fresh', component: 'headers.cache-control', rule: 'headers' },
  { id: 'shortcut-cache-off', scenario: PS_MS, step: 'dir-global', component: 'scripted', rule: 'scripted' },
  { id: 'global-fallback-skipped', scenario: PS_MS, step: 'header-dir', component: 'scripted', rule: 'scripted' },
  { id: 'list-status-throws', scenario: PS_MS, step: 'query-dir-array', component: 'scripted', rule: 'scripted' },
  { id: 'directory-header-ignored', scenario: PS_MS, step: 'pwa-name', component: 'scripted', rule: 'scripted' },
  { id: 'home-tilde-unexpanded', scenario: PS_MS, step: 'pwa-name', component: 'scripted', rule: 'scripted' },
  { id: 'list-directory-dropped', scenario: PS_MS, step: 'fresh', component: 'scripted', rule: 'scripted' },
  { id: 'truncation-diagnostic-dropped', scenario: PS_MS, step: 'list-truncated', component: 'events', rule: 'effects' },
  { id: 'no-dist-200', scenario: PS_ND, step: 'root', component: 'status', rule: 'bytes' },
  // The shared path's 14.
  { id: 'etag-dropped', scenario: PS_MS, step: 'fresh', component: 'headers.etag', rule: 'headers' },
  { id: 'head-with-body', scenario: PS_MS, step: 'head', fault: 'response-trailing' },
  { id: 'headers-reordered', scenario: PS_MS, expect: 'by-design', why: ORDER },
  { id: 'extra-header', scenario: PS_MS, step: 'fresh', component: 'headers.x-powered-by', rule: 'headers' },
  { id: 'content-type-no-charset', scenario: PS_MS, step: 'fresh', component: 'headers.content-type', rule: 'headers' },
  { id: 'content-length-off-by-one', scenario: PS_MS, step: 'fresh', fault: 'response-incomplete' },
  { id: 'brotli-unsupported', scenario: PS_RQ, expect: 'by-design', why: 'the group\'s routes take GET and HEAD only and read no body: no exchange a candidate is sent carries a compressed body (the first groups\' rows judge the shared inflater)' },
  { id: 'envelope-echoed', scenario: PS_MS, step: 'fresh', component: 'headers.x-devryan-harness-seq', rule: 'headers' },
  { id: 'duplicate-key-first-wins', scenario: PS_RQ, expect: 'by-design', why: 'the group reads no JSON body (its routes take GET and HEAD only), so the shared JSON readers never run for it' },
  { id: 'never-not-modified', scenario: PS_RQ, step: 'manifest-fresh', component: 'status', rule: 'bytes' },
  { id: 'tickets-at-body-end', scenario: PS_MS, expect: 'by-design', why: PS_ONE_AT_A_TIME },
  { id: 'compressed-ticket-at-body-end', scenario: PS_MS, expect: 'by-design', why: PS_ONE_AT_A_TIME },
  { id: 'accept-order', scenario: PS_MS, expect: 'by-design', why: PS_ONE_AT_A_TIME },
  { id: 'gzip-first-member-only', scenario: PS_RQ, expect: 'by-design', why: 'no exchange of this group a candidate is sent carries a body (the first groups\' rows judge the shared inflater)' },
].map((plant) => ({ expect: 'caught', ...plant })));

// BH17: the project-icons group's crate (devryan-route-project-icons) and the shared path's 14.
const PI_R = PI.READS.id;
const PI_W = PI.WRITES.id;
const PI_D = PI.DISCOVER.id;
const PI_RB = PI.ROLLBACK.id;
const PI_RF = PI.REQUEST_FORMS.id;
const PI_SYN = PI.BROKEN.find((scenario) => scenario.id === 'project-icons.manifest-syntax').id;
/** A file of the icons folder as the comparer names its components. */
const PI_FILE = (projectPath, extension) => `tree.project-icons/${PI.iconBase(PI.projectId(projectPath))}.${extension}`;
const PI_MANIFEST = 'tree.project-icons/manifest.json.bytes';
const PI_TWO_AT_ONCE = 'one step only sends two requests at once (writes/read-beside-delete: a read of one project beside a delete of another, whose answers and files are the same in either order), and no other request of the group is ever contended';
export const PROJECT_ICONS_PLANTS = Object.freeze([
  { id: 'routes-case-sensitive', scenario: PI_RF, step: 'get-letter-case', component: 'status', rule: 'bytes' },
  { id: 'strict-trailing-slash', scenario: PI_RF, step: 'get-trailing-slash', component: 'status', rule: 'bytes' },
  { id: 'param-undecoded', scenario: PI_RF, step: 'get-param-encoded', component: 'status', rule: 'bytes' },
  { id: 'id-untrimmed', scenario: PI_R, step: 'spaced-id', component: 'status', rule: 'bytes' },
  { id: 'error-message-generic', scenario: PI_SYN, step: 'put-truncated', component: 'body', rule: 'bytes' },
  { id: 'metadata-mime-ignored', scenario: PI_R, step: 'jpg-meta', component: 'body', rule: 'bytes' },
  { id: 'extension-mime-ignored', scenario: PI_R, step: 'by-extension', component: 'headers.content-type', rule: 'headers' },
  { id: 'svg-without-charset', scenario: PI_R, step: 'svg', component: 'headers.content-type', rule: 'headers' },
  { id: 'icon-cache-mutable', scenario: PI_R, step: 'png', component: 'headers.cache-control', rule: 'headers' },
  { id: 'read-error-skipped', scenario: PI_R, step: 'eisdir', component: 'status', rule: 'bytes' },
  { id: 'theme-array-last', scenario: PI_R, step: 'svg-theme-array', component: 'body', rule: 'bytes' },
  { id: 'theme-unnormalized', scenario: PI_R, step: 'svg-dark-spelt', component: 'body', rule: 'bytes' },
  { id: 'color-without-theme-ignored', scenario: PI_R, step: 'svg-color-3', component: 'body', rule: 'bytes' },
  { id: 'color-untrimmed', scenario: PI_R, step: 'svg-color-4', component: 'body', rule: 'bytes' },
  { id: 'color-five-digits', scenario: PI_R, step: 'svg-color-5', component: 'body', rule: 'bytes' },
  { id: 'svg-tag-case-sensitive', scenario: PI_R, step: 'markup-svg-case', component: 'body', rule: 'bytes' },
  { id: 'svg-word-boundary-dropped', scenario: PI_R, step: 'markup-svg-case', component: 'body', rule: 'bytes' },
  { id: 'style-before-tag', scenario: PI_R, step: 'svg-light', component: 'body', rule: 'bytes' },
  { id: 'svg-lossy-dropped', scenario: PI_R, step: 'markup-svg-bytes', component: 'body', rule: 'bytes' },
  { id: 'data-url-case-sensitive', scenario: PI_W, step: 'jpg-spelt', component: 'status', rule: 'bytes' },
  { id: 'data-url-untrimmed', scenario: PI_W, step: 'svg-replaces-png', component: 'status', rule: 'bytes' },
  { id: 'unicode-blanks-refused', scenario: PI_W, step: 'base64-unicode-blanks', component: 'status', rule: 'bytes' },
  { id: 'jpg-alias-dropped', scenario: PI_W, step: 'jpg-spelt', component: 'status', rule: 'bytes' },
  { id: 'webp-accepted', scenario: PI_W, step: 'webp', component: 'status', rule: 'bytes' },
  { id: 'base64-past-padding', scenario: PI_W, step: 'base64-padding-inside', component: `${PI_FILE('/usr/lib', 'png')}.bytes`, rule: 'bytes' },
  { id: 'empty-accepted', scenario: PI_W, step: 'empty', component: 'status', rule: 'bytes' },
  { id: 'size-limit-off-by-one', scenario: PI_W, step: 'at-limit', component: 'status', rule: 'bytes' },
  { id: 'backup-skipped', scenario: PI_RB, step: 'get-existing-after', component: 'status', rule: 'bytes' },
  { id: 'manifest-not-restored', scenario: PI_RB, step: 'put-first', component: PI_MANIFEST, rule: 'bytes' },
  { id: 'superseded-kept', scenario: PI_W, step: 'svg-replaces-png', component: PI_FILE('/usr/bin', 'png'), rule: 'inode' },
  { id: 'delete-manifest-kept', scenario: PI_W, step: 'delete', component: PI_MANIFEST, rule: 'bytes' },
  { id: 'delete-files-kept', scenario: PI_W, step: 'delete', component: PI_FILE('/usr/bin', 'jpg'), rule: 'inode' },
  { id: 'force-truthy', scenario: PI_D, step: 'custom-force-string', component: 'body', rule: 'bytes' },
  { id: 'custom-skip-ignored', scenario: PI_D, step: 'custom-skipped', component: 'body', rule: 'bytes' },
  { id: 'longest-path-first', scenario: PI_D, step: 'plain', component: 'body', rule: 'bytes' },
  { id: 'jpeg-accepted', scenario: PI_D, step: 'jpeg', component: 'status', rule: 'bytes' },
  { id: 'auto-source-as-custom', scenario: PI_D, step: 'plain', component: 'body', rule: 'bytes' },
  { id: 'discovered-path-dropped', scenario: PI_D, step: 'plain', component: 'body', rule: 'bytes' },
  { id: 'excluded-case-sensitive', scenario: PI_D, step: 'excluded', component: 'body', rule: 'bytes' },
  { id: 'hidden-skipped', scenario: PI_D, step: 'hidden', component: 'status', rule: 'bytes' },
  { id: 'links-followed', scenario: PI_D, step: 'link', component: 'body', rule: 'bytes' },
  { id: 'rank-slice-skipped', scenario: PI_D, step: 'ranked', component: 'status', rule: 'bytes' },
  { id: 'tie-by-code-units', scenario: PI_D, step: 'tie', component: 'body', rule: 'bytes' },
  { id: 'json-error-without-line', scenario: PI_SYN, step: 'put-unterminated-string', component: 'body', rule: 'bytes' },
  { id: 'json-error-whole-context', scenario: PI_SYN, step: 'put-bare-word-long', component: 'body', rule: 'bytes' },
  // The shared path's 14.
  { id: 'etag-dropped', scenario: PI_R, step: 'png', component: 'headers.etag', rule: 'headers' },
  { id: 'head-with-body', scenario: PI_R, step: 'png-head', fault: 'response-trailing' },
  { id: 'headers-reordered', scenario: PI_R, expect: 'by-design', why: ORDER },
  { id: 'extra-header', scenario: PI_R, step: 'png', component: 'headers.x-powered-by', rule: 'headers' },
  { id: 'content-type-no-charset', scenario: PI_R, step: 'svg', component: 'headers.content-type', rule: 'headers' },
  { id: 'content-length-off-by-one', scenario: PI_R, step: 'png', fault: 'response-incomplete' },
  { id: 'brotli-unsupported', scenario: PI_RF, step: 'put-br', component: 'status', rule: 'bytes' },
  { id: 'envelope-echoed', scenario: PI_R, step: 'png', component: 'headers.x-devryan-harness-seq', rule: 'headers' },
  { id: 'duplicate-key-first-wins', scenario: PI_RF, expect: 'by-design', why: 'the switch lives in the shared path\'s JSON readers; this group reads a JSON body with the ledger\'s JSON.parse (devryan-js-layer, through devryan-route-plans\'s reader), which the switch does not reach; the rows put-duplicate-key and discover-duplicate-key judge that parser\'s last-wins' },
  { id: 'never-not-modified', scenario: PI_RF, step: 'get-fresh', component: 'status', rule: 'bytes' },
  { id: 'tickets-at-body-end', scenario: PI_W, expect: 'by-design', why: PI_TWO_AT_ONCE },
  { id: 'compressed-ticket-at-body-end', scenario: PI_W, expect: 'by-design', why: PI_TWO_AT_ONCE },
  { id: 'accept-order', scenario: PI_W, expect: 'by-design', why: PI_TWO_AT_ONCE },
  { id: 'gzip-first-member-only', scenario: PI_RF, expect: 'by-design', why: 'the group\'s gzip bodies (request-forms put-gzip and discover-gzip) are single gzip members, as every client sends them (the first groups\' rows judge the shared inflater on several members)' },
].map((plant) => ({ expect: 'caught', ...plant })));

// ------------------------------------------------------------------ evidence (BH18)
const EV_P = EV.PROBE.id;
const EV_PR = EV.PROJECTS.id;
const EV_CF = EV.CONFIG.id;
const EV_CL = EV.CONFIG_LEGACY.id;
const EV_LI = EV.LISTING.id;
const EV_ST = EV.STARTUP.id;
const EV_DF = EV.DIFF.id;
const EV_CL2 = EV.CLEAR.id;
const EV_RF = EV.REQUEST_FORMS.id;
/** A plant no step of the group's scenarios reaches yet: escaping until the scenario named is added (BH18 report). */
const EV_ONE_AT_ONCE = 'no step of the group sends two requests at once (the candidate answers its requests one at a time, in ticket order)';
export const EVIDENCE_PLANTS = Object.freeze([
  { id: 'ev-blob-stdin-pipe', scenario: EV_P, step: 'get-diff-file', component: 'children', rule: 'effects' },
  { id: 'ev-clear-by-directory', scenario: EV_P, step: 'delete-project', component: 'body', rule: 'bytes' },
  { id: 'ev-config-mode-loose', scenario: EV_P, step: 'put-project', component: 'tree.home:.config', rule: 'inode' },
  { id: 'ev-error-code-dropped', scenario: EV_P, step: 'get-plain', component: 'body', rule: 'bytes' },
  { id: 'ev-lock-left-behind', scenario: EV_P, step: 'put-project', component: 'tree.home:.config', rule: 'inode' },
  { id: 'ev-metadata-before-first', scenario: EV_P, step: 'get-diff-file', component: 'children', rule: 'effects' },
  { id: 'ev-numeric-code-as-string', scenario: EV_P, step: 'get-plain', component: 'body', rule: 'bytes' },
  { id: 'ev-project-cache-skipped', scenario: EV_P, step: 'put-project', component: 'children', rule: 'effects' },
  { id: 'ev-public-project-directory', scenario: EV_P, step: 'get-turns', component: 'body', rule: 'bytes' },
  { id: 'ev-refs-kept', scenario: EV_P, step: 'delete-project', component: 'children', rule: 'effects' },
  { id: 'ev-renames-not-found', scenario: EV_P, step: 'get-diff', component: 'children', rule: 'effects' },
  { id: 'ev-binary-counts-zero', scenario: EV_DF, step: 'summary', component: 'body', rule: 'bytes' },
  { id: 'ev-binary-patched', scenario: EV_DF, step: 'file-binary', component: 'body', rule: 'bytes' },
  { id: 'ev-body-directory-ignored', scenario: EV_PR, step: 'get-body', component: 'body', rule: 'bytes' },
  { id: 'ev-case-sensitive-route', scenario: EV_RF, step: 'get-letter-case-api', component: 'status', rule: 'bytes' },
  { id: 'ev-strict-trailing-slash', scenario: EV_RF, step: 'get-trailing-slash', component: 'status', rule: 'bytes' },
  { id: 'ev-param-undecoded', scenario: EV_RF, step: 'turns-param-encoded', component: 'body', rule: 'bytes' },
  { id: 'ev-common-dir-untrimmed', scenario: EV_PR, step: 'get-bare', component: 'body', rule: 'bytes' },
  { id: 'ev-created-at-strings-nan', scenario: EV_LI, step: 'turns', component: 'body', rule: 'bytes' },
  { id: 'ev-cron-loop-unlimited', scenario: EV_CF, step: 'put-tasks', component: 'tree.home:.config/devryan/projects/', rule: 'bytes' },
  { id: 'ev-cron-month-length-unchecked', scenario: EV_P, expect: 'by-design', why: "a day its single month lacks (0 0 31 4 *) fails cron-parser's next-date search anyway (loop limit exceeded), so the task is left out either way; only the error's text differs, and the PUT never shows it (the row evidence.config/put-tasks holds the expression)" },
  { id: 'ev-cron-names-case-sensitive', scenario: EV_CF, step: 'put-tasks', component: 'tree.home:.config/devryan/projects/', rule: 'bytes' },
  { id: 'ev-cron-seconds-refused', scenario: EV_CF, step: 'put-tasks', component: 'tree.home:.config/devryan/projects/', rule: 'bytes' },
  { id: 'ev-cron-split-on-space-only', scenario: EV_CF, step: 'put-tasks', component: 'tree.home:.config/devryan/projects/', rule: 'bytes' },
  { id: 'ev-cron-unchecked', scenario: EV_CF, step: 'put-tasks', component: 'tree.home:.config/devryan/projects/', rule: 'bytes' },
  { id: 'ev-cron-weekday-seven-kept', scenario: EV_CF, step: 'put-tasks', component: 'tree.home:.config/devryan/projects/', rule: 'bytes' },
  { id: 'ev-duplicate-id-moves-last', scenario: EV_LI, step: 'turns', component: 'body', rule: 'bytes' },
  { id: 'ev-enabled-truthy', scenario: EV_PR, step: 'put-enabled-truthy', component: 'body', rule: 'bytes' },
  { id: 'ev-gap-reason-dropped', scenario: EV_DF, step: 'gap', component: 'body', rule: 'bytes' },
  { id: 'ev-git-stderr-untrimmed', scenario: EV_DF, step: 'bad-commit', component: 'body', rule: 'bytes' },
  { id: 'ev-grouped-by-directory', scenario: EV_ST, step: 'turns', component: 'body', rule: 'bytes' },
  { id: 'ev-hour-twenty-four', scenario: EV_CF, step: 'put-tasks', component: 'tree.home:.config/devryan/projects/', rule: 'bytes' },
  { id: 'ev-leap-centuries-refused', scenario: EV_CF, step: 'put-tasks', component: 'tree.home:.config/devryan/projects/', rule: 'bytes' },
  { id: 'ev-legacy-config-ignored', scenario: EV_CL, step: 'get-legacy', component: 'body', rule: 'bytes' },
  { id: 'ev-linked-records-read', scenario: EV_LI, step: 'turns', component: 'body', rule: 'bytes' },
  { id: 'ev-lock-owner-always-alive', scenario: EV_CF, step: 'put-lock-dead', component: 'status', rule: 'bytes' },
  { id: 'ev-old-path-dropped', scenario: EV_DF, step: 'file-renamed', component: 'body', rule: 'bytes' },
  { id: 'ev-rename-old-path-dropped', scenario: EV_DF, step: 'summary', component: 'body', rule: 'bytes' },
  { id: 'ev-patch-limit-inclusive', scenario: EV_DF, step: 'file-size-at-limit', component: 'body', rule: 'bytes' },
  { id: 'ev-primary-not-cached', scenario: EV_PR, step: 'get-repository', component: 'children', rule: 'effects' },
  { id: 'ev-prune-skipped', scenario: EV_ST, step: 'turns', component: 'body', rule: 'bytes' },
  { id: 'ev-quarantine-skipped', scenario: EV_LI, step: 'turns', component: 'tree.harness/evidence/records/quarantine', rule: 'inode' },
  { id: 'ev-records-by-code-units', scenario: EV_LI, step: 'turns', component: 'body', rule: 'bytes' },
  { id: 'ev-ref-prefix-unchecked', scenario: EV_CL2, step: 'clear', component: 'children', rule: 'effects' },
  { id: 'ev-ref-trimmed-arg', scenario: EV_CL2, step: 'clear', component: 'children', rule: 'effects' },
  { id: 'ev-retention-inclusive', scenario: EV_P, expect: 'by-design', why: "a record exactly seven days old at the start needs the start's Date.now() to the millisecond, which no fixture can know; the records a day either side of the cutoff are the rows of evidence.startup" },
  { id: 'ev-sha256-uppercase', scenario: EV_DF, step: 'file-binary', component: 'body', rule: 'bytes' },
  { id: 'ev-sort-unstable-ties', scenario: EV_LI, step: 'turns', component: 'body', rule: 'bytes' },
  { id: 'ev-spawn-error-without-file', scenario: EV_PR, step: 'get-missing', component: 'body', rule: 'bytes' },
  { id: 'ev-status-always-500', scenario: EV_PR, step: 'get-none', component: 'status', rule: 'bytes' },
  { id: 'ev-status-unchecked', scenario: EV_LI, step: 'turns', component: 'body', rule: 'bytes' },
  { id: 'ev-tasks-dropped', scenario: EV_CF, step: 'put-tasks', component: 'tree.home:.config/devryan/projects/', rule: 'bytes' },
  { id: 'ev-turn-limit-off-by-one', scenario: EV_ST, step: 'turns', component: 'body', rule: 'bytes' },
  { id: 'ev-unsafe-key-ignored', scenario: EV_CL2, step: 'clear', component: 'status', rule: 'bytes' },
  { id: 'ev-user-message-ignored', scenario: EV_LI, step: 'turns-message', component: 'body', rule: 'bytes' },
  { id: 'ev-zone-case-sensitive', scenario: EV_CF, step: 'put-tasks', component: 'tree.home:.config/devryan/projects/', rule: 'bytes' },
  { id: 'ev-zone-offset-colon-required', scenario: EV_CF, step: 'put-tasks', component: 'tree.home:.config/devryan/projects/', rule: 'bytes' },
  { id: 'json-error-without-line', scenario: EV_CF, step: 'get-unterminated', component: 'body', rule: 'bytes' },
  { id: 'json-error-whole-context', scenario: EV_CF, step: 'get-bare-word', component: 'body', rule: 'bytes' },
  { id: 'head-with-body', scenario: EV_RF, step: 'head-project', fault: 'response-trailing' },
  { id: 'brotli-unsupported', scenario: EV_RF, step: 'get-br', component: 'status', rule: 'bytes' },
  { id: 'never-not-modified', scenario: EV_RF, step: 'get-project-fresh', component: 'status', rule: 'bytes' },
  { id: 'ev-rev-parse-stdin-ended', scenario: EV_P, expect: 'by-design', why: 'the PATH shim sees a pipe either way: an ended pipe and one held open are both a pipe to `[ -p /dev/stdin ]`, and git rev-parse reads no stdin' },
  // The shared path's 14.
  { id: 'etag-dropped', scenario: EV_P, step: 'get-project', component: 'headers.etag', rule: 'headers' },
  { id: 'headers-reordered', scenario: EV_P, expect: 'by-design', why: ORDER },
  { id: 'extra-header', scenario: EV_P, step: 'get-project', component: 'headers.x-powered-by', rule: 'headers' },
  { id: 'content-type-no-charset', scenario: EV_P, step: 'get-project', component: 'headers.content-type', rule: 'headers' },
  { id: 'content-length-off-by-one', scenario: EV_P, step: 'get-project', fault: 'response-incomplete' },
  { id: 'envelope-echoed', scenario: EV_P, step: 'get-project', component: 'headers.x-devryan-harness-seq', rule: 'headers' },
  { id: 'duplicate-key-first-wins', scenario: EV_P, expect: 'by-design', why: 'the switch lives in the shared path\'s JSON readers; this group reads a JSON body with the ledger\'s JSON.parse (devryan-js-layer, through devryan-route-plans\'s reader), which the switch does not reach' },
  { id: 'tickets-at-body-end', scenario: EV_P, expect: 'by-design', why: EV_ONE_AT_ONCE },
  { id: 'compressed-ticket-at-body-end', scenario: EV_P, expect: 'by-design', why: EV_ONE_AT_ONCE },
  { id: 'accept-order', scenario: EV_P, expect: 'by-design', why: EV_ONE_AT_ONCE },
  { id: 'gzip-first-member-only', scenario: EV_P, expect: 'by-design', why: 'the group\'s scenarios send no gzip body of several members, as no client does (the first groups\' rows judge the shared inflater on several members)' },
].map((plant) => ({ expect: 'caught', ...plant })));

/** Each group's plant table. */
export const RUST_PLANTS_BY_GROUP = Object.freeze({ 'magic-prompts': RUST_PLANTS, 'session-folders': SESSION_FOLDERS_PLANTS, plans: PLANS_PLANTS, 'global-agents-md': AGENTS_MD_PLANTS, themes: THEMES_PLANTS, 'image-assets': IMAGE_ASSETS_PLANTS, 'pwa-static': PWA_STATIC_PLANTS, 'project-icons': PROJECT_ICONS_PLANTS, evidence: EVIDENCE_PLANTS });
for (const [group, table] of Object.entries(RUST_PLANTS_BY_GROUP)) if (new Set(table.map((plant) => plant.id)).size !== table.length) throw new Error(`rust plants: an id of ${group} is given twice`);

/** The rows a group's scenarios leave open, each with its one check (their waivers). */
export const expectedOpen = (scenarios) => new Map(scenarios.flatMap((scenario) => Object.entries(scenario.waivers ?? {}).filter(([, waiver]) => (waiver.checks ?? []).length === 1).map(([step, waiver]) => [`${scenario.id}/${step}`, waiver.checks[0]])));

// One planted candidate at a time: each closure run starts four processes (the machine's rule for heavy work).
const WORKERS = 1;

/** Whether a row is as the closure check expects it: passed, or open with exactly its one check. */
const rowMismatch = (row, open) => {
  const expected = open.get(row.id);
  const ok = expected ? row.outcome === 'inconclusive' && row.checks.length === 1 && row.checks[0] === expected : row.outcome === 'passed';
  return ok ? null : `ROW MISMATCH ${row.id}: ${row.outcome} (${row.checks.join(', ')}), expected ${expected ? `inconclusive (${expected})` : 'passed'}: ${row.reason}${row.differences.map((line) => `\n    ${line}`).join('')}`;
};

export async function main({ argv = process.argv.slice(2), log = (line) => process.stdout.write(`${line}\n`), error = (line) => process.stderr.write(`${line}\n`) } = {}) {
  const only = argv.find((arg) => arg.startsWith('--plant='))?.slice('--plant='.length).split(',').filter(Boolean) ?? null;
  const NAME = argv.find((arg) => arg.startsWith('--group='))?.slice('--group='.length) ?? 'magic-prompts';
  const unknown = argv.filter((arg) => !arg.startsWith('--plant=') && !arg.startsWith('--group=') && arg !== '--keep-artifacts');
  if (unknown.length) { error(`rust plants: unknown option ${unknown.join(' ')}\nusage: [--group=<name>] [--plant=<id>,...] [--keep-artifacts]`); return 64; }
  if (!Object.hasOwn(RUST_PLANTS_BY_GROUP, NAME)) { error(`rust plants: no plants for group ${NAME} (known: ${Object.keys(RUST_PLANTS_BY_GROUP).join(', ')})`); return 64; }
  const GROUP = GROUPS[NAME];
  const SCENARIOS = SCENARIOS_BY_GROUP[NAME];
  const open = expectedOpen(SCENARIOS);
  const plants = RUST_PLANTS_BY_GROUP[NAME].filter((plant) => !only || only.includes(plant.id));
  if (only && plants.length !== only.length) { error(`rust plants: no plant ${only.filter((id) => !plants.some((plant) => plant.id === id)).join(', ')}`); return 64; }
  let interrupted = null;
  let run;
  let unplanted;
  try {
    unplanted = rustCandidateCommand({ plants: true, group: NAME });
    run = createBackendRun({ owner: 'backend-conformance-rust-plants', keepArtifacts: argv.includes('--keep-artifacts'), onInterrupt: async (signal) => { interrupted = signal; log(`rust plants: interrupted by ${signal}; no summary is printed`); await interruptTeardown(); } });
  } catch (failure) {
    if (failure instanceof RunRefused) { error(`rust plants: ${failure.message}`); return 64; }
    throw failure;
  }
  const say = (line) => { if (!interrupted) log(line); };
  let mismatches = 0;
  const base = new Map();
  const scenarios = only ? SCENARIOS.filter((scenario) => plants.some((plant) => plant.scenario === scenario.id)) : SCENARIOS;
  for (const scenario of scenarios) {
    // The plants build with no plant switched on must pass like the plain build: what a plant changes is all it changes.
    const result = await runClosure({ run, scenario, name: NAME, group: GROUP, candidateCommand: unplanted, candidateLabel: 'rust-unplanted' });
    base.set(scenario.id, result);
    for (const row of result.rows) { const line = rowMismatch(row, open); if (line) { mismatches += 1; say(line); } }
    say(`rows ${scenario.id}: ${result.rows.length} rows (${result.rows.filter((row) => row.outcome === 'passed').length} passed) on the unplanted Rust candidate`);
  }
  const table = [];
  const queue = [...plants];
  await Promise.all(Array.from({ length: WORKERS }, async () => {
    for (let plant = queue.shift(); plant && !interrupted; plant = queue.shift()) {
      const scenario = SCENARIOS.find((item) => item.id === plant.scenario);
      const { recordings } = base.get(plant.scenario);
      let result;
      try {
        result = plantResult(plant, await runClosure({ run, scenario, name: NAME, group: GROUP, candidateCommand: [...unplanted, '--plant', plant.id], candidateLabel: `rust-planted-${plant.id}`, recordings: { reference: recordings.reference, second: recordings.second, js: recordings.js } }));
      } catch (failure) { result = { outcome: 'error', matches: false, by: String(failure?.message ?? failure).slice(0, 300), failedRows: 0, rules: '' }; }
      const asExpected = plant.expect === 'caught' ? result.matches : result.outcome === 'escaped';
      if (!asExpected) mismatches += 1;
      table.push({ plant, result, asExpected });
      say(`${asExpected ? '' : 'PLANT MISMATCH '}${result.outcome} ${plant.id} (expected ${plant.expect}${plant.step ? ` at ${plant.step}` : ''}): ${result.by ?? '-'}${plant.why ? ` | ${plant.why}` : ''} (${result.failedRows} failed rows; rules ${result.rules || 'none'})`);
    }
  }));
  if (interrupted) return 128;
  const exit = mismatches ? 1 : 0;
  const caught = table.filter((row) => row.plant.expect === 'caught');
  log(`rust plants: ${mismatches ? 'MISMATCH' : 'as expected'} (${[...base.values()].reduce((sum, { rows }) => sum + rows.length, 0)} rows; ${table.length} plants: ${caught.filter((row) => row.asExpected).length} of ${caught.length} caught by their named check, ${table.length - caught.length} escaping by design; ${mismatches} mismatches) exit ${exit}`);
  try { run.finish(exit === 0 ? 'passed' : 'failed'); } catch { /* finished */ }
  return exit;
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  process.exitCode = await main();
  process.exit();
}
