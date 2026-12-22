# Sync architecture, event handling & store update rules

## Required verification and completion

Plan and turn completion use the host's typed verification projection for the
accepted user objective. A settled child is not enough when its declared checks
remain pending, failed or blocked. Before presenting completion for an objective
with checks, sync reloads the managed snapshot so later file edits invalidate old
passing evidence. A failed refresh keeps completion pending. A verified rerun or
explicit user waiver triggers completion detection again without another prompt.
The managed store accepts newer verification observations on terminal tasks while
keeping their execution status immutable.

Root-only work uses the same completion gate. Sync reads current objective
verification through `useObjectiveVerificationStore` and requires the host to
attest the observed `originatingMessageId`; Implement Plan also supplies its
expected implementation objective. Ordinary and synthetic continuation turns use
the returned canonical objective for root and child requirements. An explicit
assistant parent from an older turn, a newer human message, cancellation or a
changed host generation prevents stale completion. Failed or malformed reads do
not mean there are no requirements. Confirmed Standard Preview absence of native
managed checks retains that runtime's existing completion behavior.

Completion checks reject stale message triggers and unsettled turns before
requesting objective proof. Failed proof reads for observed completions retry
through the existing watchdog after 5, 10 and 20 seconds; foreground/reconnect
may retry retained failures once per event. Only the bounded pending scopes are
visited, without loading histories or polling confirmed incomplete checks.
Current store, message and settlement state fence late results. New work,
deletion, disposal, or acknowledgment retires pending recovery; parent selection
acknowledges loaded descendants too. Opening and leaving a session while a proof
is in flight cannot restore its unread completion when that proof returns.

`ObjectiveVerification` renders root checks and their waiver action in the shared
`chat-message-column`, matching message width and responsive padding.

## Resource bounds and batch commits

Native Cursor text and reasoning retain the constructor's existing part identity
in provider state. Those exact parts bypass legacy string deduplication and
diagnostic-text cleanup during live completion, fetched history and reload.
Cumulative Cursor snapshots replace earlier values, including shorter prefix
corrections. Rendering and copy concatenate their ordered bytes without invented
separators, while preserving whitespace-only seams and distinct repeated parts.
This uses existing provenance; text content never establishes replay authority.
An unfinished history response cannot replace already-completed live Cursor
content. Canonical history replacement does not reattach removed Cursor parts.

`ChildStoreManager.historyBudget` caps estimated retained transcript bytes across all directory stores at 128 MiB, alongside the existing count/TTL caps. Immutable record sizes are weakly memoized; dirty directories are measured at most once per 500 ms accounting interval. Estimates include UTF-16 text and structural overhead, not browser RSS. Active, loading, optimistic, unfinished, busy, unresolved-question/permission and pending-revert sessions may exceed this soft cap. Evicted idle histories invalidate loader coverage and reload normally; disposing a directory releases its accounting and subscription.

Streamed `text` deltas collapse provider-replayed adjacent repeats (`part-delta.ts`). Up to the 2,048-character jammed-scan limit the whole value is rescanned; past it only the last two lines plus the delta are, since the rest was collapsed as it streamed, so a long reply costs a few line probes per delta instead of a quadratic rescan. Tool `output` is program output: it keeps repeated lines byte for byte and drops only a replayed full frame.

`buildSessionMessageRecordsSnapshot` runs for every `useSessionMessageRecords` subscriber on every directory-store commit. It confirms the previous snapshot without allocating before it builds a new list, and context-usage part filtering is cached per published part array, so another session's stream costs each subscriber an identity check per message. `streaming.ts` copies `messageStreamStates` only when a lifecycle changes, checks a session's status before scanning its messages, and keeps completed lifecycles for at most 5 minutes and the newest 32.

The pipeline passes ordered batches to `event-batch.ts`. Contiguous materialized text/reasoning deltas for busy sessions reuse one private parts-map clone and publish once. Each still runs the production event handler's diagnostics and activity bookkeeping. All other events flush the private state first, preserving status, permission, notification, cancellation and recovery ordering. Previously published part arrays/records remain immutable.

## Composer history snapshot

`useUserMessageHistory` binds `user-message-history.ts` to the selected directory's child store. The selector caches the session message array, relevant user-part arrays, and effective revert marker. Assistant part updates do not rebuild the history, and unchanged user text returns the same array even if user metadata changes. Each hook/store/session owns its cache; there is no persisted history or global selector store.

History retains transcript order reversed (newest first), the first nonempty text part of each user message, and the effective local/server revert boundary. Late user parts, older pages, rollback, deletion, and store/session switches refresh the snapshot. The isolated `tests/visual-chat-improvements/` fixture measures committed history-consumer renders against a broad-subscription control.

`useChatSearchDirectory` uses the existing `useSessionDirectory` leaf subscription rather than the whole session collection. Session title/activity updates leave its directory snapshot unchanged; actual session-directory changes still update attachment search. The same isolated fixture compares 120 session updates against a broad collection subscriber and verifies a real directory change afterward.

## Scope

This document covers the current client-side session/data architecture in `packages/ui/src/sync` and the rules for updating stores safely.

There are **two distinct session data scopes** in the UI:

1. **Directory-scoped sync stores**
   - Owned by the sync layer child stores created in `sync-context.tsx`
   - Source for per-directory live session/message/part/permission/question state
   - Backed by SSE / directory-scoped polling
   - Read via hooks like `useSessions()`, `useDirectorySync()`, `getSyncSessions()`, `getDirectoryState()`

2. **Global sessions cache**
   - Owned by `packages/ui/src/stores/useGlobalSessionsStore.ts`
   - Shared source of truth for the Sessions sidebar global lists and Session Retention cleanup
   - Holds:
     - global active sessions
     - global archived sessions
     - active sessions indexed by directory

These two scopes are intentionally different, but they are no longer equal peers for live UI truth.

### Why both exist

The directory-scoped sync stores are **not** a complete global view.

- They are created lazily per directory
- They only contain data for directories initialized in the current app session
- They are optimized for live per-directory domain data
- They do not maintain the complete global active+archived session view needed by the sidebar and retention settings

So:

- Use the **directory sync stores** for per-directory live session/message state
- Use the **global sessions store** for cold/global session coverage (especially archived pages and unopened directories)
- Use **aggregated child-store snapshots** for live session/status truth across already initialized directories

Anthropic context measurement is deliberately low frequency. The actively
viewed session requests one normalized provider snapshot at authoritative
`session.idle`; intermediate assistant tool-call completions stay on the local
message measurement instead of repeatedly sampling a still-changing SDK
session. The first mounted consumer may bootstrap one snapshot when none is
cached. `session.compacted` synchronously invalidates the previous provider
value and triggers a mapping refresh; no UI fallback may reuse a token-bearing
message before the latest compaction part. No provider currently reports live
context, so Web/Electron and external OpenCode settle on the bounded post-compaction message
fallback without failing bootstrap.

The composer subscribes to the selected session's message metadata and only
context-bearing parts (`step-finish`, native compaction, and the legacy exact
`/compact` marker). Streaming text and unrelated part updates preserve the
projection reference and do not repaint composer chrome. Positive message-level
tokens are authoritative; a present but still-zero message token shell falls
back to the latest measured `step-finish` part. A newer zero-token assistant
shell does not erase the preceding completed measurement.

## Directory subscription bootstrap authority

Initial global and directory bootstrap wait for config initialization's native
health/catalog gate. Global bootstrap is owned by an AbortController and a
120-second deadline; partial 502/503 failures remain unready and retry within
that deadline. Cleanup aborts the owner before a replacement can publish.
The global store's `eventStreamReady` comes only from the event pipeline's
subscription acknowledgment and is revoked on disconnect/cleanup; native
startup consumes it separately from connection health. Manual startup Retry
advances the bootstrap epoch even without a global bootstrap error, replacing
the stream and aborting its old callbacks while retaining loaded state references.

Directory bootstrap starts its session list alongside project, provider, config,
path and status requests. Every request carries its captured directory and a
30-second deadline covering transient retries; a stalled transport cannot hold
the startup screen indefinitely. Required path/status failures populate
`bootstrapError`, which the startup screen exposes through Retry. Session-list
failure retains its separate error. Neither failure establishes readiness.

Bootstrap owners cancel on disposal, replacement and startup Retry. Deferred
enrichment keeps the same owner after critical bootstrap finishes, so it can
publish only into the original live store. Newer live statuses and session
create/delete events win over older snapshots. Questions and permissions recover
while the session list finishes; optional agent/LSP/VCS reads follow critical
readiness. Bounded `devryan-directory-*` performance measures identify request
durations and outcomes without directory names or response data.

Reconnect REST recovery is fenced per child store and against the bounded
directory lifecycle journal. An older overlapping read, deletion/recreation,
or lifecycle change cannot publish stale sessions. Records whose live message
or part references changed during the read retain that live state. Status
baseline checks remain separate. Stream disconnect invalidates runtime
capabilities; successful reconnect refreshes authoritative `/health` identity
and flags without subscribing the provider root to capability state.

A lost stream of a page the local server serves (`isDesktopLocalOriginActive`)
may mean the server has stopped: it ends with its edge and nothing restarts it.
`local-server-watch.ts` probes `/health` every two seconds while the stream is
down and, after five refused connections in a row, `LocalServerStoppedNotice`
sets the config store's `localServerStopped`: a lasting notice says to quit and
reopen DevRyan, and sends fail with the same text instead of asking to wait for
a reconnection. Any HTTP answer or a reconnection clears it. Remote pages
(tunnel, LAN, a remote instance's forwarded port) are never probed, and a sleep
or a probe without an answer starts the count again.

Creating a directory store and bootstrapping its OpenCode runtime are separate
operations. `useDirectoryStore()` and explicit-directory `useSession()` reads
grant bootstrap authority only when the normalized requested directory equals
the current `SyncProvider` directory. Inactive session rows may therefore create
passive stores seeded from persisted cache without issuing directory-scoped API
requests.

The provider's current-directory effect and imperative operations such as
explicit session materialization retain normal bootstrap authority. Provider
configuration selects only the normalized current-directory store. Reconnect,
visibility, server-reconnect, transport-switch, and replay-gap recovery also
revisit already-initialized background stores while they still project a
`busy` or `retry` session. Passive or fully idle background stores remain
untouched, so recovery cannot turn a cached directory into a new OpenCode
runtime context.

Managed draft sends wait for a pending branch worktree to reach a ready state
before creating the OpenCode session. An explicit send may retry one failed
`populate_worktree` operation; if readiness still fails, the draft remains
intact and no empty session is created. Background bootstrap observers never
retry failed operations on their own.

Draft submission ownership is atomic and keyed by the stable draft ID. The
first caller claims one abort controller before validation, worktree waits, or
session creation; another Enter/click handler or remounted composer observing
the same draft is a silent no-op. The owner snapshots the submitted text,
attachments, target, agent, model, variant, and plan mode once, promotes the
same controller from the draft key to the created session, and removes that
exact draft once. Validation, abort, creation, and transport failures release
only the controller they own. `session-creation.ts` owns the immutable attempt,
content-free timing marks, and durable outcome marker in a narrow store. Only
`session_create_restart_rejected` permits automatic readiness retries, within
one 120-second deadline including target preparation. An ambiguous timeout,
reset, 5xx, or cancellation after dispatch retains the local draft and requires
explicit **Retry as new session** confirmation, including after reload.
Cancel stops local preparation immediately; a late authoritative result records
its original attempt/session/directory without selecting it or sending a prompt.
Promotion cannot select a session over another selected target or delete a draft
edited during creation. Text/attachments remain in their existing local draft
stores until authoritative creation; session sends and revert transactions retain
their existing optimistic rollback behavior. `SessionCreationStatus` subscribes
to the current draft's attempt and a boolean pending-send selector for its draft
or created session controller. It stays hidden during preparation, creation and
the active send handoff, then renders retained-draft recovery controls for unknown
or late-created outcomes.
Flush raw composer text before taking the submission snapshot. Promotion compares
that raw text and the attachment mutation revision, not the transformed prompt.
Late persistence cannot recreate a deleted/promoted draft, and a failed first
prompt restores only its own session without replacing a newer composer edit.
Account transitions reload the UI; late outcome updates also recheck the storage
principal so they cannot copy markers across accounts before reload completes.
Attachment edit actions claim composer revisions in `input-store`; attachment
hydration or a new array reference on remount must not invalidate revert input.

Fresh-draft send resolution and composer display use the same authoritative
agent-default resolver. Precedence is explicit draft selection, then the
managed account's personal per-agent default, then live host agent
configuration, then the existing availability fallback. `agent-default` draft
provenance records that resolved personal-or-inherited provider/model/thinking
snapshot; it does not mean host-only. Existing-session selection and captured
queue rows remain authoritative and are never rewritten when account or host
defaults change. Provider hydration preserves a captured default until the
catalog can authoritatively invalidate it.

Plan mode is restored independently of model/effort from the latest authoritative
user's canonical parts or exact recorded Plan flag. Native compaction requests,
synthetic `compaction_continue`, and exact synthetic managed provider-recovery
or open-todo wakes do not express a new Plan choice. Newest user info without
parts defers restoration; later canonical hydration may refine an inferred
value. An imperative marker distinguishes inferred values from explicit on/off
toggles and promoted draft choices, which remain authoritative through remounts
until that session is disposed or the UI reloads. The shared plan-intent resolver
gives valid Implement Plan markers precedence over maintenance and stale Plan
metadata. Managed wakes carrying inherited Plan instructions cannot open new Plan revisions.
Provider-recovery wakes following a human Plan request continue that same revision,
including its canonical card source, saved Markdown and proposal notification.
Open-todo maintenance and recovery after a later implementation or ordinary human
request remain excluded; native continuation revisions retain their presentation.
The selected-session projection preserves its reference through assistant
streaming updates and does not subscribe a provider root to message parts.
If the initial tail contains only maintenance/assistant records, the shared
message loader retrieves older pages for the selected session using the server's
opaque cursor. Prefetch remains cheap; selection promotes both ready and pending
prefetch work into this search. Retrieval stops at an authoritative user choice,
10 older pages, 1,000 retained/read records, or 8 MiB of examined records. Repeated
cursors/records, missing parts, exhausted nonempty history, and fetch failures
leave a recoverable Plan-readiness error. The composer exposes Retry and an
explicit local Plan choice also resolves readiness. Owner, generation, directory
store, and selection checks reject stale results and errors.
`captureCurrentSendConfig` and uncaptured core send resolution require that
readiness before choosing Plan. Previously captured queue/retry configs with a
boolean Plan choice remain sendable and keep their snapshots, including automatic
idle dispatch. Known empty user-parts arrays are authoritative; omitted/null user
parts preserve existing data or remain unknown rather than becoming OFF.

## Snapshot materialization non-regression

`materialization.ts` merges bounded HTTP message snapshots into the existing
directory cache; it does not interpret omitted historical messages as deleted.
The merge preserves live streaming text and enforces monotonic same-ID terminal
state: an incomplete assistant snapshot cannot reopen an already terminal
assistant message, and an in-flight tool snapshot cannot restart an already
finalized tool part. Forward progress from incomplete/in-flight state to a
terminal snapshot remains authoritative.

Linked child-session polling in `ToolPart.tsx` uses this same materializer for
both regular polling and its final settlement fetch. A response captured before
a child terminal event therefore cannot regress the newer SSE state or remove
older cached child activity when the response's fetch limit is smaller than the
loaded history.

## History pages without finished tool output

`session-message-loader.ts` `fetchPage` requests every history page with
`toolOutput=omit` (the SDK's `$query_` prefix carries the facade-only
parameter), so a finished `read`/`list`/`webfetch`/`websearch`/`codesearch`
part arrives with an empty `output` plus `outputOmitted: true` and
`outputBytes` (`OmittedToolOutputState` in `tool-output.ts`). Those tools render
as static rows that never show output; an expanded `ToolPart` row with omitted
output renders `OmittedToolOutput`, which calls `loader.loadToolOutput` to
re-read that one message through the full single-message route and merge only
the omitted parts back (`mergeLoadedToolOutput`, other references kept;
concurrent expands share one read). `materialization.ts` applies
`keepFullToolOutput`, so a trimmed page snapshot never replaces a full part
that live events or an expand delivered. Optimistic user parts are never
trimmed. Copy-message text uses text parts only and is unaffected.

## Authoritative session-change attribution

Per-session change badges must not use user-message `summary.diffs`,
session-level additions/deletions, `session.diff`, or patch snapshot parts.
Those records can describe the shared working tree and can include changes made
before or outside the current session.

`sessionChangeAttribution.ts` projects ownership only from completed,
successful, explicit file-tool parts. Paths are normalized relative to the
session directory and outside-repository paths are rejected. Successful shell
tools are represented as `hasUnattributedMutations` because their commands may
change files without providing a trustworthy bounded path set.

`sync-context.tsx` reconciles that projection after relevant live events and
reconnect materialization; `session-message-loader.ts` does the same after
message-page materialization. The dedicated `useSessionChangeAttributionStore.ts` stays
outside high-frequency session/message state. The active badge intersects its
attributed paths with current rich Git working-tree stats, so committed,
reverted, or otherwise clean files disappear without transferring unrelated
workspace changes into the session.

Permanent session deletion clears the exact attribution entry. Directory
disposal clears the directory's entries. Revert boundaries are respected during
projection, so hidden tool parts cannot retain attribution.

Bulk permanent deletion returns successful and failed IDs plus safe structured
failure details (`sessionId`, message, and optional HTTP status). Optimistic
reconciliation restores only genuine failures, so a partial batch cannot
resurrect sessions the server already deleted. Coding Agents surfaces use a
single shared failure reason when one is available and reserve the generic
retry text for mixed or unavailable causes.

## Message pagination and first-page loading

`message-pagination-store.ts` owns the shared pagination record for each exact
`(directory, session)` pair: initialization, loading, retained limit, cursor,
and completion. The selected chat subscribes only to its exact record, so
metadata repair rerenders a cache-only session without exposing unrelated
session loads to chat chrome.

First-page requests from chat, sidebar prefetch, and model restoration are
coalesced by the same exact key. A caller that arrives during an existing load
awaits that request instead of treating `loading` as successful completion.
The retained request limit never falls below the full message page size, even
when a short initial response contains only one turn. This keeps OpenCode's
oldest-record cursor from being mistaken for proof of older history on a later
refresh. Limits may still grow as additional pages are retained in memory.
Session eviction/deletion and directory disposal remove the matching record and
invalidate its load token; late responses therefore cannot recreate retired
pagination state.

## Ownership map

| Layer / Store | Owns | Scope |
|---|---|---|
| child directory stores in `sync-context.tsx` | `session`, `message`, `part`, `permission`, `question`, etc. | One directory |
| `session-ui-store.ts` | Session selection, draft lifecycle, abort prompts, worktree metadata, SDK-facing action entrypoints | App UI state |
| `useGlobalSessionsStore.ts` | Global active sessions, global archived sessions, `sessionsByDirectory` | All opened project/worktree session lists |
| `useManagedOrchestrationStore.ts` | Safe DevRyan-managed task projections and result envelopes | Global, keyed by root session; low frequency |
| `viewport-store.ts` | Scroll anchors, session memory, loading indicators | App UI state |
| `input-store.ts` | Draft input state, attached files, synthetic parts | App UI state |
| `selection-store.ts` | Model/agent/variant selections | App UI state |

`selection-store.ts` retains reversible archive context, but permanent
`session.deleted` events clear every selection keyed by the deleted session:
model, agent, plan mode, per-agent model, and module-local variant choices.
The same store owns a non-persisted Builder handoff-clearance set. A newly
created Builder-first session records clearance before its session selection is
published, and a successful scheduler inspection records clearance before
Builder is committed. This prevents post-promotion hydration from treating a
new session as a restored Orchestrator handoff. Leaving Builder or permanently
deleting the session clears the entry. Builder sends still run the authoritative
scheduler inspection, so clearance never replaces the live safety gate.
Cleanup happens on the authoritative event rather than optimistic delete
initiation, so failed deletes and archived sessions keep their selections.
That same permanent-delete boundary clears the deleted session's persisted
message queue while preserving queues for archived and unrelated sessions.
It clears all seven session-keyed maps in the persisted `contextStore` while
preserving unrelated rows and the global edit-mode fallback. Context usage
microtasks and token-poll timers are canceled before removal so a delayed writer
cannot recreate deleted state; completed work releases its cancellation record.
The exact session's persisted permission auto-accept override is also removed.
Its final `enabled: false` host mirror is serialized after any older
same-session hydration/toggle request, so stale client work cannot recreate
server notification suppression after the host processes deletion.
It also removes the session's persisted composer text and confirmed mentions.
Mounted composers receive that removal synchronously, cancel pending persistence,
and retire the matching target until the target-switch save boundary passes, so
the normal old-target save cannot recreate deleted data. Archive and failed
optimistic deletion do not enter this path. If that authoritative deletion was
initiated by another renderer or runtime, the same boundary synchronously
clears `currentSessionId` only when it still names the deleted session. The
non-throwing optional UI-store ref in `sync-refs.ts` keeps headless sync use
valid and avoids an asynchronous frame where composer/actions target a missing
session. Background-session deletion preserves the current selection, and no
replacement session is guessed.

The same authoritative boundary calls `session-ui-store.ts`
`retireDeletedSession()`. That action cancels exact-session completion timers,
aborts and removes a pending send controller, and retires worktree routing,
creation/abort flags, plan lifecycle, starter context, and pending-changes UI
entries. It also removes the session-owned plan message and delimiter-prefixed
implementation requests from compact persistence, clears a legacy Cursor draft
prewarm record, and removes the exact authoritative worktree attachment.
Unrelated collection references remain stable when their entries do not change.
Archive preserves all of this reversible state.

## Plan proposal persistence

Completed plan proposals are detected from authoritative session/message state
after reduction. The lifecycle marks the proposed indicator immediately, then
uses `lib/plans/sessionPlanPersistence.ts` and the scoped runtime
`SessionPlansAPI` to save the exact detected Markdown
without requiring the chat or `PlanCard` to be mounted. The coordinator
deduplicates same-revision work, protects the latest session pointer from stale
completions, and leaves failures stable until the Plan Card requests an explicit
retry. Web/Electron storage never traverses generic filesystem routes, allowing
managed developers to retain `files: false`.

The compact plan-message state also persists a bounded map of actionable
`proposed` entries keyed by session and source assistant message. Store creation
hydrates that map synchronously, so the sidebar can show Plan Ready before the
session chat mounts. Active-directory bootstrap force-refreshes only those
persisted proposals before revalidating them against authoritative messages;
ordinary idle sessions remain cache-only and inactive directories retain
passive stores. A failed validation preserves the last confirmed proposal,
while implementation, handoff, supersession, and permanent deletion remove or
replace its persisted entry. A valid host `plan-ready` notification likewise
updates lifecycle state before focus and visibility gates suppress native
notification delivery. Persisted-indicator restoration awaits the same plan
save after materializing messages, so a reload also repopulates the in-memory
saved path in the background.

Plan implementation requests use the same authoritative-history rule. The
Plan Card sends a versioned `synthetic: true` action marker containing the
exact source session, assistant message, and plan index. Lifecycle detection
reconciles that marker after live message/part events and after session
materialization, projecting the matching implementation key and implementing
indicator into `session-ui-store.ts`. The local persisted request sets provide
an immediate same-client lock but are not the cross-client source of truth.
Visible and configurable implementation prompt text is never parsed as
lifecycle state, and legacy requests without the marker keep their existing
client-local behavior.

Before reducing an authoritative `session.deleted` event, `sync-context.tsx`
also retires exact `(directory, session)` recovery ownership. It cancels a
queued snapshot retry, invalidates in-flight message, persisted-indicator,
blocking-request, child-session, and prefetch generations, and removes buffered
part deltas owned by the session's indexed messages. Existing materializers
verify their captured map identity or token immediately before committing, so a
response accepted before deletion cannot restore the deleted session, messages,
parts, plan indicators, or retry state afterward. The same boundary clears the
exact abort-retry guard and live-recovery timestamps. Archive does not retire
these owners, so reversible sessions can finish hydration normally.

The delete tombstone is recorded before routing cleanup. Deletion scans every
initialized child store only at this low-frequency lifecycle boundary, removes
the session and its caches from every store that contains it, and then retires
the routing index. This is required because a delete event can omit or report
the wrong directory. The sidebar global/live merge rejects IDs protected by an
active global delete tombstone, so a stale child snapshot cannot append the row
again while authoritative refresh catches up.

Unexpected-abort message reconciliation is owned separately by
`session-actions.ts`. Its exact `(directory, session)` promise identity is
checked after the message response resolves and before snapshot materialization.
Permanent deletion removes only that exact owner, while directory disposal
removes every owner for the directory; late responses therefore cannot restore
deleted messages or write into a disposed store. A reconciliation requested
after deletion is ignored once both the live session and cached message branch
are absent. Archive does not release this reversible recovery work.

## Directory disposal ownership

`ChildStoreManager` is the single release boundary for a directory store. Both
LRU/TTL eviction through `disposeDirectory()` and provider shutdown through
`disposeAll()` snapshot the store, remove it from the registry, run registered
hook-local disposers, and invoke the configured sync ownership callback exactly
once. The currently displayed directory is pinned while mounted, and normal
eviction continues to protect booting, loading, pinned, and blocking-request
stores.

The ownership callback releases all ephemeral directory-scoped resources:

- session prefetch data, in-flight markers, and generation revisions;
- message-loading metadata, optimistic shadow entries, history LRU, background
  trim timers, and materialization state owned by `SessionHistory`;
- pending part deltas, materialization retries, child-session fetches, and
  archived-session offload timers;
- event-pipeline queues and session/message routing-index entries;
- reconnect/activity timestamps, abort guards, toast dedupe keys, and
  imperative SDK/store references on provider shutdown.

Async loaders compare their generation token, promise identity, or child-store
identity before committing. A late request from an evicted directory therefore
cannot write into a replacement store or repopulate a cleared cache. Provider teardown
is deferred by one microtask and generation-checked so React Strict Mode's
development cleanup/restart cycle does not dispose stores still referenced by
mounted hooks; a real unmount still deterministically calls `disposeAll()`.

`directory-disposal.ts` owns the cold-path routing, timer, prefix-clear, and
restart-safe cleanup helpers. These helpers are intentionally used only at
directory lifecycle edges, where bounded scans are acceptable; they are not
part of high-frequency SSE reduction. `event-pipeline.ts` deletes an empty
directory queue after each flush while retaining only a 64-entry LRU of recent
flush timestamps, preserving frame pacing without retaining queue arrays.

## Managed orchestration event routing

`devryan:managed-task`, `devryan:managed-task-removed`, and
`devryan:managed-orchestration-warning` are host-owned synthetic events.
`event-pipeline.ts` normalizes and routes them to
`useManagedOrchestrationStore.ts` before resolving a directory, allocating a
queue, coalescing, or invoking the session reducer. This guarantees that a
managed status transition cannot clone session/message/part collections or be
mistaken for provider-native task activity.

## Session failure classification

`session-failure.ts` persists only a bounded code and renders a fixed message.
`provider_free_limit` (v2 `provider.free-limit`, or Zen's free-tier refusal
matched by `@devryan/shared-runtime/lib/free-tier-rejection.js`) is checked
before the auth and quota branches: Zen answers that refusal with 403, and a
used-up free tier is not the account's paid quota.
For rate-limit, quota and free-limit failures, `sessionFailureRetryAt` turns the
provider's `retryAfterMs` (OpenCode 2.1.2) into an absolute reset time counted
from the notification's time. The completion store persists it as `retryAt`
next to the code, and `SessionFailureNotice` shows "Resets at …" while that time
is in the future. `output-limit` (the step stopped after OpenCode's automatic
continuations) is `output_limit`, with its own message.

Removal events contain only DevRyan task/root/directory/sequence identity and
mirror a successfully persisted host-ledger compaction. The projection store
requires an exact identity match, releases task/result/action leaves, and marks
the removal against every in-flight snapshot so stale snapshot data cannot
resurrect it.

`AppEffects.tsx` owns the initial host-ledger snapshot. `sync-context.tsx` reloads the snapshot after reconnect or a
replay gap. Snapshot requests are scope-deduplicated, so overlapping lifecycle
signals do not create overlapping host work. High-frequency output from the
managed child is still delivered through its canonical OpenCode session and is
not copied into the managed-task event stream.

## Session list rules

### Directory-scoped session list

Use the directory-scoped sync store when the UI needs the live session list for the **current directory**.

Examples:

- current chat/session switching
- per-directory session/message bootstrap
- session/message/part SSE updates

A successful directory `session.list` response is authoritative, including an
empty list. Each request captures the directory's lifecycle revision before
transport. A bounded module-level overlay records later `session.created`,
`session.updated`, and `session.deleted` events; reconciliation applies only
changes newer than the request revision, so a concurrent create/update survives
the snapshot and a concurrent delete wins. Historical cached rows that received
no concurrent lifecycle event are removed instead of being preserved forever.

### Native session lifecycle and fork facts

Session records are `DisplaySession` (`types.ts`): the SDK `Session` plus the
optional native `time.busy`, `time.idle`, `time.viewed`, `outcome`
(`succeeded`/`failed`/`interrupted`) and `fork`
(`{sessionID, boundary: {type: before|through, messageID}}`) the v1 projection
carries. `time.updated` keeps its meaning; lifecycle facts never move it.

- **Decode boundary.** `decodeDisplaySession` / `decodeSessionEventInfo` /
  `decodeDisplaySessionList` (`display-session.ts`) are the only way session
  records from `session.created`/`session.updated` events and REST reads
  (`session.list`, `session.get`, `session.children`, `session.update`,
  `session.fork`, global `experimental.session.list`) enter the stores. A value
  without an `id` string and a `time` object is dropped; invalid lifecycle
  values are dropped; valid records keep their reference.
- **Monotonic merge.** `mergeSessionLifecycle` / `retainSessionLifecycle`
  (`session-recency.ts`): `busy` and `viewed` are max watermarks, `(idle,
  outcome)` comes from the larger `idle` (a tie keeps the stored pair), `fork`
  keeps the first defined value. Every recency gate applies it, including the
  branch that rejects a record older by `updated`, so an older snapshot can
  still advance lifecycle facts: `event-reducer.ts` (`session.created`,
  `session.updated`), `sync-context.tsx` (`handleEvent` no-op gate,
  `reconcileDirectorySessionListSnapshot`, directory `loadSessions`,
  `mergeRecoveredSessionsIntoStore`, reconnect `session.get`),
  `session-actions.ts` (`mirrorSessionIntoDirectoryStore`),
  `session-history.ts` (metadata `session.get`), `session-children.ts`
  (`mergeChildSessions`) and `useGlobalSessionsStore.ts` (list upsert,
  snapshot apply, lifecycle-intent confirmation and replay, `upsertSession`,
  `applyGlobalSessionLifecycleEvent`). Equality checks
  (`areSessionRecordsEqual`, the global store signature, the sidebar row render
  signature) compare the merged result.
- **Authority.** These facts are display metadata. Running state comes only
  from `session.status`, never from `busy > idle`. DevRyan never calls native
  view, so `viewed` never clears unread (owned by `notification-store.ts`).
  The native `outcome` never feeds managed verification. Forks keep a null
  `parentID`; `fork` never changes grouping or the tree.
- **Presentation.** `components/session/sessionLifecyclePresentation.ts`
  formats the last outcome, idle time and (when `idle >= busy`) duration for the
  sidebar idle ring and the header title tooltip. `SessionForkProvenance` shows
  "Forked From <title> (before/through message)", linked only when the source
  is in the principal's live or global session lists.

### Global session list

Use `useGlobalSessionsStore` when the UI needs a **shared global session cache**.

Current consumers:

- `useSessionAutoCleanup.ts`

### Live cross-directory session/status view

Use the sync hooks backed by aggregated child stores when the UI needs **live truth** for sessions or statuses across all initialized directories.

Current consumers:

- `SessionSidebar.tsx`
- `SessionNodeItem.tsx`
- `Header.tsx`
- agent/session activity surfaces using `useAllSessionStatuses()`

### Mutation responsibility

`useGlobalSessionsStore` combines:

1. shared global fetch/reconciliation via `loadSessions()` / `refreshGlobalSessions()`
2. low-frequency `session.created`, `session.updated`, and `session.deleted` SSE lifecycle events
   from every directory, including directories with no child sync store
3. optimistic mutation from session actions, followed by authoritative reconciliation:
   - create
   - title update
   - share
   - unshare
   - archive
   - delete
   - retention cleanup batch archive/delete

This keeps cold/global lists responsive while preserving server authority.
High-frequency background message, part, status, permission, and question events are not mirrored
into this broad store and do not allocate inactive directory child stores.

Remote lifecycle events use a bounded module-level overlay. Creates and updates remain visible until
complete active+archived global snapshots confirm the same membership and equal-or-newer metadata;
deletes remain tombstoned until both complete lists confirm absence. This prevents a global HTTP
request that began before an SSE event from erasing a remote create/archive or resurrecting a remote
delete. The overlay is deliberately outside Zustand state so lifecycle bookkeeping adds no render
subscription boundary.

Manual archive, delete, and unarchive actions use a module-level membership-mutation shadow in
`useGlobalSessionsStore.ts`. `beginGlobalSessionMembershipMutation()` records a versioned intent
and applies the optimistic list change atomically. `settleGlobalSessionMembershipMutation()` clears
failed intents before their original snapshots are restored, while successful intents remain
protected from stale global snapshots. The shadow is deliberately outside Zustand state so it does
not add a render subscription boundary.

A successful intent is cleared only after complete active and archived listings jointly confirm its
target membership: archived sessions are absent from active and present in archived, deleted sessions
are absent from both, and unarchived sessions are present in active and absent from archived. Partial
or failed listings cannot confirm an intent. Per-session versions ensure an older overlapping action
cannot settle a newer opposite action.

Archive and unarchive PATCHes are idempotent, so `updateSessionArchivedTime()` in `session-actions.ts`
retries them (9 attempts, 0.5s→4s backoff, about 23.5s, sized to a measured ~18s OpenCode crash-restart window) on transport errors, 5xx, `restarting`/`retryable`
bodies, and 408/409/423/429. The 409 case is the companion retention gate. This keeps OpenCode
restarts from surfacing as failed archives. The archive cascade skips descendants already known to be
archived, and a 404 on a cascaded descendant (its parent is in the same batch) counts as done. A 404 on
an explicitly targeted session is still a failure. Archive waits up to 15s for a disconnected pipeline
before failing without an optimistic change. Both actions return per-session `failures` so the toasts
can show the server's reason.

`queueGlobalSessionsRefreshAfterMutation()` waits for any refresh that predated the mutation, then
guarantees a new post-mutation refresh. Concurrent completions are coalesced, with another pass queued
when a later mutation completes during reconciliation. Do not replace this with a direct
`loadSessions()` call, because that may reuse a stale in-flight promise.

Directory-store rollback after optimistic archive/delete removal is additive.
`restoreOptimisticallyRemovedSessions()` restores only failed target sessions that
are still absent from the current store. It must not replace a captured session
array: `session.created` or `session.updated` can add a newer target record or
unrelated sessions while the mutation request is pending. Directory-specific
delete uses the same reconciliation helper as batch archive/delete rollback.

Captured Revert delegates cancellation to the server's durable dispatch ancestry;
the UI must not preemptively abort all known descendants. Only an explicit legacy
`session_busy` response triggers the old tree-abort-and-retry flow. Earlier child
dispatches and ancestors of a selected child retain their authoritative activity.

Failed scoped reverts immediately restore the optimistic session marker, message,
and part snapshots, then start a version-owned bounded authoritative message refetch,
including when the session was idle before the
request. A pending revert intentionally suppresses suffix `message.updated`
events, so the pre-request snapshot cannot recover a concurrent turn created by
another client.

While a scoped revert transaction is pending, the shared session mutation guard
rejects sends (including shell, slash-command, and active-subtask routes), undo,
and redo for that session. Confirmed or rolled-back transactions immediately
release the guard; other sessions are unaffected. Send routes recheck this guard
immediately before each transport request, after attachment conversion and
worktree bootstrap, so a revert that begins during asynchronous preflight cannot
be raced by an already-admitted send.

Optimistic message reconciliation uses the echoed client-generated message ID
as its confirmation boundary. Once a REST message page contains that ID, the
fetched message and server-generated part IDs remain authoritative and the
shadow entry is cleared. Client-only part IDs are merged only while the message
itself is absent from the fetched page; requiring server parts to echo those IDs
would reintroduce duplicate optimistic content and retain the shadow forever.

Live activity/status indicators must not depend on this cache. They must derive from aggregated child-store state.

### Active sidebar prompt recency

`session_user_activity` is a low-frequency directory projection containing the
latest visible user-message timestamp for root sessions. It updates when a user
prompt reaches optimistic transport dispatch, including Implement Plan and a
queued prompt whose FIFO turn has begun. History materialization, user-message
events, removals, revert/unrevert, rollback, archive, and deletion reconcile the
same value. Assistant messages, streaming parts, status changes, title changes,
and ordinary `session.time.updated` churn preserve its reference and cannot
reorder the Agents sidebar. Missing historical values are hydrated only for the
active directory; inactive runtimes are never bootstrapped for ordering.

When an authoritative `session.status` event advances a loaded session to
`busy` or `retry`, the sync boundary settles older terminal notification and
completion attention for that session and its loaded descendants. This makes an
in-place root resume equivalent to reopening the root for sidebar read state,
while rejected/stale working events leave the prior error visible. Durable
managed-task failure results remain unchanged; their cards continue to report
the historical attempt accurately.

After both the initial directory status snapshot and session list load successfully,
bootstrap materializes an explicit `idle` status for every listed session absent
from the snapshot. Existing `busy`/`retry` entries are preserved so a newer live
event still wins. This makes an empty authoritative snapshot after an OpenCode
restart settle stale incomplete message history instead of reviving it as live work.

## Session action rules

Session actions live in `session-actions.ts` and are the canonical place for SDK-calling session mutations that affect global session lists.

Rules:

1. If an action mutates session list membership or visible session metadata, update `useGlobalSessionsStore` there. Canonical manual archive/delete/unarchive actions must use the versioned membership lifecycle rather than direct list helpers. Unarchive also removes the archived timestamp from matching loaded directory-store records before awaiting transport so the sidebar cannot prefer a stale live record over the optimistic global membership. Failed requests restore only the exact optimistic objects they still own; a newer event or mutation wins by replacing that reference.
2. If an action targets a session by ID, resolve the **session's own directory**. Do not assume the current directory is correct.
3. `session-ui-store.ts` should delegate to `session-actions.ts` for these mutations instead of duplicating SDK calls.
4. Revert/fork input restoration belongs in `session-actions.ts`; for safe scoped revert, queue the clicked prompt/attachments only after the server acknowledges the revert so failed reverts do not leave the input out of sync with visible history. Revert restoration is keyed to the target session and the composer revision captured when the revert began: navigation cannot overwrite another chat, and a user edit made while the request is pending invalidates the stale restoration. After any scoped-revert failure, roll back immediately and launch (without awaiting) a bounded message reconciliation regardless of the pre-request live status because the pending transaction may have suppressed concurrent suffix events. The reconciliation must retain transaction/directory ownership so a late response cannot overwrite a newer revert or a disposed store.
5. Draft sends must resolve and validate provider/model/agent selection before creating the backend session. A missing model should keep the draft intact and avoid creating an empty chat.
6. A foreground send must always target a real session ID. If the UI has no current session and no open draft, `session-ui-store.ts` creates and selects a normal session before optimistic send/routing; never route a prompt with an empty session ID.
7. Backend session creation retries only the explicit pre-creation `503 OpenCode is restarting` response. Managed ownership registration retries happen server-side against one provisional OpenCode session; `503 identity_unavailable` with `retryable: false`, arbitrary 5xx responses, and ambiguous transport failures must preserve the draft without replaying the non-idempotent create request.
8. Automatic session titles have exactly one owner. Standard-provider sessions are created without a title, then the host-side standard title runtime in web/Electron generates the authoritative result after an accepted proxied prompt. It tries the live free Zen pool before an isolated selected-model helper, projects a valid title immediately through `session.updated`, and persists it only at a provider-safe lifecycle point. The sync layer never persists or displays a prompt-derived fallback for ordinary placeholders; it preserves a meaningful projected/manual title when a later canonical snapshot still contains a placeholder, while any later meaningful canonical title wins. Header/sidebar first-message subscriptions are limited to the narrow Cursor provider-error compatibility path. Cursor sessions remain owned by the separate Cursor title runtime, and explicit custom draft titles remain authoritative for every provider.
9. `session-actions.ts` resolves the UI store through the registered reference in `sync-refs.ts`; `session-ui-store.ts` registers the completed Zustand store after initialization. Authoritative deletion may use the optional ref read to invalidate an exact selected session synchronously, while headless consumers no-op when no UI store is registered. Tests that need a narrow UI store must register and release that reference instead of replacing the entire `session-ui-store` module, because Bun module mocks are process-wide and can leak into later chat-flow suites.
10. When session creation has an explicit directory, that requested directory is the UI routing authority even if OpenCode returns an equivalent filesystem alias (for example `/tmp/project` as `/private/tmp/project`). Keep the returned value on the session as server metadata, but register/select the explicit path and expose it through the narrow per-session routing hint so every live consumer uses one child store.

Examples of global-store updates performed in `session-actions.ts`:

- `createSession()` -> `upsertSession(session)`
- `updateSessionTitle()` -> `upsertSession(result.data)`
- `shareSession()` / `unshareSession()` -> `upsertSession(result.data)`
- `archiveSession()` -> `archiveSessions([id], archivedAt)`
- `deleteSession()` -> `removeSessions([id])`

Session summary updates are monotonic by finite `time.updated`, falling back to
finite `time.created`. Only strictly older records are rejected; equal or
incomparable timestamps remain eligible. The sync handler performs this gate
before cloning any directory-store branch, the reducer repeats it at its
mutation boundary, and global upserts use the same comparator. Successful
direct title updates are mirrored into the exact loaded directory child store
and the global snapshot, both freshness-aware, so a delayed SSE or REST echo
cannot restore an older title or archive state.

URL routing resolves a session directory dynamically from live routing hints
and then the global active/archived snapshot, including parent lineage for
no-directory children. Cold deep links retain their original
session/tab/settings/diff parameters while metadata is loading and reconcile
once an authoritative directory appears; they never bind an unknown session to
the ambient current directory.

Cursor ACP title repair is a narrow sync-side exception: `sync-context.tsx`
observes live idle/message/session events and calls `session-actions.updateSessionTitle()`
only when a `cursor-acp error:` title or generated `New session - <ISO timestamp>`
title is stale and the live session has completed assistant output or mutation
evidence. Genuine provider failures without completion or mutation evidence keep
their error title.

## The golden rule

When creating a draft for `applyDirectoryEvent` (`event-reducer.ts`), **only clone the state fields the event will mutate**. Never spread all fields eagerly. `handleEvent` in `sync-context.tsx` takes the draft from `createEventDraft` in `event-batch.ts` (or from the streaming batch, which uses the same function) and then runs the reducer on it.

```typescript
// WRONG — clones everything, breaks referential equality for all subscribers
const draft = {
  ...current,
  session: [...current.session],
  message: { ...current.message },
  part: { ...current.part },
  permission: { ...current.permission },
  // ...
}

// RIGHT — only clone what this event type touches
const draft = { ...current }
switch (event.type) {
  case "message.part.delta":
    draft.part = { ...current.part }
    break
}
```

## Why this matters

Zustand skips re-renders when a selector returns the same reference (`Object.is`). If you spread `session: [...current.session]` but the event only modifies `part`, the `session` array gets a new reference. Every component using `useSessions()` re-renders for nothing.

During streaming, `message.part.delta` fires ~60 times/sec. Eagerly cloning all fields caused every subscriber in the entire app to re-render 60/sec — a 10x overhead. Targeted cloning reduced MessageList renders from ~1972 to ~296 per session.

## Event → field mapping

Keep this in sync with `createEventDraft` in `event-batch.ts`:

| Event type | Fields to clone |
|---|---|
| `session.created/updated` | `session`, `revert_transaction`, `permission`, `todo`, `part` |
| `session.deleted` | (none — `handleEvent` removes the session from every child store itself and never reaches the draft) |
| `session.diff` | `session_diff`, `session` |
| `session.status/idle/error` | `session_status` |
| `todo.updated` | `todo` |
| `message.updated` | `message`, `part` (completing an assistant message normalizes its stored parts) |
| `message.removed`, `message.part.updated` | `message`, `part` |
| `message.part.removed/delta` | `part` |
| `vcs.branch.updated` | (none — the reducer assigns a new `draft.vcs`) |
| `permission.asked/replied` | `permission` |
| `question.asked/replied/rejected` | `question` |
| `lsp.updated` | `lsp` |

A reducer that writes a slice not cloned here replaces it with a new object
instead of mutating it, as `session_user_activity` is replaced for an accepted or
removed root user message (`session-user-activity.ts`) and for an archived session
(`event-reducer.ts`).

`question.asked` stores the projected request unchanged, including the optional
typed hints (`input`, `required`, `minItems`/`maxItems`), `external` links and
an MCP elicitation's `source`. An elicitation arrives under the session its MCP
call belongs to, never `global`. `QuestionCard` validates typed answers with
`questionCardInputs.ts` before submit. A link opens only on click through
`openExternalUrl` (http/https only), and "I've Completed This" sends the
acknowledgement. Skip becomes Decline for an elicitation and cancels it.
`PermissionCard` shows an MCP tool approval's server, tool and bounded,
collapsible input JSON (`getMcpPermissionDetails`).

## Adding a new event type

1. Add the case to the event reducer (`event-reducer.ts`)
2. Add a corresponding case to the switch in `createEventDraft` (`event-batch.ts`) that clones **only** the fields your reducer writes to
3. If your event fires frequently (more than a few times per second), verify that unrelated components don't re-render — check with the stream perf counters

## Synthetic status events

Server compatibility events named `devryan:session-status` are normalized in `event-pipeline.ts` before routing and coalescing. The normalized event uses the canonical `session.status` type with `properties.sessionID` and a `properties.status` object. This keeps reducers, routing keys, and coalescing on the same path as OpenCode-native status events.

## Completion vs active work

Completion indicators combine an authoritatively idle lifecycle record with unread state; neither historical messages nor unread notifications create green by themselves. Green is restricted to an idle background session with a terminal visible summary, no active tools, blocking requests or running managed children, and unread completion. Open todos withhold green only for Builder, whose open todos trigger an automatic continuation; a turn another agent ends with blocked todos is complete. The active session never renders green, and selecting a session synchronously marks its root/descendant notifications viewed and clears settled normal/completed-plan indicators. Pending questions retain their blocking presentation. For all other states the precedence is active work (neutral spinner), idle proposed plan (yellow), unread error, then idle unread completion (green).

Successful normal/implementation completion supersedes older error attention in the shared notification index. A root may resolve its loaded descendants' errors; a child resolves only its own. The sync layer captures notification references before asynchronous lifecycle detection and resolves only those in the same directory/scope with timestamps strictly before the assistant's finite completion timestamp. Missing or tied timestamps remain conservative; delayed/repeated completion cannot resolve later errors. Error records retain their contents and viewed flags, with an in-memory `resolvedByMessageId` recording the successful response; unread counts remain unchanged, but resolved errors no longer drive session/project red indicators. Resolution is blocked by active descendants, permissions/questions, provider recovery, enforcing host recovery, and active/manual-recovery managed tasks. Failed assistant messages and manual aborts do not settle successful completion. No new persisted notification format or server event is introduced.

Proposed-plan and unread-completion state are restored after startup from authoritative materialized messages. Restoration is narrowed by the persisted session-to-plan-mode-message ownership map and compact completion identity/read records, processed sequentially per directory, and re-runs normal lifecycle detection after each snapshot load. Only completion identity, directory/session/message IDs, timestamp, and read state are persisted; provider errors and response content are not. This avoids treating arbitrary historical output as active while preserving yellow/green background indicators across reload and reconnect.

Authoritative permanent deletion removes only the deleted session's notification rows, rewrites compact completion persistence, and delegates to the session UI retirement action to cancel pending normal/plan completion-settlement timers before they can repopulate indicator state. Archive remains reversible and preserves those completion records and timers.

Plan revision and actionability remain derived from canonical message history rather than a second ledger. Plan-mode user turns are ordered by their canonical user message IDs/turn projection, assistant sources attach through `parentID`, and completed plan cards receive monotonic versions. A newer plan-mode user turn immediately supersedes older cards even before its replacement card is complete; history remains visible, but only the latest completed and unimplemented source is actionable. Unchanged plan trace indexes preserve reference identity while text streams.

Assistant completion and session idleness are separate lifecycle edges. A terminal assistant message, including final text and completed tool rows, never converts `busy`/`retry` to `idle` and never retires streaming ownership. Only authoritative idle (`session.status: idle` or `session.idle`), confirmed abort cleanup, or `session.error` ends working state. A terminal message may trigger a targeted status refresh, but the refreshed status remains the source of truth. `time.completed` is terminal evidence only when it is a finite positive timestamp; optimistic messages omit it entirely.

Streaming ownership, the Stop action, and the shared working-status shimmer remain active for the full authoritative `busy`/`retry` period. This includes the finalization tail after visible final text or completed tools arrive but before idle. An explicit idle status immediately retires the exact session's streaming ownership; historical incomplete message shells cannot override it.

Accepted `busy`/`retry` status is treated as a new-work edge. When the sync store still contains `busy`/`retry` after reducing a status event, `sync-context.tsx` clears pending and visible completion indicators for that session. Delayed completion timers in `session-ui-store.ts` also re-check live status before writing so a green dot cannot appear after the session has started working again.

When OpenCode emits `message.part.updated` before the owning `message.updated`, the reducer may insert a provisional assistant message so live output renders immediately. This is intentionally narrow: reasoning parts preserve the existing provisional path, while text/tool parts only provisionalize for an actively busy/retrying session. The real `message.updated` later replaces the provisional message by ID; the lightweight no-op gate compares `parentID` so a non-terminal owning update cannot leave the provisional assistant orphaned. Buffered `message.part.delta` events replay once the part exists.

## Active-session recovery watchdog

`sync-context.tsx` tracks the last observed `session.status` and semantic message/part output event per `directory + sessionID`. A 5-second watchdog checks only the active viewed session; when that session remains `busy` or `retry` without fresh activity for 20 seconds, it runs a targeted reconnect resync for that session only. Successful probes retain the normal 15-second cooldown but continue while the authoritative state remains unchanged; transport success alone is not execution progress. Failed probes use a 15/30/60-second bounded backoff. Duplicate `busy` statuses do not reset semantic-output age, while retry-status changes still count as retry-loop activity.

After five minutes of semantic silence, an unchanged authoritative resync becomes actionable for two exact trailing root-assistant shapes. An identified tool call in `pending + input:{} + raw:""` remains an explicit **Stop & Retry** action. An initial shell containing only `step-start` plus one empty reasoning/text part is inert and is stopped automatically. Both paths perform another authoritative resync and exact fingerprint check before aborting; a resumed or replaced stream wins the race and remains running. A confirmed abort opens the existing manual model-recovery card anchored to the authoritative user message, and DevRyan never resends a recovery prompt automatically. Non-empty or previously productive inference, partial input, running/final tools, terminal assistants, provider retries, permission/question blockers, managed dispatches, and active managed children are excluded. Any semantic event, terminal status, session switch/deletion, or directory disposal clears the low-frequency stall record. Confirmed stalls also emit sanitized operational journal marks containing only identity, source, and elapsed duration.

Running `bash`/`shell` calls use a separate low-frequency observation record because a long tool call is not evidence of a provider failure. The record preserves exact session/message/part/call identity plus first-observed and last-activity timestamps. The status row shows elapsed time immediately; after ten minutes without a semantic update, the watchdog confirms the same call through an authoritative resync and offers a user-controlled **Stop** action. Stop rechecks identity once more before the existing confirmed abort, never kills work automatically, never retries, and never opens model recovery. Progress clears the warning and restarts the silence window; completion, replacement, blockers, session lifecycle cleanup, and directory disposal retire the record. Confirmation emits one sanitized `renderer_long_running_tool_confirmed` mark containing only tool name, source, and elapsed duration.

Reconnect recovery treats its status response as a snapshot, not a live event.
For every candidate it captures the complete current status before requesting the
snapshot and merges the response only while that baseline is unchanged. Because
the same snapshot is reconsidered after message and blocking-request recovery,
that second merge uses a new post-merge baseline. A newer live status event in
either async window therefore remains authoritative; unchanged candidates still
receive the authoritative status snapshot without message-based settlement. All baselines stay
scoped to the existing `directory + sessionID` candidates.

## Finalization presentation

`session-presentation.ts` holds only loaded directory/session presentation. The
existing `devryan:session-activity` event and `/api/session-activity` snapshot
carry a server epoch, monotonic presentation revision and a nullable Finalizing
record bound to the original user and assistant. Native records require their
actual step and attempt identities; Cursor records use their owned run generation
and may have null native step/attempt identities. Snapshot hydration uses a
captured baseline so newer live updates win, including explicit clears.
Production reconnect callers also supply `resyncDirectoryAfterReconnect`'s
`options.isCurrent` child-store ownership fence. Optional presentation hydration
runs in the background and cannot delay canonical resync, Stop or recovery.

The status row shows Finalizing only while authoritative status is busy and the
record matches the current user turn. Retry, blockers and restoration retain
their precedence. New user input, idle/error, deletion and directory disposal
clear the projection. This state never changes Stop, queue, approval, recovery
or watchdog authority and never derives completion from tool receipts or history.

## Manual provider recovery and stop-during-retry guard

Subtask composer sends preserve the agent assigned by the child's original user
message. A later continuation cannot silently replace that child identity with
the globally selected primary agent; root sessions continue restoring their
latest user-selected agent and model. When a same-child Model Recovery appends a
new user record, the composer combines that stable specialist identity with the
latest authoritative provider/model/variant, applies the four fields together,
and scopes the child-session lookup by directory. This restoration waits for the
message list itself, not full assistant-part materialization, because a failed
provider turn can legitimately leave an empty assistant shell in history.
Reopening the recovered child therefore shows Oracle (or the assigned
specialist) beside the selected recovery model and thinking level instead of
inheriting the previously viewed session's agent.

OpenCode ignores `session.abort` while a session sleeps between provider retry attempts (out of usage / rate limit) and keeps emitting `session.status: retry` — it never emits `session.idle`/`session.error` from inside the loop. `abort-retry-guard.ts` makes a manual Stop stick:

- Every user-initiated abort path (`abortCurrentOperation`, queued-send interrupt, archive/delete pre-abort, revert/unrevert) registers a per-session guard via `registerManualAbortGuard`.
- An unguarded provider `retry` remains authoritative so OpenCode can apply its retry policy, except when a root session reports a definite shared usage-limit classification. That case receives a confirmed abort immediately and creates the same explicit recovery record. Child sessions are excluded by authoritative `parentID` and continue through managed-task recovery.
- The guard starts with a 60-second base window. When the stopped status is `retry`, it is seeded from the authoritative `attempt`/`next` identity and remains active through that normalized retry target plus the same settlement window. New retry identities can advance the deadline, while duplicate relative deadlines reuse their first normalized target instead of sliding forever.
- While active, `filterSessionStatusThroughAbortGuard` coerces incoming `retry` statuses to `idle` (live event reduction, reconnect status merge, and directory bootstrap snapshots all route through it) and schedules bounded, debounced re-aborts (max 3) so the server loop is cancelled when its next attempt creates an abortable in-flight request. Snapshot filtering preserves the original status-map reference when no guard changes a value.
- Streaming derivation does not retain an incomplete assistant shell across that guarded `idle`; explicit idle is authoritative, so the composer unlocks without consulting historical message completion.
- After a successful reconnect/bootstrap status snapshot, every listed session omitted from that snapshot is materialized as authoritative `idle`. Bootstrap explicitly settles any pre-existing streaming ownership for those sessions first, so a historical incomplete assistant shell cannot survive the snapshot as live activity or leave a plan card finishing forever.
- The guard clears on authoritative idle (`session.idle`, `session.error`, idle `session.status`), on any new local send (`optimisticSend`), and when an authoritative user message advances the cached user-turn boundary and proves that another connected surface started new work. Historical replay into an empty or newer cache cannot clear it.
- `useProviderErrorRecovery` creates root-session recovery records after an authoritative active-to-idle transition ends with a matching retryable terminal assistant error. On first observation after reconnect, authoritative idle plus a trailing incomplete root response also becomes an explicit interrupted-response recovery instead of historical live activity. A definite provider usage limit is stopped on its first live retry; other transient stream retry loops are stopped only once they reach three attempts and have also run for five minutes (`MAX_TRANSIENT_PROVIDER_RETRY_WINDOW_MS`), because OpenCode 2 bounds its own transient retries; the loop is tracked per active user message by a non-decreasing attempt count, since OpenCode reports busy before each retried send. DevRyan first receives a successful abort acknowledgement, then offers the same explicit recovery card. Manual recovery waits for guard settlement before sending the captured provider/model/agent/variant, preventing an explicitly stopped retry loop from overlapping the replacement turn; no recovery is resent automatically. A newer authoritative user turn clears an older recovery record, and the retry action performs the same final check so stale cards disappear without surfacing a misleading “failed turn is no longer available” error.
- When the current retry deadline plus its settlement window expires without idle, live server state wins again — the guard never permanently masks real activity.

`abortCurrentOperation` first cancels the active top-level DevRyan-managed tasks for the parent session with scheduler cascade enabled, then aborts the parent OpenCode session. This stops queued and running managed descendants without emitting cancellation tool calls into chat. It additionally settles a local `retry` status to `idle` right after the abort request (narrow optimistic transition mirroring `revertToMessage`); guarded streaming derivation completes the stopped assistant shell so the input and model picker unlock immediately. If the abort started from `retry` and the provider races the next attempt to `busy` before acknowledging it, the same narrow transition settles that raced state. An abort that started from ordinary `busy` still waits for the authoritative idle event.

Direct steering and queued **send now** share the same successful-abort path and record abort display reason `steered`; the explicit Stop action remains `manual`. Send-now performs the steer before claiming the queue, then atomically flushes every claimed item FIFO. Natural idle auto-send never aborts and waits for the pre-existing user turn to have a terminal, parent-correlated assistant response before its first send. Before every later item, the flush likewise requires a terminal assistant message whose `parentID` matches the prior queued transport message ID while live status is idle; an early idle event cannot advance the queue. Queue rows capture a stable queue-item ID, session directory, provider/model/agent/variant/plan mode, and attachments at enqueue time. An OpenCode-compatible, time-sortable transport message ID is assigned immediately before each individual FIFO dispatch—after the preceding assistant turn—and is then preserved across rollback and ambiguous retries. Later, unattempted claimed rows remain without a transport ID until their turn; legacy queue-time IDs without dispatch scope are refreshed before dispatch. Missing directories use the authoritative session lookup.

Plan mode reaches the model through the synthetic plan-mode preface. The prompt transport resolves only provider/agent tool overrides (`resolveProviderPromptTools`) before every primary fetch attempt, including queued sends and retries; Plan Mode adds no tool overrides of its own.

If an auto-send fails while the transport disconnects, the claimed rows are restored with their dispatch identity intact. The queue hook never dispatches while disconnected and grants that restored idle queue exactly one new attempt on the authoritative disconnected-to-connected edge. A WS-to-SSE switch preserves the current connection state because selecting a fallback transport does not prove that it connected. The SSE SDK also constructs its stream wrapper before opening the response, so SSE publishes recovery only after its first parsed or yielded event; an error response cannot create a transient connected pulse. A steady connected state is not a retry signal, so persistent validation, authorization, or provider failures cannot create an automatic retry loop.

## Cross-runtime handoff context

`sendMessageToSession` (`session-ui-store.ts`, `buildCrossRuntimeHandoffPart`) prepends one synthetic text part only when a send crosses the OpenCode/Cursor boundary; same-backend model changes continue native session history. The part carries the newest contiguous source-backend user/assistant messages with visible text, bounded by `CROSS_RUNTIME_HANDOFF_MAX_MESSAGES` (8 messages), `CROSS_RUNTIME_HANDOFF_MAX_TEXT_CHARS` (1,400 characters per message, then `[truncated]`) and `CROSS_RUNTIME_HANDOFF_MAX_CHARS` (6,000 characters total).
Budget goes to the newest messages first and the result is presented chronologically; dropped older context is flagged with `CROSS_RUNTIME_HANDOFF_OMISSION_MARKER`. Synthetic parts are never reused as source material for a later handoff. Regressions live in `session-ui-store.send.test.ts`.

## Session history loader

`SessionMessageLoader` is created once by `SyncProvider` and owns first-page,
older-page, stale-tail, prefetch, optimistic-shadow, and in-flight state for a
normalized `(directory, session ID)` key. Metadata and the first message page
start concurrently; metadata failure never blocks a valid message snapshot. The loader materializes a page once after any adaptive expansion, so
catch-up never replays historical events through the live reducer.

With `sessionFastLoadEnabled`, web/Electron starts at 50 records and expands to
100 then 150 only when a cursor remains without a user-turn boundary. Disabling the non-persisted flag keeps the same
correctness owner but restores a 200-record first request and disables intent
prefetch. Explicit Load Older pages remain 200 records.

Renderable snapshots are stale-while-revalidate for 15 seconds. A stale reopen
paints from memory immediately and merges a 30-record tail refresh while
preserving the established older-history cursor. Generation and child-store
identity guards prevent deletion, directory disposal, and rapid switching from
accepting late results. Selected-session hydration does not invoke the broad
focus/reconnect recovery path; only an actually incomplete trailing assistant
turn may request that recovery.

`SessionHistory` (`session-history.ts`) is the provider's single history owner
around that loader, exposed through `useSessionHistory()`. It owns session
metadata hydration, the two-level cache LRU (30 directories,
`SESSION_CACHE_LIMIT` sessions), the debounced background trim, archived
offload timers, and materialization state for every managed directory, keyed by
exact `(directory, session ID)`. `useSync()` is a stateless view over it, and
sidebar rows read the owner directly, so mounting or unmounting consumers in any
order acquires and releases nothing. `session-materializer.ts` is the module
entry point that session actions and live events use outside React.

Only explicit loads (`ensureRenderable`, `loadMore`, `ensureFirstPage`) may
create a passive child store. Archiving, unarchiving, offload, timers, cleanup
and late responses read existing stores only, so a retired directory is never
re-armed. The in-flight metadata request is the publication fence: offloading
history drops transcript caches and fences pending metadata but keeps the
session summary; retiring a deleted session also drops its LRU membership,
materialization state and archive timer; directory disposal releases all of
it. Sidebar export loads the root and every child through the row's directory,
fails when a session cannot be made renderable instead of exporting partial
history, and counts each failed child with its descendants as skipped.

Intent prefetch is active-directory-only, one request at a time, and limited to
six queued targets. Rows start exact-session work on pointer-down/click, hover
after 180 ms, keyboard focus immediately, and settled neighbors after 600 ms.
Only two non-active prefetched snapshots are retained on web/Electron. No directory-wide runtime bootstrap is performed by prefetch.

The open session is bounded too. When its transcript has not changed for 3
seconds while the reader is pinned to the end (`useChatTimelineController`),
`SessionHistory.trimViewedSession` keeps the newest 10 prompts, fewer when they
exceed 300 records, whole turns only and always the newest prompt. It refuses
busy or retrying sessions, unanswered permissions or questions, an unfinished
assistant (a stream gap), a revert marker or revert transaction, an optimistic
send and any page load in flight. Native cursors are opaque and cannot point into
history that arrived live, so `SessionMessageLoader.trimToTail` records the
oldest retained message as `tailAnchorMessageID` instead of a cursor. The next
Load Older walks pages from the newest (at most 10) to the page reaching below
that anchor, prepends it (retained records are skipped) and resumes normal
cursor paging. A forced first-page load clears the anchor. Independently, the
mounted transcript window holds whole turns sized in rows (each prompt plus
every tool call, text and reasoning part; `TURN_WINDOW_DEFAULTS` in
`components/chat/lib/turns/constants.ts`), so one orchestrator turn with
hundreds of tool rows no longer counts as one of ten.

`useSessionMessageLoadState(sessionID, directory)` is the exact reactive leaf
for status, loading kind, error, resolution, retained limit, cursor,
completeness, and update time. Opt-in performance metrics cover navigation to
first-visible frame, requests, retries, payload sizes, and materialization; no
directory, session ID, or message content is emitted.

## Selector hygiene

Session metadata has an additional subscription boundary. `useSession()` and
`useSessionDirectory()` subscribe only to the `session` branch of the relevant
directory stores; message, part, status, permission, and question events do not
notify them. Cross-directory reads use
`ChildStoreManager.subscribeSessionLists()` instead of the all-state channel.
`useSessionDirectory()` returns the directory primitive directly, so a title or
timestamp replacement for the same session cannot repaint Markdown/tool leaves
whose effective directory is unchanged.

`useSessionChildren(parentID, directory)` is the canonical direct-child
projection for mounted chat/task rows. It returns its previous array when child
membership, ordering, and child object references are unchanged, even if an
unrelated session is created, updated, or deleted. Use `useSessions()` only for
surfaces that genuinely render or rank the full structural list; do not scan it
from message, tool, permission, question, or selection leaves.

Select leaf values, not containers:

```typescript
// WRONG — returns entire Map/object, new reference on any mutation
useDirectorySync((s) => s.permission)

// RIGHT — returns the value for one key, stable unless that key changes
useDirectorySync((s) => s.permission[sessionID] ?? EMPTY)
```

Same applies to `useStreamingStore` — select `.get(key)` not the Map itself.

## Store splitting pattern

### Why split

A single Zustand store with N properties means every subscriber's selector re-evaluates on every state change — even if the change is unrelated to what that subscriber reads. During streaming, `sessionMemoryState` updates ~60/sec. Before the split, all 68+ `useSessionUIStore` subscribers re-evaluated on each update. After splitting into focused stores, only `useViewportStore` subscribers (2-3 components) re-evaluate.

The optimization multiplies with targeted event cloning: fewer new references per event × fewer subscribers per store = dramatically less work per SSE frame.

### The stores

| Store | Owns | When it changes |
|-------|------|-----------------|
| `session-ui-store.ts` | Session selection, draft lifecycle, abort, worktree, SDK actions | Session switch, draft open/close |
| `input-store.ts` | Pending input text, synthetic parts, attached files | User typing, file attach, revert/fork |
| `selection-store.ts` | Per-session model/agent/variant choices | Model/agent picker |
| `viewport-store.ts` | Scroll anchors, session memory state, sync status | Streaming, scroll, session switch |

### Rules for new UI state

1. **Never add to `session-ui-store`** unless it's session selection, draft lifecycle, or abort state
2. **Group by change frequency** — state that changes during streaming (viewport, memory) must not live with state that changes on user action (selections, input)
3. **Group by subscriber set** — if only 2 components read a value, it should be in a store that only those 2 components subscribe to
4. **Prefer a new store over growing an existing one** if the new state has different subscribers or change frequency
5. **Cross-store reads use `.getState()`** — actions in one store that need to read another store call `useOtherStore.getState()` (imperative, no subscription)

### Anti-patterns

```typescript
// WRONG — stuffing unrelated state into one store
const useEverythingStore = create(() => ({
  voiceMode: "idle",
  scrollAnchor: 0,
  selectedModel: null,
  pendingInput: "",
  // 20 more fields...
}))

// RIGHT — separate stores by concern + change frequency
const useVoiceStore = create(() => ({ voiceMode: "idle" }))
const useViewportStore = create(() => ({ scrollAnchor: 0 }))
const useSelectionStore = create(() => ({ selectedModel: null }))
const useInputStore = create(() => ({ pendingInput: "" }))
```

### Reducer lookup measurement

Part snapshot and delta handlers reuse one owning-message lookup for assistant normalization. The exact-session presence check remains separate from legacy unscoped lookup so incomplete-snapshot recovery is unchanged. `bun run perf:reducer` measures this path without rendering. The session-branch subscription test uses a real Zustand store to reject unrelated notifications and verify unsubscribe.

## Captured thinking selection

Coding Agents keep three internal values: `undefined` inherits the agent setting,
`null` captures provider default, and a validated nonempty string captures an
explicit effort. Send resolution freezes inheritance before enqueue or transport;
draft JSON, draft-to-session promotion, context selection maps, queued rollback,
and manual retry preserve `null`. Only missing legacy queue configuration may
use a current fallback. New chat captures (`captureCurrentSendConfig` and `resolveCurrentDraftSendConfig`)
apply the chat-only native-level policy after inheritance: Medium when supported,
otherwise the lower middle level. So do a new draft's first send and Implement
on a plan card (`resolvePlanImplementationVariant`): in the 2026-10-28 QA the
composer showed Medium while a new draft sent the provider default. Draft
activation resolves the same per-agent model selections as a send, but restores
the variant as stored: the live configuration keeps `null` for the provider
default, and only the send capture names it. Stored defaults, canonical restoration and
already-captured queue/retry configurations keep their existing semantics; the
normalizer never rewrites historical messages or previously captured rows.

The native OpenCode transport maps captured `null` to its verified empty-variant
wire contract, while missing values remain omitted. Restoring a canonical empty
variant returns `null`, so reopen cannot silently inherit a later agent setting.
Global agent overlays and account settings retain their existing schemas.

The selection owner remembers the last successfully restored canonical user
choice for each session in memory. `ModelControls` checks the complete user,
agent, model and variant identity before restoring history, so responsive
remounts and A→B→A navigation cannot overwrite a newer unsent choice with the
same historical record. An explicit model or effort choice additionally retains
an unsent selection intent, so delayed user parts cannot reveal a different old
choice and replace the composer. A subsequent explicit agent change refreshes
that pending intent from the resolved send configuration. `optimisticSend`
releases it only after successful transport of the matching choice; a failed
send, a different queued snapshot, or a newer pick during transport retains it.
New or refined canonical records become eligible after that matching send;
unavailable models are not marked restored. These imperative markers do not
publish store updates, reset on full reload, and clear with permanent session
selection deletion. Archive preserves them with the other reversible choices.

Native flattened user `providerID`/`modelID` fields restore the same exact choice
as nested SDK user models; nested tuples retain precedence without mixing
fields. They preserve the recorded choice while catalog discovery completes
rather than substituting a startup default. Authoritative
`devryan:provider-catalog` events carry only the provider ID, accepted
directory and `source: sdk`; `provider-catalog-recovery.ts` refreshes the matching
visible configuration scope outside transcript stores. Concurrent invalidations
coalesce. A forced read uses existing load tokens to fence any older fallback
response still in flight. Fallback/error events, other directories and disposed
pipelines cannot trigger this refresh; assistant deltas never poll catalogs.

Claude has no such event. Its models come from Claude Code and reach the catalog
several seconds after the claude-agent connection exists (about 11 s on a first
launch), so a catalog read in that window lists none. After every committed
catalog load `useConfigStore.loadProviders` calls `claude-catalog-recovery.ts`:
when the scope lists no Claude model and `/api/provider/claude-agent/status`
reports `connected`, it re-reads that scope on a bounded schedule (33 s in
total) until the models are listed. One cycle runs per scope; its own reloads do
not start another, and a failed or refused status read starts none. Settings →
Providers refreshes both the global catalog it shows and the active directory's
catalog the composer picker reads, on open and after Claude connects or
disconnects.

`ModelControls.hydration.test.tsx` mounts the real controls with real config,
selection and directory stores. Native button events exercise delayed parts,
session switching/remounts, explicit Default, model changes and the actual
optimistic dispatch boundary with controlled transport promises.

Session error notifications persist only bounded classifications and safe display text alongside completion read state. Raw exception stacks and provider bodies are never persisted. Viewing a session does not resolve its failure notice. A newer canonical user turn (including a Plan retry) supersedes proven older same-session failures; live user parts and canonical history pages provide this authority, while optimistic rows and synthetic maintenance wakes do not. Persisted owning user IDs/server timestamps avoid comparing server chronology with renderer receipt clocks. Legacy keyed failures can use canonical history order; uncorrelated legacy notices and uncorrelated delayed error events remain conservative until successful completion. A newer authoritative successful completion also resolves captured older failures.

`native_slim_retry_primary_fenced` is the bounded `execution_recovery_unavailable`
classification, retained across notification persistence. The notice and assistant
error renderer explain that automatic recovery could not verify task execution;
they do not attribute this ownership failure to provider authentication or offer
an unverified retry. The original provider error remains a separate canonical
failure when the host declines automatic fallback.

## Stop confirmation

Parent Stop dispatches the native abort and managed descendant cancellations
concurrently, then awaits both within the existing eight-second confirmation
budget. Managed store actions retain errors rather than rejecting; the action
checks those errors before confirming the whole tree. A child failure or timeout
reports a partial stop and retains the confirmed parent interrupt. Repeated Stop
also includes tasks still cancelling. Failed archive operations continue to roll
back their optimistic UI membership changes.

## DevRyan names

Every stream the UI opens asks for `devryan:*` event names; `lib/eventTypes.ts`
`canonicalEventType` maps an older host's `openchamber:*` alias at the pipeline
entry (`normalizeEventType`), the `/api/devryan/events` envelope parser and the
managed-task store, so consumers compare only `devryan:*`. Browser storage keys
are `devryan`-prefixed; `lib/legacyStorageMigration.ts` (imported first by every
web entry, and mirrored by the inline script in `packages/web/index.html`)
copies each `openchamber`-prefixed key once before stores hydrate and keeps the
old key. IndexedDB names are unchanged.

Session mutation failures retain native `code` and `retryable` fields alongside
message and available HTTP status. Archived deletion restores only failed
members after optimistic removal. Sidebar bulk selection and deletion dialogs
retain failed targets after partial success; deletion feedback displays up to
three distinct failure reasons so a mixed failure does not hide every cause.

## Copy of the desktop page's own state

`page-state-copy.ts` copies what only the page stores (drafts, unsent text, attachments, queued messages, inline comments, pins and group layout, shortcuts, Browser tabs, spoken-reply settings) to `/api/page-state`, so that the app that replaces this one can read it once. It runs in the desktop shell only; a browser uploads nothing.

- **One way.** The page never reads a copied value and nothing waits for the copy. Its only own entry in page storage is `devryan.page-state-profile`, a random id. Nothing here may change a store, the composer, the queue or a send.
- `getSafeStorage()` and the composer attachment storage report each change by key; `isCopiedKey` says which are copied. A new store whose loss would hurt a person belongs in that list.
- Changes go out together two seconds after the first. Every start, and every retry after an unreachable server, compares digests of all items, so a missed copy heals itself. A closing page sends what fits in 60 KB, removals included; added attachments wait for the next start.
- A failure is retried after 5 s, then with pauses doubling up to 5 minutes. No answer ends the copying for good, and an item that fails, or unreadable attachments, hold up nothing else. An item the server refuses is marked there as changed and not copied; it is offered again when it changes or the page restarts.
- Each write has a number, taken before the value is read, so an older request never replaces a newer one, also between two windows. A removal is always sent, and so is every attachment noted as changed: IndexedDB tells no window what another one did.

The format on the server and the duties of the reader are in `packages/web/server/lib/page-state/DOCUMENTATION.md`.

## Exact-session record notifications and child repair

`session-record-subscription.ts` multiplexes mounted transcript listeners through
one observer per directory store and one message-ID membership set per subscribed
session. Status-only commits do not scan records. Canonical part events carry bounded weak hints tied to both immutable map
identities (`part-change-hints.ts`), with a `WeakRef` predecessor so current maps
never retain a chain of old part maps; single and batched deltas inspect only named
message IDs. Unhinted hydration, pruning, session updates, identity mismatches and
hint overflow use the conservative membership scan. They notify only owners of
changed arrays and retain sibling snapshots.
Consumers learn which parts changed only from `part-change-hints.ts`:
`changedPartMessages(next, previous, among?)` answers the hinted message IDs whose
arrays changed (once per committed pair), else a scan of the asked IDs (or of both
maps), and `partsMayHaveChanged(next, previous)` is the cheap gate for work that
re-reads the state anyway (the history byte budget, the first-user-text title). No consumer compares part maps or
reads a previous state's part records, and no code keeps a part map to compare
with later: the store shell's part table changes its members in place
(`part-identity-readers.test.ts` fails on such a reader).
The last unsubscribe releases the directory observer and all membership state.

Opened `TaskChildSessionSummary` cards use the existing history loader and SSE.
Productive child snapshots reset a 20-second silence repair deadline. Repair and
one terminal settlement read request only 30 records with `toolOutput=omit`;
settlement waits 2.5 seconds, hidden documents postpone reads, closing cancels
scheduled work and rejects late responses. Collapsed cards load no child history.

Context capacity follows the producing message's catalog model and variant for
all providers, including OpenAI OAuth. No model-name allowlist overrides the
catalog input/context/output limits; missing metadata remains unavailable.

## Synthetic resource fixture acceptance

Run `DEVRYAN_UI_PERF=1 node tests/visual-chat-improvements/run.mjs` for the
isolated Electron/Chromium fixture. The opt-in resource check alternates three
broad-subscription controls and three current observers over the same production
reducer: one parent, two children, 400 loaded records and 1,500 deltas (271,890
serialized event bytes). The control models the previous `store.subscribe`
snapshot dispatch; it is not a historical whole-app binary. The legacy child
snapshot configuration is checked against repository commit
`bb05829c41a3f131b32f0f4ff0145f467148acce` (available Git history is required).

On 2026-10-26 macOS arm64, snapshot builds fell from 10,500 to 3,000, with parent
builds falling from 4,500 to zero. A separate production omission-helper comparison
measured 1,328,801 bytes for the former active 160-record full-output response
versus 4,591 bytes for the current 30-record omitted-output repair. Those are
serialized fixture responses at different declared repair limits, not measured
network throughput. A proxy-based regression also verifies zero retained parent
part reads for a hinted child delta; unhinted hydration still publishes changes.

With weak predecessor hints, median renderer task CPU was 0.112 s (control) and
0.094 s (current); median owned Chromium-process CPU was 0.148 s and
0.138 s respectively. These short samples do not demonstrate a reliable whole-app
CPU improvement. CPU/RSS values are descriptive and have no unstable pass/fail
threshold. Explicit settlement/offload retained 20 parent records (77,885 bytes)
from 400 records (1,700,355 bytes); current forced-GC heap samples stayed at
58.310–58.316 MiB and summed owned-process RSS around 835.5–836.0 MiB across the
repeated settlement samples. The three 200 ms-spaced samples verify only a short
fixture plateau, not absence of a long-running leak.
RSS sums include shared Chromium pages. This fixture has no DevRyan web backend,
provider process, live inference, or real application data; separate whole-app
resource acceptance is still required. The existing run owner deletes scratch
on completion unless explicit artifact retention is requested for inspection.

Steered queue dispatch now uses the same descendant cancellation owner as Stop,
including when the root is already idle. A bounded gate requires positive parent
acknowledgement and descendant settlement before transport; a partial stop keeps
the confirmed parent interruption and restores unsent input with its dispatch ID.
Ordinary flushes use queue delivery; only the first explicit Send now is steer.
Clearing a queue invalidates in-flight rollback claims, preventing removal from
resurrecting discarded input.
Claimed input remains in persisted queue storage while hidden from live senders.
Dispatch saves its canonical message ID and delivery intent before transport;
acceptance removes the durable claim, while rejection restores the same row.
Reload therefore recovers ambiguous sends for native idempotent reconciliation.

Queued prompt admission refusals (`native_queued_input_blocked`, HTTP 409) preserve their structured code and show actionable wait/Stop/retry copy. The client does not automatically resend the rejected prompt or count this local admission refusal as a provider failure.
