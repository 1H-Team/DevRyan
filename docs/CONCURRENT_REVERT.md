# Concurrent conversation Revert

With the verified DevRyan OpenCode companion, Revert rewinds the selected
conversation and disables its file contributions from the selected user message
onward. Descendants are selected by their dispatch ancestry, including hidden
children. Unrelated conversations and commands continue running. Redo enables
the same operations again.

The durable operation history preserves edits from other contributors. For
example, reverting `a=1 → a=3` after another chat changes `b=2 → b=4` on the same
line produces `a=1; b=4`. A later `x=2 → x=3` replacement survives reverting the
earlier `x=1 → x=2` change. Repeated text, file creation/deletion, rename ancestry,
executable modes, POSIX permissions and binary revisions share the same ledger. Text projection
keeps UTF-8 characters intact. Text up to 8 MiB uses granular ownership; larger
text and binary files use streamed whole-content revisions. Content and file
permissions have separate ownership. A concurrent whole-content conflict keeps
the current foreign bytes and stores the proposed bytes outside normal revision
history. Nonconflicting paths still publish. Tool results, Cursor completion and
conversation Revert/Redo report a partial outcome with the conflicting paths.

Two operations that changed the same place of a text differently are such a
conflict too: the text the first one published stays, the second one's text is
kept as the proposal. The same place means:

- both changed one word (a number with its points is one word), or their
  replaced or deleted texts overlap: `n = 1` made `n = 2` and `n = 3`; a line
  rewritten by one and deleted by the other;
- both added different text at one point inside a line, or one added text
  directly beside a word on the line that the other changed: `return compute(1)`
  and `return other(2)` from `return 1`;
- one deleted the file and the other changed its text, in either order.

Different words of a line merge, and so do whole lines added at one point or
beside a changed line. The same change by both is in the text once and stays
until both are undone. An operation undone since the base was taken is no
change: publishing after the undo gives what undoing after the publication
gives. The decision is made at the publication
(`native/ledger-core/src/text/merge.rs`) and is never repeated when a ledger is
read, so texts mixed by a release up to v2.0.16 stay as they are stored.

Not covered:

- Two commands that each create the same new file with different text: the one
  published later replaces the first one's text, and nothing is said.
- A Redo: redoing an operation whose place another one changed after the Undo
  still shows both texts.
- A publication after an Undo of the text it was based on. One command writes a
  line, a second one starts from that line and changes it, the first is undone,
  and then the second publishes: the file can hold a mixture, the same one that
  undoing the first after that publication gives.

## Execution and persistence

The native ledger `devryan-ledger` (`packages/harness-runtime/native/ledger`,
behind `packages/harness-runtime/lib/session-mutation-host.js`) owns immutable file versions,
execution bases, operation identities, publication order and projection. Git
subdirectories share one canonical worktree ledger; separate worktrees remain
separate. Non-Git projects use their canonical directory. Git metadata and
dependency inputs are never published mutations. Dependency inputs are the
`node_modules`, `.venv` and `__pycache__` names anywhere and, in Git projects,
every directory Git ignores that holds no tracked path (classified with
`git check-ignore` per tree level, from the project, never from the view). They
are linked into views and never ingested or published (a replaced link is
reported as `ignoredInputs`). Dependencies stay read-only. On macOS, ignored
output folders such as `.artifacts/` or `dist/` are written through to the
project instead (`packages/harness-runtime/lib/execution-inputs.js`), so those
writes are neither recorded nor reverted; each call's
`$DEVRYAN_ARTIFACT_DIR` is its own folder under an ignored `.artifacts/`. Ignored standalone files such as `.env` are still
ingested. Records ingested before a directory became an input are no longer
observed; Revert, Redo and file restore leave those paths untouched and report
an `ignored_input` conflict. Private views preserve HEAD and the
index for inspection; commits and branch changes inside those views do not
change the original repository metadata.

Trusted host control operations reserve the same identities and cancellation
fences in an empty private directory without reconciling or copying the project.
Their leases cannot claim process execution. Skills and writing or process
tools still use confined views. The exemption is never based on a tool's name.

The built-in `read`, `glob` and `grep` run as control operations in the
companion process on the published project, with no private view or worker.
Each implementation was audited to read only:
- `read` keeps its LSP warm-up disabled there.
- `grep` and `glob` use read-only ripgrep.

Publication renames each file atomically, so a read never observes a partial
write. The exemption is keyed by built-in object identity: a plugin or file tool
reusing one of those ids stays confined. No switch confines them again: in the
native runtime, `packages/web/server/lib/opencode/runtime-host/execution-routing.ts` runs `read`, `glob` and
`grep` as direct reads, each target checked by `createNativeReadGuard`
(`execution-read-guard.ts` beside it). Workers for built-in tools boot without plugins, because plugin
hooks run in the control process and only plugin-defined tools need their
plugin inside the worker.

The companion dispatches native and custom file tools in private views. Each
dispatch names the tool's origin (built-in or custom), so a plugin tool that
reuses a built-in id such as `read` never replaces the built-in in the worker;
duplicate ids within one origin fail explicitly. The host resolves ripgrep,
including its download into the real cache, and passes that executable to the
worker (the sandbox has no DNS and an empty cache). Resolution is best effort:
without it only ripgrep-based tools such as grep and skill fail. Built-in web fetch and web search have no workspace effects and run as
trusted control operations. Native task and managed
orchestration dispatches register parent call identities before starting children.
Cursor uses one confined process per turn, mirrors canonical conversation
records, and awaits publication before completion. Claude through `claude-agent` has no built-in tools: every action is an OpenCode
tool DevRyan executes, and the host-launched Claude Code process only carries the conversation. Confined processes may reach only the system DNS resolver socket (`/private/var/run/mDNSResponder`); every other local unix socket stays denied. Provider API
credentials are not diagnostic evidence or execution ownership.

Native enforcement, not a working directory convention, prevents writes to the
original project, dependencies and ownership store. macOS uses Seatbelt and a
supervised process group; a spawn adapter preserves that group for Bun. On
Apple silicon the adapter is universal `arm64`/`arm64e`, so arm64e system
tools such as `/bin/cat` can load it. Session-scoped calls restore the adapter
for Node started through `/usr/bin/env` or `/bin/sh` (a `NODE_OPTIONS`
preload) and may look up only Chromium's `MachPortRendezvousServer`, so a
project's headless Playwright check runs from the host's read-only browser
cache (`DEVRYAN_WORKER_BROWSERS=0` disables this). A detached child stays
in the supervised group; the process that started it can still stop it, because
a signal for the group it asked for is delivered to that child and its
descendants (`DEVRYAN_WORKER_GROUP_SIGNALS=0` disables this). Linux
requires [Landlock ABI 9](https://docs.kernel.org/userspace-api/landlock.html), private user/mount/PID/IPC namespaces, read-only mounts
and seccomp. Its private root is a recursive read-only clone of the host tree
with only the view, scratch and cache bound writable, so the real project path
is visible there read-only. A read-only provider transport could therefore use
the real path as its working directory on Linux, as macOS does, for a stable
environment prompt and cached prefix; it keeps the private view because the
Linux launcher is unverified (2026-09-24: Docker Desktop's 6.12 kernel predates
Landlock ABI 9, and the companion ships only for darwin-arm64). Commands inherit only their explicit standard handles.
The supervisor acknowledges completion after all descendants stop, including
background children. Long-running unrelated executions keep their immutable
bases; their eventual publication cannot resurrect reverted contributions.

External MCP servers and command-template shell substitutions cannot currently
provide this ownership contract and are refused in captured execution mode.
Legacy V2 execution is refused in
this mode because its message store is a different contract. Ordinary runtimes
without verified artifacts retain their previous execution behavior.

## Transaction and recovery

`session-revert-coordinator.js` fences only the affected tree, then cancels its
provider admissions and awaits native termination. It records previous
conversation markers before calling the companion with `files: false`. That
mode persists through repeated Revert, Redo, cleanup and runtime restart.
Direct requests cannot trigger the companion's broad filesystem restore while
captured execution is enabled.

Before the file decision, a failure restores conversation markers. After the
decision, restart recovery continues the recorded operation projection. Recovery
never replaces unexpected newer foreign bytes; ambiguous recovery keeps its
fence and returns `mutation_recovery_required`. The host retries pending
transactions during startup. No project transaction spans a command, generation
or cancellation wait. File-card Undo/Redo uses the same ownership coordinator.

Termination is confirmed when every cancelled job settles, including jobs that
reject with their own `execution_cancelled` or `execution_reverted` code; jobs
already finished are not awaited again, so a retried Revert can confirm. An
unconfirmed transaction stays `prepared` and fences only its member sessions:
managed dispatch reads the root's own revert state (`pendingScope: 'session'`),
so another root in the same checkout keeps delegating, and the root itself is
refused with `native_session_revert_pending`.

The UI sends Revert before attempting cancellation, so the coordinator can keep
earlier descendant dispatches running. Only a legacy `session_busy` response
triggers the previous tree-abort retry. Optimistic hiding and acknowledged
composer restoration are retained; activity follows authoritative events.

Each reconciled execution base has a durable Git ref while preparation, execution
or recovery consumes it. Cleanup requires a terminal lease, proof that native
writers have stopped and no active consumers. It removes (or parks for the
session's next view) the private view while
preserving termination receipts, publication history and conflict objects. Snapshot ref identity commits before pin installation. Terminal leases carry durable pending cleanup; recovery also discovers older uncleaned terminal records and isolates each lease failure. Cleanup failures are reported separately from a successful publication and retried on recovery. Private read-only directories can be removed after these guards pass without following symlinks to project or dependency inputs.
**Per-call cost.** A view records only its base file list. Publication
recomputes the "before" runs of the files a call changed from the lease's
pinned snapshot: the same runs, filtered by the operations inactive in that
same snapshot. Nothing is copied per project file into the lease or main state
(`DEVRYAN_LAZY_BASE_RUNS=0` restores the copy; older leases keep it).

View files are copy-on-write clones of objects whose bytes were verified once
per object identity (`DEVRYAN_VIEW_CLONE=0` byte-copies). A view the
preparation just created is filled by a fresh-view materializer: each directory
is created and checked once, and each file is cloned straight into place with
an exclusive create, then chmod and one lstat for its stamp (about four
filesystem requests per file instead of about twelve). Symbolic links and
existing entries (for example case-only collisions) use the general writer
(`DEVRYAN_VIEW_FAST_MATERIALIZE=0` restores it for every file). Its steps are
journaled as `view_files`, `view_commit`, `view_git` and `view_inputs`. On macOS
and Linux, cleanup parks a published process lease's view, and the session's
next preparation adopts every file still exactly as materialized and copies only
the rest (`view_reuse`; `DEVRYAN_VIEW_REUSE=0` copies everything; see
`packages/harness-runtime/DOCUMENTATION.md`). Publication reuses
the base entry of a file whose full stat stamp is unchanged (inode, size, mode,
nanosecond mtime and ctime); whole-second timestamps are always re-hashed
(`DEVRYAN_VIEW_STAT_REUSE=0` hashes every file). Repository resolution is
cached while the repository's `.git` identity is unchanged and no nested `.git`
appears (`DEVRYAN_LEDGER_REPOSITORY_CACHE=0`).

Captured content is stored as immutable content-addressed objects. An observed
file is hashed first; content already in the store is not copied or synced
again. New object data is synced before its hard link, and the objects
directory is synced once before the next ledger commit that can reference it.
Observation treats a path under a file or symlink ancestor as absent. The
ancestor is observed instead and is never followed, so replacing a tracked
directory does not block later executions. Writes into the project still refuse
such paths. Symlink targets are captured and restored as raw bytes.

Granular text history (`runs/<document>`) is stored as inline base64 pages,
except for a document still at its first observed text. That document stores
one `{ baseline, size }` page naming its content object, because the object
already holds those bytes and objects are never collected
(`DEVRYAN_LEDGER_BASELINE_REFS=0` writes inline pages again; references stay
readable). A replacement run stores only the ranges its hunk replaced directly;
undo follows that ancestry through older runs instead of reading a closure
copied onto every run, which grew quadratically (two often-rewritten files held
120-154 MB of runs in one ledger). A document whose runs replace text is fenced
by a `{ format: 'ancestry', version: 2 }` first page, and its rows carry a run's
metadata once (`continues` rows carry only further 32 KiB of text). Runs that
replace nothing keep format 1 rows. The fence is one-way per document.

Background maintenance (`DEVRYAN_LEDGER_PACK=0` turns it off) converts older
inline baselines in batches of 1024 under the owner lock. It replaces a
document only while its `runs/<document>` subtree still matches the snapshot
the candidate was read from, and writes `baseline-refs` in the ledger root once
nothing remains. It then reduces each document an older host stored with every
run's closure (1024 or more stored entries) to the ranges that generate those
closures: a range is dropped only when the other kept ranges already reach it,
so every closure, and with it every undo and stale-base edit, is unchanged.
The reduction runs off the lock in 5 ms slices, and only while no lock is held
or queued and no view preparation or publication is in flight. The reduced
document is rewritten fenced, under the owner lock, only while its subtree still
matches the snapshot; a concurrently edited one waits for the next pass.
`ancestry-compacted` is written in the ledger root once nothing remains, and
the rewrite updates the document's recorded complexity.
`DEVRYAN_LEDGER_ANCESTRY_COMPACTION=0` stops further passes; compacted
documents stay fenced and readable.

Each publication records a document's run complexity (ancestry entries and run
row bytes). Crossing 250,000 entries or 16 MiB is journaled once
(`ledger_document_complexity`, `warning`). From 1,000,000 entries or 64 MiB on,
the document's publications record whole content (`whole`): it loses per-hunk
undo, and a concurrent edit to it conflicts instead of merging. The switch is
decided before conflict detection, so the first whole publication is checked as
whole and a stale view cannot overwrite a newer change. A whole revision keeps
the document whole. The guard arms only once the ledger's ancestry compaction
has finished (or compaction or maintenance is off), so closures an older host
stored are reduced before they count. `DEVRYAN_LEDGER_COMPLEXITY_GUARD=0` stops
new switches; it restores no granular history to a switched document. Pinned lease trees keep their inline pages. After
packing loose objects, maintenance prunes unreachable ones older than two
hours. Records themselves have no retention horizon: deleted text, deleted-file
documents, operations, leases and calls stay, because any operation can be
reverted or redone while its session exists.
Execution views are disposable, since a crash cancels their lease and a view is
never published after one. View files are copied without sync, while writes
into the project stay synced. Reconciliation and view preparation overlap
per-file I/O (eight at a time, results in order) and install observed files in
batches of 128 per ledger transaction. Rows whose content is unchanged (a new
inode or ctime only) install in batches of up to 1024 with their under-lock
stamps checked concurrently, so a mass re-stamp commits the ledger a few times
instead of once per 128 files (`DEVRYAN_LEDGER_RESTAMP_BATCH=0`). Large passes
journal `reconciliation_install` and `reconciliation_restamp` counts.
Host ownership is proven by the native supervisor's OS lifetime lock. An empty
in-memory map, heartbeat expiry or a reused PID cannot establish writer death. Failed keeper initialization remains single-flight and becomes retryable only after the failed child is reaped; unconfirmed termination blocks replacement. Independent shutdown paths still drain when keeper initialization fails.

Historical snapshots alone do not establish ownership. Missing exact execution
evidence returns `mutation_history_unavailable` before changing messages or
files. Runtime incompatibility, cancellation failure and recovery failure have
distinct errors. Bounded journal events carry request, transaction, session,
message, phase and error identifiers without file contents or tool arguments.

## Build and rollout

`scripts/build-native-runtime.mjs` builds the sealed native runtime and the
accepted execution launcher into `packages/web/runtime/<platform>-<arch>`;
`bun run build:revert-runtime` is a compatibility alias for it. Release
ordering, the shared web/native handoffs and cache behavior are in
[RELEASE_PIPELINE.md](RELEASE_PIPELINE.md).

Only successful acceptance writes the runtime manifest. The paired runtime uses
execution preparation protocol 3
(direct receipts for built-in read, glob, grep and skill; the host records only their fenced ledger commit) and retention protocol 1. The host verifies the required
capability versions, platform, architecture and artifact digests before enabling
capture. Artifacts live under `packages/web/runtime/<platform>-<arch>`; Electron
ships them under `Resources/revert-runtime`. An explicit
`DEVRYAN_EXECUTION_ARTIFACTS` directory supports isolated verification. Electron
packaging verifies artifacts before signing, refreshes digests after its owned
ad-hoc signing operation, and reseals/verifies the application. Releases ship
Apple silicon only (`SUPPORTED_NATIVE_RUNTIME_TARGETS` in
`scripts/verify-revert-runtime-artifacts.mjs` is `darwin-arm64`), built and tested on
a native macOS arm64 runner. No npm package is published
([release pipeline](RELEASE_PIPELINE.md)); `scripts/pack-web-release.mjs` refuses a
universal web package until verified artifacts exist for every target in
`REQUIRED_WEB_NATIVE_RUNTIME_TARGETS`.
Packing verifies every declared supported architecture before staging and
verifies the staged copies. Intel Macs are no longer a supported artifact
target, so the host there runs managed sessions without native capture, as on
other unsupported platforms.
Its release staging restores executable permissions after verifying downloaded
artifact hashes, so normalized CI download modes cannot make the runtime fail
to start.

If a managed host on a supported platform cannot verify the companion,
startup records `degraded` and runs plain OpenCode. `GET /api/diagnostics/execution-runtime`
and health report the state, and Settings shows it.
- Tools and Cursor run unconfined, as in external mode.
- Conversation Revert/Redo and change Undo stay available for conversations
  the ledger does not own.
- For a conversation the ledger owns, the legacy snapshot path refuses with
  `mutation_history_captured`, before any message or file changes. The same
  applies to the whole project while a ledger transaction awaits recovery
  (`mutation_recovery_pending`). Those require the companion, so pending
  recovery resumes only when it returns.
- Edits made while degraded are ordinary foreign changes to the ledger, which
  already never replaces unexpected newer foreign bytes.

A conversation the ledger never owned (one that ran while degraded, or before
the companion existed) is not reverted: the coordinator refuses it with
`mutation_history_unavailable` before any message or file changes. The v1
releases adopted such conversations from their uncaptured change evidence and
kept one record per root session (`revert-transactions/<project>/legacy/`);
since v2.0.0 adoption refuses, and recovery still stops with
`mutation_recovery_required` while such a record is unfinished. The change
runtime's evidence readers for adoption (`legacyHistory`, `legacyBlob`) were
deleted in X2d-0; the product passes the coordinator only `legacy: true`
(`application.js` `legacyConversations`). A conversation that continued under
the companion is exact only from its first captured prompt. Reverting further
back remains `mutation_history_unavailable`.

A host started with `DEVRYAN_EXECUTION_BOUNDARY=1` requires capture. It still
records `required_unavailable` and returns `execution_artifacts_unavailable`
(503) for managed spawn, prompt/command/shell routes, the private tool bridge
and Cursor starts. Explicitly external or unsupported runtime modes retain their
documented ordinary behavior.
Deploy or roll back the host and companion together. A preparation rollback must
retain a host that can read whole-content revisions, retained conflict objects,
baseline references and the direct-ancestry format; a host predating references
fails closed (`invalid_change_record`) on every document stored by reference, and
a host predating direct ancestry fails closed on every fenced document, including
documents ancestry compaction rewrote, and their base copies (it would otherwise
derive a shallower closure and order boundary inserts differently after
multi-level undo). Do not point a pre-migration ledger
implementation at new history.

The real dispatcher journey is `scripts/verify-concurrent-revert-execution.mjs`.
Its isolated bootstrap uses a mock OS keychain, private profile and home, and
disables protocol registration. Web and packaged-Electron
Revert UI journeys run through `scripts/qa/run.mjs` (see [QA.md](QA.md)).

## Execution admission deadlines

Protocol 2 separates the 25-second admission reservation from project preparation.
Authenticated polls wait at most 20 seconds and return `preparing`, `ready` or a
typed failure without replaying the tool. Preparation has a 15-minute overall
budget and a 60-second progress watchdog; waiting for one of the four fair
per-root I/O slots counts toward the overall budget, without being classified as
a stalled file operation. Waiting callers share the producer's real progress while retaining their own cancellation and overall deadlines. A poller absent for 60 seconds cancels its preparation and attempts guarded cleanup after all owned I/O settles.

Observation must start at or after reservation. A fresh fence pins the reconciled
base before materialization outside the project lock. Immutable base listings
are shared through a bounded cache; observation retries at most four passes across both file-stamp changes and concurrent ledger publication. Continued changes return retryable `workspace_changing` without installing a stale or incomplete base. Both installation guards remain enforced; stat caches are hints, while publication
checks fresh contents. The cache does not eliminate every per-execution map.
Cancellation waits for owned I/O and cannot release another owner's lock or
launch an expired request later. Git children are killed and reaped. Accepted
publication and recovery commits retain ownership until they settle, even when
a caller stops waiting. These budgets are not hard deadlines for an
uninterruptible operating-system call or durable commit.

Failed preparation uses an independent five-second cleanup budget. The companion
preserves the original error if its cancellation receipt cannot be confirmed;
a failed begin has not launched the tool. Errors after launch still require the
native receipt before claiming a known outcome. No timeout causes automatic replay.

Companion tool-worker and owned Cursor prompt/title requests are frozen and checked against a 16 MiB UTF-8 limit before
admission and again after view-specific expansion. Oversized requests fail with
`payload_too_large`; conversation history is never truncated to fit. Cursor resolves and checks the final view-specific wire input before spawning, and its worker reader enforces the same bound. The companion checks cancellation again immediately before spawn and records cancel-before-start if it has already been aborted. Selected
skills carry their canonical source and digest of the mapped bytes. Workers
validate that binding, use one explicit skill directory and do not refetch URL
skills or discover unrelated sources.

`session_execution` journal records include bounded session/message/call IDs,
phase, outcome and elapsed milliseconds. Phases distinguish admission, queue
waiting, reconciliation, lease preparation and cleanup. Host requests and
preparations are summarized: one `admission` record carries per-phase counts and
time in `steps` (`phase:count/ms`). Host requests write it only when they failed
or took at least 250 ms; each preparation writes one. A direct receipt's finish
writes the same summary as a `direct_finish` record under the same rule, without
gaining a deadline; its `tool_execution` step is the companion's run time before
the finish, which is not included in `elapsedMs`. A phase is journaled on its
own when it fails, or as started/completed once it runs for 2 s, so a hang stays
visible while it happens. They contain no tool arguments, contents, credentials or
project paths. The shared chat keeps a
sanitized failure notice even when no assistant exists or provider recovery is
unavailable. Viewed state does not hide it; a newer authoritative successful
completion resolves it. Sanitized classifications survive reload in the bounded
notification store. Failed grouped tools are labelled as failures.

Preparation polling spends the same request budget on identity checks, lease lookup and waiting. Poll waits reserve one second for the response and return `preparing` when the remaining budget is exhausted. Completed enumeration, unchanged-file checks and reconciliation batches advance the progress meter. Bounded `identity_lookup`, `lease_lookup` and `poll_wait` diagnostic phases distinguish polling overhead from reconciliation. Cleanup failures are reported separately without replacing the preparation error. Compact skill rows retain the skill name and show loaded or failed outcomes, including sanitized preparation errors.

### Legacy Cursor tool migration and diagnostics

On normal managed-runtime provisioning, `legacy-cursor-plugin.js` recognizes only
SHA-256 `954ceb8ef4de6ac2cb3e95d81d56a11bda58d396d2dd7756915724e193d8f622`
at `plugin/cursor-acp.js` or `plugins/cursor-acp.js`. It backs up the exact bytes
under the profile's `.openchamber/retired-plugins/` directory with a `.disabled`
suffix before removing matching explicit local registrations and discovered
copies. The maintained `devryan-open-cursor.mjs` adapter retains provider hooks
while filtering replacement native file tools. No running session is restarted.

An interrupted migration is retried on provisioning. Existing verified backups
allow stale registrations to be reconciled after a source has moved. Modified
plugins, nonregular files, invalid configuration or damaged backups stop
provisioning with a conflict; they are preserved for reconciliation. To undo a
migration while the managed runtime is stopped, copy the verified backup to its
original discovery path. To retain a deliberately customized plugin, reconcile
its filename/registration explicitly; do not overwrite the backup or disable
native execution fencing. Provisioning will retire the exact legacy bytes again
on the next startup.

Execution diagnostics add only bounded `toolOrigin` (`builtin`/`custom`),
`executionTier` (`direct`/`control`/`process`) and `fallbackReason` enums. Existing
preparation summaries expose elapsed time through `elapsedMs` and their phase
steps; slow direct finishes add a `direct_finish` summary with the same fields. Tool arguments, contents and credentials are excluded. These fields are
observational: native tool identity, permissions, cancellation, Revert fencing,
durable receipts and confinement of custom same-name tools remain authoritative.
The packaged runtime fixture loads the managed Cursor adapter after retiring
legacy stand-ins and checks direct `read`/`glob`/`grep` receipts during ledger
warming; it does not substitute for live model latency measurements.
