# Session change summaries

## Ownership and capture

The shared harness runtime owns cumulative session changes independently of
optional turn evidence and diagnostic journaling. Web/Electron
instantiate `createSessionChangeHost` with their own private data root, OpenCode
request/auth adapter and event publisher. The managed
`devryan-session-changes.mjs` plugin registers the initial user message and
sends exact session/call execution boundaries over the existing bearer-protected
loopback bridge. The host resolves the assistant message and verifies the
session directory before capture. The OpenCode watcher retains the SSE envelope directory through canonical ingestion
so exact receipts update the card live. Canonical completed/error tool events finish
pending captures even when a failed or cancelled command bypasses the after hook.
Before-capture receipts must settle within 30 seconds, before the plugin
transport timeout; a late snapshot is unavailable even if execution proceeds.

The change runtime itself runs in the native ledger process, `devryan-ledger`,
as its change service (`changes.*` on protocol 2; plan package X2d-4), with no
switch, no JavaScript runtime and no fallback. Each web host construction makes
one ledger process owner (`createNativeLedgerOwnerFor`) and gives it to both
the session mutation host and the session change host, so one child serves
both (shared fate, decision OD-1). A fatal failure of that child (a refused
binary, a failed handshake, three exits or failed starts in 10 minutes) is journaled
once (`ledger_native`, `fatal: true`) and every change call then fails with
`session_changes_unavailable` (503, decision OD-5), as every mutation call fails
with `mutation_runtime_unavailable`, until the server restarts. What moving into
the child changes (decision OD-8):

In a checkout, the ledger's Git runs `rev-parse`, `ls-files` and `check-ignore`.
The last two would start the repository's `core.fsmonitor`, so `ledgerProcessEnv`
applies the rule for commands that only read (`gitReadEnv`): no `core.fsmonitor`,
filter, hook, external diff or SSH command starts there, and a partial clone loads no
missing object from its remote (`session-changes-git.js` sets nothing for that itself: it
inherits the variable there, and a private ledger has no remote). The process, and so its Git, gets the
server's environment without its launch secrets (`withoutLaunchSecrets`,
`packages/shared-runtime/lib/launch-secret-names.js`). While the multi-user runtime is enabled it gets managed
Git's list and the ledger's own settings instead
(`packages/web/server/lib/harness/ledger-environment.js`).

- A pending capture is owned by the child's pid (`ownerPID`), not the server's.
  An exit of the child while the server lives fails the change calls in flight
  (cause `worker_exit`); the next call starts a new child, which opens the
  service again, and its first load marks every pending capture of the dead
  child `capture_interrupted`. Before X2d-4 only a server restart did that.
- An in-process web host restart (Electron's Startup Retry, the background
  runtime handoff fallback) is the same case: graceful shutdown closes the
  construction's owner (`closeSessionLedger`, both hosts' shares) after the
  change and execution hosts drained, so the first child has exited before the
  next construction starts its own, one child per data root, and that child's
  first load marks the first child's pending captures `capture_interrupted`, as
  the JavaScript runtime's second construction did. Left running, the first
  child's live pid would have kept them `capture_pending` for the server's life.
- The change lock (`locks/<h>.lock`) is held under the child's pid, so a dead
  child's lock is reclaimed under the cross-process rules.
- Liveness is judged by the pid alone, for a pending capture's `ownerPID` and
  for the change lock's `pid`. The child's pid changes at every child restart,
  so each restart opens a window in which an unrelated process reusing a dead
  child's pid keeps that child's captures `capture_pending` and its lock held
  until the lock wait times out. Pairing the pid with the process's start time
  changes the bytes of every pending record and lock (owner decision, X2d-4
  review S4; not changed).
- Git children the child started are not in a process group it ends, and a
  crash (a panic aborts at once) or a kill leaves them running, `collect`'s
  `git gc --prune=now` among them. The next child, started at the next call,
  reclaims the dead child's lock at once, so an orphaned `gc` can overlap its
  writes of loose objects. A server crash had the same exposure before X2d-4,
  but with a restart of seconds (X2d-4 review M3; documented, not changed).
- `DEVRYAN_CONFINED_RECEIPT_AUTHORITY` and the store's reader switches are read
  when the child starts, not per call.
- The runtime's observers (`onDiagnostic`, `onChange`, `previewOwned`,
  `restoreOwned`) are calls back to the server over the child's pipe; the
  runtime still awaits each, under the project's change lock for the first two.

Snapshots use a private bare Git repository and disposable private indexes under
`<data-root>/harness/session-changes/`. They enumerate tracked and non-ignored
untracked files, preserve raw bytes/modes/symlinks, and bypass clean filters.
A private nanosecond file-stat cache reuses unchanged raw objects; inode, device,
mode, size, modification and change times must all match. The optional stat cache uses at most 256 buckets of 64 KiB each. Path enumeration,
raw hashing and private-index updates stream in bounded batches. Cache loss causes
rehashing, and object collection invalidates the cache. They never write the user's index, object database, branch, HEAD or working files.
Git-backed capture includes dirty and staged starting states as the baseline.

Known native edit/write targets capture only their validated paths, including missing
targets; ancestor symlinks are rejected. Snapshots are observations, not ownership
receipts: even a single managed capture can include an external CLI writer. A
changed snapshot without an exact execution receipt contributes no owned files
and reports `unverified_tool_changes`. Empty observations produce no warning.

The shared tool classifier recognizes verified OpenCode and Claude-compatible
edit/write/patch aliases and Cursor native tools. Known read-only tools and
verified task/Council wrappers do not capture. Canonical file-tool execution
metadata supplies exact full before/after bodies or an actual unified patch;
input arguments, counts, synthesized turn patches, and arbitrary MCP tool names
cannot establish ownership. Cursor Edit execution `diffString` is preserved;
count-only Write/Delete results remain explicit capture limitations. Native task
receipts are extracted before activity-preview limits; verified managed
descendants supply their own receipts.

Overlapping windows never discard exact receipts or serialize tool execution.
Canonical directory, session, message and call identity deduplicates repeated
receipts. Matching receipts repair failed or overlapping observations; differing
actual edits for one call fail closed. Completion and restoration evidence can
strengthen an identical receipt; repeated or stale deliveries cannot downgrade it.
Missing hooks and conflicts are scoped to their call, so repairing one call
cannot clear another call’s gap. Unknown shell/MCP effects remain unresolved
unless trustworthy receipts exist. External agents require no configuration.
Canonical history reindexes older capture classifications once. A verified
read-only call removes only its matching obsolete observation and expected-call
row; it never synthesizes an empty mutation receipt or removes conflicting exact
edit evidence. Contradictory identities remain incomplete.

Cursor’s private `cursor-session-changes.js` channel stores full execution diffs
separately from bounded activity previews. Direct, one-shot-worker and
persistent-worker execution share the raw normalizer. Atomic per-session outbox
records replay in order until the harness acknowledges persistence. Nested
identity includes the real session, parent call and nested call; no navigable
session is synthesized. Task wrappers settle only after their execution stream
finishes, and observed mutating calls without receipts remain specific failures.
Read-only nested tools add no edits or capture gap. Unsupported deeper execution
marks a gap rather than silently certifying the task. Replay can repair an
interrupted task after restart. Receipt bodies stay out of diagnostics and public
activity events.

## Read reconciliation and memory bounds

Unchanged rejected historical receipts with inline bodies/patches retain a
versioned SHA-256 input fingerprint. Reading the same rejection does not write
metadata, repeat its diagnostic or publish another change event. Changed input
is validated again and can repair that call. Missing referenced Git objects are
not memoized as invalid: objects arriving later can still repair the receipt.

Authenticated summary callers share work by canonical directory and selected
session. `bounded-read-pool.js` admits two active scopes and sixteen queued
scopes, with at most 128 subscribers per scope; excess reads return 503
`reconciliation_busy`. This bounds read work, not agent execution. Each scope
reads descendant histories sequentially. The existing 16 MiB response and
history deadlines still apply. One subscriber disconnecting does not cancel
other subscribers; the final disconnect aborts upstream fetches. Revision pages,
diffs and mutations retain their own contracts. Responses preserve the caller's
requested directory even when reconciliation is shared through symlink aliases.

The UI retains one active summary fetch per account/directory/session key and
one dirty follow-up for notifications arriving during that fetch. Pending
capture retries retain their backoff. Unsubscribe, session deletion and account
changes release that request's ownership, so late replies cannot restore stale
rows. Identical invalid history therefore settles without an event/read loop.

## Summary and review contract

`GET /api/devryan/session/:id/changes?directory=...` returns:

- `rootSessionID`, requested `directory`, canonical `worktreeDirectory`, `worktreeID` and `revision`.
- `coverage` (`complete` or `partial`), machine-readable `reasons`, and typed
  `reconciliationState` (`pending` or `settled`).
- Unique `fileCount`, total `additions`/`deletions`, a bounded `files` page,
  `sessionCount`, `firstUserMessageID` and optional `undone`.
- `pageIndex`, `nextCursor` and `previousCursor`. Follow-up file pages use
  `GET .../changes?revision=...&cursor=...`, without reconciling live history again.
  Pages contain at most 128 rows or approximately 256 KiB of row metadata.
- Each file has `path`, optional `oldPath`, status, contributing sessions and
  line counts. Binary line counts are `null`. `reviewMode` is `net` or `segments`,
  with `segmentCount` for recorded edits.
- `attributionVersion: 4`, `totalsMode` (`net` or `recorded`), and explicit
  `restoreAvailable` / `restoreReasons`, separate from capture coverage.
- `hasUnattributedMutations` is true when observed calls have missing, pending,
  incomplete, conflicting or unverified effects. It clears only when those calls
  are accounted for; exact file rows remain available during a coverage gap.

The root is the selected session, plus verified descendants. Selecting a child
excludes its parent and siblings. Confined receipts carry the mutation owner's
project publication sequence, independent of tool start time and receipt arrival.
Historical full-file receipts join only unique byte-and-mode boundaries; this
also repairs reverse delivery without assigning timestamps publication authority.
Uninterrupted before/after chains compose into net diffs; exact reversals disappear.
Disconnected or branching evidence stays segmented. Receipts alone cannot
enable Undo for it; the mutation ledger may independently prove restoration for
the exact selected operation set.
The host returns its current `restoreProof` token separately from the captured
revision. Undo/Redo returns both values; missing or stale proof refuses and
refreshes the review. An overlapping GET cannot replace the proof attached to
an older approval. All owned restores, including net summaries, use the same
ledger proof and foreign-change guards.
If another writer interrupts a file chain,
known edits remain individually recorded segments under one file row. Patch-only receipts
also remain segments. Segmented line totals are labeled **Recorded edits** and
must not be interpreted as a net repository diff. A segmented row without a
current ledger restore proof cannot be restored automatically. Its current state
is checked against the session's final
content like a net row: equal, it counts as verified; otherwise it counts as
changed outside the session. Another session's later edits,
commits and repository polling do not rewrite stored revisions.

`GET .../changes/diff?revision=...&file=...` reads only the selected stored
revision. The renderer captures that revision when opening review. Expired
revision detail returns `410 summary_detail_expired`; it never opens today's
repository diff instead. The diff response includes `patch`, `totalBytes`,
`pageIndex`, `nextCursor` and `previousCursor`; requests accept `cursor`. Segment
requests additionally accept a zero-based `segment`; responses carry `reviewMode`,
`segmentIndex`, `segmentCount`, and canonical segment identity. Cursors are pinned
to a revision, file and segment. Changing edits resets patch pagination. Patches
are generated lazily into private, disposable files and read in 64 KiB pages
aligned to UTF-8 boundaries. The UI replaces the current page instead of appending
an unbounded patch string. Current repository review is a separate card action.

The UI cache includes runtime URL, authenticated principal, directory and root
session. It validates response identity, fences stale requests, and clears on
account changes, deletion and directory disposal. It is bounded to 128 entries
and 8 MiB. Capture notifications use a narrow `session.changes.updated` channel and refresh
only subscribed trees containing the event session. Persistence also publishes
the event for retained ancestors, including those whose children are absent from
the UI’s loaded session list;
ordinary Git polling does not refresh immutable captured history. Partial,
failed and loading results remain explicit when recorded files or an undone
revision justify the card. Empty loading/error/partial summaries stay hidden.
The card requires a completed response to the latest substantive submitted
non-plan turn, resolved message history, and an idle root and descendants with
no pending revert. Submitted plan intent comes from canonical message metadata
and recorded plan flags; maintenance continuations do not change it. Returning
to planning hides earlier cumulative changes, and changing the composer toggle
alone does not reveal them. An undone summary stays visible for Redo outside
planning. Pending reconciliation retains recorded files and displays “Loading session
changes…”. Subscribed summaries retry with exponential backoff capped at ten
seconds, stopping on settlement or unsubscribe. Settled failures use specific
execution-evidence, receipt-conflict, interrupted-capture, timeout or storage
messages. Recoverable failures and failed reads with retained files offer Retry. A successful read-only shell command
produces no warning.
Background calls count as running only until their supervised process termination
receipt arrives. Pending publication or receipt repair after exit remains an
evidence gap rather than extending the process's running state.

## Undo and Redo

`POST .../changes/undo` and `POST .../changes/redo` accept `{ revision }`.
The backend reconciles receipts and history before checking the requested
revision. It requires current exact revision, settled complete coverage, verified restore evidence and no busy
runtime sessions or pending capture. It restores only the same verified
operation set used by the summary. Segmented changes remain reviewable with
restore disabled. Full receipts require original raw snapshot evidence or trusted
internal blob/mode attestations for restoration. The files are restored only by
the mutation ledger: the change runtime asks it for a proof (`previewOwned`),
then hands it the summary's exact calls and that proof (`restoreOwned`, the
coordinator's `restoreFiles`), and records the new generation afterwards; the
ledger checks every file and refuses changed bytes (`working_tree_changed`).
A runtime built without `restoreOwned` has no Undo (`mutation_runtime_unsupported`;
its own file-writing restore path, unreached by the product since v2.0.0, was
deleted in X2d-0). If the generation commit fails after the ledger restored the
files, the error reaches the caller and nothing records the partial state
(research file 36, D9). Independent files are preserved.
Successful Undo/Redo advances the summary generation and invalidates UI data.

Card Undo is file-only. With verified concurrent execution, card Undo/Redo
and conversation Revert share the durable operation coordinator described in
[Concurrent Revert](CONCURRENT_REVERT.md). Legacy runtimes retain the original
planner; an active native rewind disables their card Undo until restored. Like other filesystem operations,
external programs are not subject to the private lock; state checks prevent
known conflicts but do not constitute an OS-wide write lock.

## History, retention and limitations

History reconciliation imports one response page at a time and persists only
message/call identifiers, timestamps, the earliest user message, and a continuation
cursor. Completed scans subsequently refresh the head through the saved boundary;
incomplete scans resume on the next read. A one-time reindex upgrades older
history caches. Unresolved message identities are revisited separately, so a late
receipt outside the head page can repair its call. Hook lookup uses the canonical
call-to-message index, an exact message read and paginated fallback, without a
latest-100-message dependency. Summary reads wait for asynchronous receipt
ingestion within a bounded work slice. A 20-second reconciliation work slice
returns `history_pending`, and subscribed UI cards schedule another read. There is
no lifetime page-count, aggregate-history-byte or descendant-count ceiling.
Responses remain bounded to 16 MiB; oversized pages retry with a smaller requested
message count. An individually oversized or unavailable upstream response remains
an explicit observation failure rather than a fabricated complete history.

Verified descendant links and retained history survive deletion while an ancestor
remains. Exact child contributions stay in ancestor summaries, including through
a deleted read-only intermediate child. Each live descendant reconciles its own
history; unrelated sessions never join the tree. Legacy session-wide missing
capture flags clear only after retained complete history accounts for every call.

Older native file receipts can reconstruct exact textual before/after diffs,
including calls whose original capture record is unavailable. Recovery preserves
call/message identity and only resolves the repaired
call's capture failure. Worktree-wide turn diffs never establish ownership.
Historical-only receipts cannot prove file modes, so restore remains disabled
even when exact textual review coverage is complete. A receipt matched against
retained original capture evidence may recover restore availability. Missing shell execution receipts cannot be reconstructed
from the current checkout.

Production capture has no fixed snapshot-byte, path-count, operation-count,
session-registration, or cumulative storage-admission ceiling. The runtime's
test-only quota options (`maxBytes`, `maxOperations`, `maxCaptureBytes`) were
deleted in X2d-0; `storage_limit` and `capture_limit` now come only from
migrated V1 records.
Disk failures (`storage_unavailable`), command/capture deadlines (`capture_timeout`),
and interrupted captures remain distinct. A call whose confined command is still
running (a background shell such as a dev server) is `background_running`, not
`missing_capture`: its receipt is recorded when it ends, or when a user Stop ends
it (the host's `activeExecutionCalls` option supplies these calls). Diagnostics record the phase, session
and call identity without source contents. Tool execution keeps its existing
behavior when capture fails; coverage never silently becomes complete.

Attribution algorithm version 2 recomputes current summaries; old revisions remain
readable but cannot authorize restore. Legacy snapshot records are never silently
upgraded into exact ownership.

Metadata version 2 stores individual operation/session blobs and bounded list
pages in the private Git tree at `refs/devryan/state`. A disposable index and one
compare-and-swap ref update publish each transaction. The metadata tree is an
on-disk index, not an application-memory copy of all retained operations. V1 JSON
records migrate on first access; the original bounded record remains intact,
uncommitted migration objects are harmless, and retry resumes from that original
until the new state is published.

Completed operations retain before/after trees containing their changed paths.
Every 128 settled operations, or sooner once the store holds 1,000 loose Git
objects (`maintenanceLooseObjects`), maintenance removes obsolete snapshot
references and runs private Git packing/collection under the worktree lock. It retains
pending capture trees and all objects needed by completed operations and recorded
revisions, including receipt patch trees and immutable segment metadata. Derived patch files and stat caches may be discarded and regenerated.
Maintenance failure does not invalidate a successfully persisted capture.

All summary revisions remain available until session deletion by default.
Deleting a child retains its verified contribution under the parent. Permanent
root deletion clears owned descendants and collects private objects; deleting
the last owned session removes the private repository and migrated legacy record.
Interrupted captures remain explicit until matching retained execution evidence
repairs them after restart.

## Verification

`session-changes-attribution.test.js` checks mixed concurrent sources, a separate
external writer process, exact receipt repair/deduplication, selected descendants,
interleaving segments and revision isolation.
`session-changes.test.js` exercises real temporary Git repositories, including
shell-only and partial writes, staged/dirty baselines, untracked and ignored
files, raw CRLF/filters, symlinks, binaries, renames, net-zero changes, descendant
retention, independent and overlapping writers, revision expiration, restart
and Undo/Redo through the owned path (a test owner, `fixtureRestoreOwner` in
`packages/harness-runtime/test/session-change-fixture.js`, stands in for the
mutation ledger and writes the summary's recorded trees). The web-host integration tests under
`packages/web/server/lib/harness/native-integration/` include
`session-changes-host.test.js`, which checks the shared
HTTP/plugin contract and history pagination, and `session-changes-observe.test.js`,
which feeds every OpenCode event type (both SDK generations) and DevRyan's own
events to the host and to a bare runtime and shows that the host forwards to
`observe` exactly the events the runtime acts on. Plugin tests check tool coverage;
card/store tests check presentation and asynchronous isolation.
`session-changes-scale.test.js` crosses the old snapshot, path, storage, operation
and registration limits; verifies scoped capture, UTF-8 pagination, receipt repair,
metadata transaction failure after an owned restore, collection, and large-file
Undo/Redo with bounded buffers.
`session-changes-recovery.test.js` covers call-scoped and legacy repair, monotonic
completion and mode evidence, deleted intermediate descendants, canonical hook
lookup, delayed ingestion, native stream gaps, replayed settlement and stale
restore rejection. Cursor's `cursor-session-changes.test.js` and worker transport
tests verify that full native diffs survive preview limits and acknowledged
outbox replay across restart.

`tests/visual-session-changes/` mounts the production card and revision dialog
with deterministic fixture data. Expand/review, recorded diff, Undo/Redo,
independent-session switching and incomplete narrow layouts are manually
verified there. This fixture does not claim end-to-end provider execution.

The `session-changes` scenario in `scripts/qa/run.mjs` uses the production host to
record deterministic file-tool executions before application startup, then opens
the real web/Electron application on that isolated private store. Its separate
external writer process, production controller, HTTP/SSE, theme/width matrix,
segment paging, child reload and restore/conflict checks are owned by
`scripts/qa/session-changes.mjs`. Run with `DEVRYAN_QA_SCENARIO=session-changes`
and `DEVRYAN_QA_RUNTIME=web` or `electron` after building and staging web assets.
The scenario also delivers a late exact receipt through canonical SSE and a
delayed native stream marker through the private host. It checks error removal,
28 complete native edits beyond the 24-row preview, retained pending files,
automatic settlement without a refresh event and disabled unsafe restore.
Screenshots require individual visual inspection; result.json alone does not
establish visual acceptance. This is deterministic adapter QA, not live-provider
verification.

## Current observations and captured history

Stored revisions, file totals and segmented edits describe immutable captured history.
Every summary/page also returns a separate `current` observation. Private per-row
before/after evidence is compared with live raw bytes and modes without writing
objects, indexes or tree references. Exact original content means `restored`;
exact captured final content means `verified`, including segmented evidence whose
final content is known (safe restoration remains a separate decision).
Other content, patch-only receipts, missing legacy evidence, unsafe ancestors, read races and limits
remain `uncertain`. Matching paths in Git never establish ownership of current hunks.
The observation examines at most 256 file rows, 8MiB per file and 32MiB total;
unchecked rows remain uncertain. Each summary row lands in exactly one of the
`restored`, `verified` or `uncertain` counts (a rename row, old and new path, counts
once), so they always add up to `fileCount`. `foreignModifiedCount` is the subset
of uncertain rows whose live content matches neither captured side, which the card
reports as "N differ from captured content". This establishes a mismatch, not who
changed the file. Each row exposes `verification: { state, reason }` from the same
observation: `verified`, `restored`, or `uncertain`, with the exact comparison or
read-limit reason. The UI displays those reasons per file and explains Undo
unavailability separately, including `segmented_changes`. Current observations never change historical
revision identity or make an uncertain Undo safe. Coverage reasons are also
reported per session, including descendants. Git refresh hints refresh these
observations while historical diffs remain available through their revision.
The chat card labels captured history explicitly and folds it separately from
current verification, so shell Undo cannot continue to claim historical totals
as live edits.
