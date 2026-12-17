# Managed Orchestration Runtime

`tool-output-limits.js` owns explicit native defaults (51,200 bytes / 1,000 lines) and the model result cap: the smaller of 48 KiB or the reviewed native byte limit minus 2 KiB, so 48 KiB at the defaults. The byte default stays at 51,200 because a lower one shrinks every managed reply: at 32 KiB a settled `wait_any` wave of five or eight 6 KiB reports needs one more orchestrator Step than `result-contract-v2.test.js` allows. OpenCode applies the one `tool_output` limit to every tool, `devryan_task` included, and a truncated managed reply fails native publication; every managed reply, inline first page and `wait_any` reply therefore fits this derived budget, never the 48 KiB ceiling. A 24 KiB v2 first page with its metadata fits it intact. Native `devryan_task` emits minified JSON on one line, so `max_lines` never binds a managed reply. `plan_read` returns the whole saved plan under the same budget, so a plan larger than about 48 KiB of escaped JSON is refused with `plan_tool_output_too_large`. Model projections measure minified UTF-8 JSON after escaping. Report pages reuse v1 cursors and shorten only at code-point boundaries; duplicate task payload fields may be suppressed only when equal to the same retained envelope. Required envelope and header references remain intact. Unpageable metadata fails explicitly. Canonical task records are never shortened.

`plan-mode-instructions.js` owns the static planning format shared by reviewed visible primary instruction prefixes and Cursor's primary instructions. Turn metadata carries a short presentation marker. The marker does not grant write permission or prove that a plan completed successfully.

## Purpose

This package is the single policy owner for DevRyan-managed sub-agent work. It is deliberately separate from OpenCode/provider-native task events, which remain observational and are never admitted, counted, or cancelled by this runtime.

## Contract boundary

New native execution uses the private per-task `executionBackend` selection.
Absent selections retain the session compatibility transport; Cursor has its own
executor registry. Recovery creates a new task before changing provider, and a
same-child native follow-up keeps its native binding even when the capability
is unavailable. There is no mid-attempt fallback.

`nativeJobSegments` retains exact job, notification and accepted-input identities
for each prompt, including automatic continuations. The scheduler reserves a
segment durably before native preparation. Preparation creates a latched Job and
persists its background marker before prompt admission can expose work to an
already-active child. Only exact admitted-input reconciliation releases the
latch. Prepared jobs alone never prove provider acceptance. Ambiguous responses
retain their segment; they never authorize a blind resend.

Terminal task and result-envelope persistence atomically marks retained native
segments pending completion. After the mutation lock releases, a constructor-only
completion hook confirms native drainage and acknowledges each marker, then saves
its monotonic receipt. Failures retry and restart re-arms terminal pending receipts.
Pending receipts remain protected from compaction after managed disposition.
Native completion does not acknowledge the managed result, waive checks, clear its
dispatch barrier or deliver a synthetic parent message. Native identities and
receipts stay off public task projections.

The constructor-only `readNativeJobInputDispositions()` loads without activation
and returns exact terminal task/envelope/input identities only for durably done
native receipts. Native restored-input ownership uses these receipts to retire
old inputs across restart; they never grant prompt replay or a new execution.
Failed, aborted and interrupted native attempts with segments retain this proof
across age, count, byte and lineage compaction, even after native acknowledgement
and managed disposition; so does any terminal native attempt whose receipt is
still pending. Successful completed attempts compact normally once their receipts
are done. Where ordinary retention would remove such a record, `persistence.js`
shrinks the task and its envelope in place into a tombstone instead
(`isManagedNativeJobTombstone`). The tombstone keeps task, lease, root, directory,
child, provider/model/agent/variant, backend, status, idempotency key, stop
receipt, every segment and the envelope (`envelopeId`, disposition, cleanup); its
prompt becomes `MANAGED_NATIVE_JOB_TOMBSTONE_PROMPT`, and preview, failure text,
canonical references, checks, plan, prerequisites, step budget, transport
recovery and dispatch grouping are released, as removal would release them. It
remains a valid record and envelope pair, so acknowledgement, startup
`readNativeJobInputDispositions()` and bundle integrity read it unchanged. A
saved tombstone replaces the in-memory record too. Tombstones count toward
neither the 2,000-record nor the 20 MiB cap, so retained proofs never make a
submit fail with `ledger_capacity_exceeded`; they are never capped. A tombstone
refuses `retry`, `resume`, `retry_in_place` and `recover_in_place` with
`result_not_found` because the prompt is gone; `collect`, `continue` and `abandon`
still dispose of it. The existing verified physical-session-disposal callback
`discardObjectiveChecks` remains the only release: it removes matching adverse
records or tombstones only when every native segment is durably done. Tombstones
are about 1.9 KB each. Kept inline they were written on every persist: measured
persist p90 rose from 8 ms to 236 ms at 10,000 and 1.2 s at 50,000, whose 92 MiB
ledger exceeds the web ledger's 64 MiB read bound and would be quarantined.

**Proof shards.** When the persistence exposes `loadNativeJobProofShards()`,
`putNativeJobProofShard(shard, text)` and `removeNativeJobProofShard(shard)` (the
web atomic ledger does), every unprotected tombstone leaves the main ledger for
`native-job-proof-store.js` shards: 64 files named `00`–`3f`, chosen by 32-bit
FNV-1a of the task ID (`managedNativeJobProofShard`). A shard document is a
version-1 ledger snapshot plus its `shard` name, decoded whole by the ledger codec;
every task must be a tombstone of that shard with its envelope, or the shard is
refused (`native_job_proof_shard_invalid`). Encoding refuses misplaced proofs.
- **Release (add).** `compactManagedOrchestrationState` reports `proofTaskIds`:
  tombstones, new or already inline, that are not hard-protected. `persistLocked`
  rewrites each affected shard (its in-memory proofs plus the new ones) before the
  main-ledger commit that drops those records. A shard that cannot take them leaves
  them inline for that commit (a warning) and the next commit retries; nothing is
  lost. A main-ledger commit never serializes a released proof and touches no shard
  unless it releases or disposes of one.
- **Disposal (remove).** `discardObjectiveChecks` removes released proofs only after
  its main-ledger commit; a rollback restores them. Ordinary compaction of a record
  that a shard still holds marks that shard for cleanup after the commit. A failed
  cleanup only retains the stale proof and is retried on the next commit
  (`pendingNativeJobProofShardCount`).
- **Load.** Initialization reads the main ledger and every shard. An unreadable,
  oversized or invalid shard refuses initialization (`invalid_native_job_proof_store`
  or the adapter's `native_job_proof_shard_unreadable`); it is never skipped or
  quarantined. A task present in both stores, after a crash between the shard write
  and the commit, resolves to the main ledger's record; the next commit releases it
  again and rewrites its shard byte for byte.
- **Readers.** Released proofs are out of `listTasks`, `getSnapshot`, barriers and
  caps, and their release publishes the ordinary removal event. `getTask`,
  `getResultEnvelope`, idempotent resubmission, `verifyNativeJobSegment`,
  `readNativeJobInputDispositions`, pending-receipt completion, removal settlement
  (subtree fence and pending receipts) and `discardObjectiveChecks` see both stores.
  A pending receipt or a `collect`/`continue`/`abandon` disposition moves the proof
  back into the ledger maps for its commit, which releases it again with the change.
  Follow-up refusal is unchanged.
- **Without proof shards** (tests, the default in-memory persistence) tombstones
  stay inline as above.

Measured on the POSIX atomic ledger (`bun`, macOS arm64, 200 live records, 60
samples): main-ledger persist p50/p90 is 5.8/6.5 ms with no proofs, 5.6/6.1 ms at
10,000 and 6.1/7.6 ms at 50,000; a shard write is 0.5/0.6 ms at 10,000 and
1.1/1.5 ms at 50,000 (about 780 proofs in a 1.5 MiB shard); startup with 50,000
proofs takes about 0.5 s.

Native removal keeps its exact settled subtree fence. A retained terminal task
whose child was deleted earlier may settle only when the constructor-owned
verifier proves that child's completed durable removal; active observations,
cancellation or acknowledgement still refuse an out-of-scope child. Scope
conflicts carry HTTP 409 through the web adapter instead of becoming 502.

`inspectManagedModelInCatalog` retains the shared provider/model/variant availability reason; the existing `isManagedModelAvailableInCatalog` remains a boolean-or-null compatibility projection. An unsupported explicit reasoning variant is `variant_missing`, never a request to substitute another effort. The structured refusal carries the exact selected model's supported variants and display name when known. `projectManagedModelValidationFailure` owns the transport allowlist: only model-admission codes and enumerated reasons cross with bounded agent/model identifiers, optional display name, up to sixteen supported variants and a constructed message. Foreign error text and additional details do not cross this boundary.

Mandatory persistence retains its serialized owner until the actual save settles.
Its independent watchdog reports one content-free `managed_persistence_stalled`
attention observation at the existing task deadline or after five minutes without
completed owner I/O. Completed write, sync, rename and final ownership-check
boundaries renew idle time; queued/finalizing labels, started phases and repeated
completions do not. A settled follow-up carries the same owner identity. These
observations never complete, cancel, retry or acknowledge a task. During a pending
save, public task/envelope/snapshot readers reuse the last committed projection;
internal locked lease grants still inspect live state. Waiters remain withheld
until durable task and envelope publication succeeds. No maps are cloned on
ordinary serialized reads or progress callbacks.

The native prompt-context constructor supplies a readonly dispatch-barrier reader
while its exact root/directory lock is held. It repeats the captured admission
check and removal fence, expires when the action ends, and changes no task or
result state. This lets fresh Plan implementation validation inspect the same
authoritative barrier without queuing behind its own prompt-admission lock.

Native managed turns advertise a frozen `resultContractVersion: 2`. Existing
scalar v1 actions and report cursors remain compatible. V2 adds exact task sets
to `wait_any` with optional `until: "settled"`; this wakes on terminal settlement
or attention/recovery while default waits still wake on their first change.
Batch `read_result` uses exact task/cursor pairs, and bulk `continue` returns
ordered `committed`, `failed` and `notProcessed` receipts.

`managed-result-sections.js` pages oversized metadata and required references
within the escaped minified response cap. Its typed metadata cursor binds the
retained task, envelope and metadata digest; report cursors keep their v1 format.
Both sections stop at code-point boundaries and preserve canonical records.
Changed metadata invalidates its cursor. No required reference is silently
removed or represented as truncated metadata.

V2 projection and metadata/report reads may use up to 24 KiB per page. The
existing fitter shrinks that ceiling against the complete escaped JSON reply,
including fixed metadata, other batch rows and framing. V1 defaults remain
8 KiB, and native collection derives its ceiling from the constructor-owned
result contract rather than a returned version flag. This reduces transport
volume for the measured two-result fixture; latency qualification remains unmet.

Acknowledgement accepts a constructor-only final authorization callback and a
durable acknowledgement identity. Duplicate acknowledgement succeeds only for
the same action and identity, including recollection from a later authorized
Step. Scheduler submission likewise repeats constructor authorization before
reservation and durable insertion.

After a submission commits, a failed launch-admission save returns the retained
queued task rather than refusing admitted work. The existing admission retry
timer gets one bounded retry; task deadlines and ownership still apply. Earlier
durable admissions in the same pump launch after lock release, even if a later
sibling save fails, provided their exact starting lease is still current.

`scheduler.submit(input, { signal })` optionally accepts a local cancellation
signal. It checks that signal before initialization, after entering the serialized
queue and immediately before durable task creation, so a cancelled queued call
cannot allocate or dispatch a task. Once durable creation begins, the accepted
record and existing idempotency remain authoritative; cancellation does not
abandon an in-flight save or erase an accepted task.

Managed tasks use `owner: "devryan"` and `dvr_task_` identities. A record carries stable root/parent/child identity, an optional private `dispatchGroupId` derived from the parent assistant message, the originating managed-tool `dispatchCallId`, a display-only `dispatchWaveId` (`dvr_wave_` prefix) naming the parallel dispatch wave — the first grouped start after the root's dispatch barrier last cleared opens a wave, every start submitted while that barrier is still locked joins it, follow-ups inherit their prior's wave, and ungrouped work stays `null`; the label is read from barrier state `submit` already holds and never admits, holds, retries, or times a task — directory, deterministic sequence, builder/orchestrator ownership mode, an immutable private `readOnly` policy, a queue-time provider/model/agent/variant snapshot, attempt lineage, lifecycle timestamps, and explicit partial/failure metadata. Council and legacy records remain ungrouped. Retry, resume, and manual retry-in-place follow-ups inherit the source group, dispatch-call identity, and read-only policy, so recovery stays linked to the original dispatch and cannot acquire write access. Historical records without a dispatch call and `recover_in_place` records hydrate without migration.

`classifyProviderTransportFailure(name, detail)` is the shared normalized transport boundary used by managed execution and the primary chat runtime. It returns `request_timeout`, `response_header_timeout`, `stream_idle_timeout`, `connection_failure`, or `null`, with auth, model-selection, certificate, abort, and unrelated provider errors taking precedence over transport wording. Managed children receive one bounded same-child continuation for any of those normalized transport failures; primary-session recovery remains explicit and manual.

`classifyProviderRetryStatus(status)` is the authoritative structured retry boundary for managed OpenCode status. OpenCode's exact `action.reason: free_tier_limit` takes precedence and maps to `provider_usage_limit`; normalized message matching remains the compatibility fallback for older or external runtimes that omit action metadata, including Zen's `Free usage exceeded, subscribe to Go` wording.

`isManagedTransientTransportContinuationPrompt(value)` recognizes only the two fixed timeout/connection continuation prompts written by this executor, `isManagedResumeContinuationPrompt(value)` recognizes the fixed active-resume prompt, and `isManagedRetryInPlacePrompt(value)` recognizes the manual same-child recovery prompt, each with or without the exact plan-mode read-only prefix. Shared UI uses those deterministic transcript markers together with the authoritative child-task projection to fold a recovered managed turn for display; arbitrary user text and primary-session failures cannot enter that path.

Queued work must survive application restart, so the private durable record includes its text prompt and read-only policy. Labels are limited to 512 UTF-8 bytes and prompts to 256 KiB. Broadcast task events omit prompt, idempotency key, the raw dispatch group, read-only policy, and lease token; they retain the non-secret `dispatchCallId` and the display-only `dispatchWaveId`, expose only a `dispatchGrouped` boolean for recovery-policy parity, and expose `agentRetryAvailable` plus derived `failureKind`. The flag can therefore change from `true` while an initial grouped Orchestrator attempt runs to `false` when that attempt settles on a provider usage, session, quota, or rate limit. Verified invalid-prompt policy rejections project `failureKind: provider_prompt_rejected`, while scheduler-owned hard deadlines project `failureKind: deadline_exceeded` from their stable reason prefix. Compaction emits an identity-only `devryan:managed-task-removed` event. Recoverable previews are limited separately to 64 KiB; complete output stays in the canonical OpenCode child session.

`createKeyedSingleFlight()` coalesces only overlapping operations under an exact caller-supplied key. It stores pending promises, fans out both fulfillment and rejection, and removes the matching entry after settlement. Web/Electron instantiate it once per managed executor and key native status reads by directory, runtime start identity and native event URL; Cursor remains owned by its SDK runtime.

`deriveXaiDuplicateToolOverrides(catalog)` removes no capability by inference: an MCP-prefixed Grok tool is disabled only when its canonical ID is simultaneously present with the same normalized description and stable parameter schema. `createXaiToolCatalogCache()` retains those results for 15 minutes under exact directory/provider/model keys; missing, expired, malformed, or unequal evidence fails open. Web/Electron populate their host-local caches outside prompt dispatch.

`projectManagedTaskResult(...)`, `projectManagedResultEnvelope(...)`, and `readManagedResultReference(...)` provide an ephemeral private-RPC view without changing task or envelope records. Eager is the compatibility default. V1 reference mode leaves previews through 8,192 UTF-8 bytes unchanged; larger matching task/envelope payloads retain failure, disposition, recovery, and canonical-reference metadata inline while replacing both preview copies with one first-page `resultReference`. V1 pages are at most 8,192 UTF-8 bytes, stop only at Unicode code-point boundaries, and use a bounded versioned stateless cursor containing task/envelope identity plus validated string and byte offsets. V2 uses these same cursors with its separately bounded page ceiling. Compact mode replaces every preview with an empty reference unless `{ inlineFirstPage: true }` asks for the first page. `resolveHarnessPolicies(...)` turns `waitAny` and `compactResults` on unless their switch is `0`; the other policies need `1`. A payload mismatch stays fully eager so projection cannot hide a contract violation.

## First assistant activity

`firstAssistantPartAt` records the first semantic assistant output of the current
attempt: nonempty text/reasoning or a tool call. Busy status, empty assistant
messages and step markers do not qualify. The optional typed
`subscribeAssistantActivity` executor hook watches the child before prompt
submission, including same-child retry/resume, and writes through the existing
lease-fenced progress control independently of transcript requests. Recovered
observation also retains that control. The host registry buffers only bounded
message identities for active subscriptions, handles parts preceding metadata,
and rejects earlier message creation times and the inherited attempt tail.

When the warm projector already knows the current assistant, the subscription
binds that canonical incomplete identity even before its first text arrives.
Binding and history snapshots do not count as progress. Only new matching
activity observed within the attempt boundary advances its watchdog; excluded,
completed or earlier assistants remain ineligible.

The first successful stamp releases the subscription; rejection of ownership,
terminal settlement, abort and shutdown also release it. Existing 30-second
live transcript reads remain the missed-event fallback and use the same semantic
predicate. The optional `onFirstAssistantActivity` hook reports only task, child,
message identity, observation time and detection source. Diagnostic failures do
not change task outcomes. Progress fields and wire formats remain compatible.

`subscribeSessionChanges` wakes child observation on session status, idle, error,
deletion and completed-message events. With `eventDrivenWait()` true (read once
per observed child), both the live wait and the idle-between-steps wait sleep
until the next change event, and the reconcile poll backs up a missed event every
`eventFallbackIntervalMs` (3 s) unless `eventReconcileIntervalMs` is set. Without
it, the reconcile interval defaults to `pollIntervalMs` (750 ms) and the idle loop
polls at that interval. Web/Electron enable it unless
`DEVRYAN_EVENT_DRIVEN_CHILD_WAIT=0`.

## Scheduler policy

`createManagedTaskScheduler()` serializes every ledger mutation and immediately admits every eligible queued task without imposing an artificial concurrency cap. Queue sequence remains monotonic across the runtime and recovered queued work launches in deterministic order. Idempotency is scoped by root session and key.

The optional `onMutationTiming` observer reports queue wait, exclusive
hold time and outcome after each mutation settles. Observer failures do not
alter transactions; returned rejected promises are contained without awaiting
them, as with persistence observations. These elapsed measurements confer no execution authority or
watchdog health exemption. The web orchestration owner forwards the same hook.

Designer owns visual/UX implementation, including approved plans and fully specified appearances; Fixer owns behavior under an unchanged presentation. Compact provider contracts preserve this boundary and reserve Designer routing feedback for behavior-only assignments. Designer is implementation-only. The scheduler rejects every new `readOnly + designer` start or recovery with `MANAGED_READ_ONLY_AGENT_UNSUPPORTED`; read-only Explorer and other planning specialists remain eligible. The guard runs after idempotent replay lookup but before persistence or publication, so historical ledger records remain loadable while no new plan-mode Designer execution can begin.

The scheduler owns explicit transitions, per-root builder/orchestrator mode exclusion, child-session and provider-acceptance checkpoints, isolated task/descendant cancellation, bounded provider-abort waits, execution deadlines, and the 60-second starting-lease reconciliation check. Reconciliation distinguishes transient owner unavailability from an authoritative missing child: transient checks schedule a lease-scoped retry against the same child without mutating task state or creating a result envelope, while the existing task deadline remains the upper bound. Both execution checkpoints return authoritative lease ownership: a late launch receives `false` after terminal settlement, lease replacement, or shutdown instead of mistaking an ignored durable write for success. Provider-native workers have no admission path into this package.

`verifyTaskDispatch` rejects an attempt as soon as cancellation begins. The private
`verifyTaskSettlement` proof retains only the same live attempt's cleanup authority
during cancellation; terminal status, a changed lease, shutdown, or session removal
revokes it. Hosts must bind settlement to the existing child and execution selection;
it cannot authorize child creation, prompts, or tools.

`waitForTask(taskId, { signal, timeoutMs? })` remains an unbounded terminal wait when `timeoutMs` is omitted. A positive finite timeout creates only a polling slice: expiry returns a cloned latest task snapshot, including a still-live `queued`, `starting`, or `running` status, without cancelling or mutating the task and without changing its execution deadline. Slice timers use the scheduler's injected clock and are released on expiry, terminal settlement, caller abort, or shutdown. Dispatch-barrier waits remain unbounded and do not opt into slices.

`waitForResultAction(taskId, { signal })` is the abortable synchronization point for explicit result disposition. It returns a cloned envelope immediately when an action already exists; otherwise it remains pending until the durable acknowledgement commits. The compatibility RPC may still use it to observe a UI acknowledgement, but ordinary model-facing waits return a structured `manualRecoveryRequired` terminal result immediately instead of depending on a tool invocation surviving while the user selects a replacement model. The envelope remains unacknowledged and the dispatch barrier stays locked. Caller abort and scheduler shutdown remove and reject the waiter.

`listReadyProviderRecoveryContinuations({ sessionId? })` retains its compatibility name while deriving restart-safe parent handoffs for terminal grouped Orchestrator work whose envelope is still unacknowledged. Entries use `kind: collect`. Results parked for a user-selected model are omitted: the attached wait already returns `manualRecoveryRequired`, the envelope stays unacknowledged, and the Model Recovery card is the user-action surface. The packaged plugin checks this list only when the root is authoritatively idle and wakes collectable work for normal disposition. Ungrouped work, active work, parked Model Recovery results, already dispositioned results, and unrelated session hints remain excluded. Immediately before prompt delivery the plugin must acquire `claimProviderRecoveryContinuation(...)`; the scheduler atomically grants one task-scoped 60-second lease across every plugin instance. Failed delivery releases the matching claimant's lease, while successful delivery remains claimed until acknowledgement or expiry. Compaction and shutdown clear claims, and the transcript marker remains the restart-safe backstop.

Grouped Orchestrator work permits one agent-directed `retry` or `resume`: the initial task is attempt 1 and its recovery is attempt 2. If that resumable recovery also fails or is interrupted, `agentRetryAvailable` becomes false and agent-driven `continue`, `retry`, `resume`, `recover_in_place`, and `abandon` all fail before envelope acknowledgement with `manual_model_recovery_required`; the same strict gate applies immediately to provider-limit failures. Provider prompt rejection is the narrow exception: same-child `resume`, `recover_in_place`, and `retry_in_place` are forbidden, and `retry` requires a non-empty prompt override that differs from the rejected prompt, so the sole agent recovery creates a fresh child while preserving the queue-time execution snapshot. If attempt 2 is also prompt-rejected, it remains dispositionable with `continue` or `abandon` and never enters Model Recovery; the grouped retry ceiling still prevents attempt 3. UI-originated `retry_in_place` and the fenced scheduler-owned automatic recovery hooks may acknowledge exhausted or provider-limit recovery results, and it must provide an explicit provider, model, and variant selection (`null` means Default). The separately confirmed Orchestrator-to-Builder handoff may abandon those parked results through a private scheduler-only capability because that confirmation explicitly chooses cleanup instead of recovery; ordinary acknowledgement callers cannot set the capability. The retry-in-place executor reuses the canonical child so no second child session is created. Non-resumable grouped attempts retain the deterministic `managed_retry_limit_reached` ceiling for extra retry/resume requests. New `recover_in_place` attempts are rejected, but its durable enum remains accepted for upgrade-safe hydration and reconciliation. Web/Electron expose these policy conflicts as HTTP 409. Council and legacy ungrouped tasks retain their existing non-provider-limit action behavior.

`waitForDispatchBarrier(rootSessionId, { signal })` is the scheduler-owned primary-agent gate. It ignores ungrouped work, waits while any grouped task under the root is queued/starting/running, then returns `awaiting_acknowledgement` with terminal task IDs whose result envelope still has `action: null`. It returns `clear` only when every group is fully dispositioned. Retries, resumes, and in-place recoveries keep the original group locked through their follow-up result. Aborted barrier waits reuse task waiters and remove them immediately on signal cancellation.

`inspectDispatchBarrier(rootSessionId)` reports `active`, `awaiting_acknowledgement`, or `clear` without waiting or mutating. `inspectAgentHandoff(...)` uses that same grouped Orchestrator scope to prepare an Orchestrator-to-Builder switch without touching Council or legacy ungrouped work. Confirmed handoff temporarily locks the root against new grouped submissions and admissions, cancels nonterminal tasks in scheduler order, abandons terminal-unreviewed envelopes (including parked manual-recovery results), continues after per-task failures, verifies the barrier again, and releases the lock in every outcome. Repeated confirmations with the same key coalesce while in flight and safely retry after a partial result; a conflicting key fails explicitly.

`managedRecoveryInstruction(task, envelope)` (`managed-recovery-instruction.js`) returns the one next-action instruction a collected, undispositioned terminal result needs: `scheduled` while automatic resume is active, `manual` for a Model Recovery or stopped-recovery result awaiting the user, `notStarted` for a failed, interrupted or aborted result with no child session (it never ran, so there is nothing to wait for or read: one `retry` when `agentRetryAvailable` is true, otherwise `abandon` and a few narrow direct reads; Model Recovery needs a child, so it never applies), `promptRejected` for a provider prompt rejection (one reframed fresh-child `retry`), and `failed` for other failed, interrupted or aborted results (at most one managed recovery). Completed, live and dispositioned results get `null`. The web runtime adds it as a top-level `instruction` on projected task results, including the v2 metadata fallback, so the packaged Orchestrator prompt carries no recovery procedure of its own.

Durable compaction may remove an old task after its result was acknowledged. The packaged model-facing plugin treats a later reference to that removed identity as stale only when a fresh runtime snapshot is available, bridge ownership is healthy, no recovery warning exists, and `inspectDispatchBarrier(rootSessionId)` is authoritatively `clear`. It then returns `stale_task_reference` as a no-op instead of reconstructing or replaying the child. Retained envelopes with an existing action return `already_dispositioned`. Any snapshot warning, ownership failure, malformed response, or current active/acknowledgement barrier remains fail-closed and preserves the current authoritative task IDs.

Durable mutations and event publication use separate serialized lanes. A slow or reentrant event sink therefore cannot hold the ledger mutation lock, while event invocation order still follows committed task order. Shutdown attempts executor cleanup even when the final durable save fails, and shutdown before initialization never overwrites an existing owner ledger.

Terminal tasks are immutable. Each gets one result envelope retaining status, partial flag, failure reason, bounded preview, canonical child message/tool references, and attempt lineage. Successful completion requires a useful final assistant response after the child leaves live `busy`/`retry` state and every observed tool part is final. Provider `busy` and transient `retry` snapshots remain live and authoritative; observation continues against the same child without aborting or replaying its prompt. A definite usage, session, quota, or rate-limit retry instead settles immediately as a resumable `provider_usage_limit` failure, preserves partial work and canonical references, starts the existing bounded retry-loop cleanup, and projects `agentRetryAvailable: false` so Model Recovery is actionable immediately. The cleanup status cannot hide or auto-acknowledge that user decision. A retry whose message is a provider sign-in failure (`isProviderAuthenticationFailure`: including Anthropic/Meridian `authentication_error`, "token has expired" and Claude Code's "not logged in") cannot heal by retrying either: it settles at the first retry status as a resumable failure with retained partial work, starts the same bounded retry-loop cleanup, writes no transport-recovery receipt (so no backup model is chosen automatically), and classifies as `provider_authentication`, which requires manual Model Recovery. A user Stop is authoritative for a managed child: the host records operator aborts in `createManagedOperatorAbortRegistry` (only explicit user sources, not automatic UI aborts), and while one newer than the attempt baseline exists the executor never continues, recovers, or re-prompts the child. Once the child is idle the task settles as resumable `aborted` ("Stopped by the user"), or `completed` when useful output finished anyway; a child still live after the teardown grace is stopped once. Input the user sends after the Stop (a steered send) continues the child normally, and a new attempt (resume, retry) starts after the old request. When the host supplies `readRuntimeStartedAt`, a child that is idle in an OpenCode runtime started after its latest input, with an unfinished turn, an in-flight tool or a pending continuation for two consecutive polls, ran in a process that exited; it settles as resumable `interrupted` ("the OpenCode runtime restarted while it was running") instead of polling to its hard deadline. Temporary observation timeouts, abort-shaped request failures, network errors, and retryable HTTP responses wait one polling interval before retrying, while the last successful preview and canonical references remain available. Normalized request/header/stream/connection failures use the durable transport recovery policy below, whether first observed in the transcript or through `session.error`. When a provider becomes idle after completed tool activity but its terminal assistant message has no final text, the executor likewise sends one transcript-recorded fixed continuation into the same child using the queue-time execution snapshot. Restart reconciliation keeps only the first empty ending live; a second empty ending or a transcript that already contains that continuation settles as a visible resumable failure, preventing duplicate prompts and recovery loops. A non-retryable observation failure settles as resumable `interrupted` work with that retained partial output. An assistant `finish: "tool-calls"` record is an intermediate handoff even when it has a completed timestamp, and stable idle state alone never promotes tool activity to success. A bare completed assistant-message shell is recorded as a resumable failure with `partial=false` only after the bounded same-child continuation also fails and the child is no longer live with no in-flight tools. A fresh start that loses ownership before prompting, or after a late prompt acknowledgement, aborts and deletes its newly created child and never enters observation. In-place recovery ownership loss aborts without deleting the pre-existing canonical child. Cleanup attempts abort and deletion independently; confirmed deletion is authoritative even when a pre-prompt provider abort has no state to stop. Continue/abandon acknowledge ordinary results without work, but cannot consume a resumable result whose user recovery gate is active; retry creates a new child; resume marks live observation accepted when the canonical child is still active, otherwise sends one transcript-marked same-child continuation with the queue-time execution snapshot. A restart relaunches an unaccepted resume only when that marker is absent and observes it without duplication when the marker is present. `retry_in_place` waits for explicit retry cleanup and sends a fixed continuation into the same child with the selected provider/model/variant snapshot. Every OpenCode-backed managed child prompt disables provider-native `task`, including initial execution and every same-child continuation. Additional delegation therefore stays root-owned regardless of project agent permissions or `readOnly` state. Read-only tasks additionally prepend an explicit inspection-only instruction and disable every shell, workspace mutation, skill, and unrelated MCP surface. Cursor managed tasks require the host-only `cursorReadOnly` capability for read-only execution; without it they fail before child creation. The native host enforces an SDK allowlist of `read`, `grep`, `glob`, and `ls`, excludes task/MCP delegation, and reapplies the policy on every creation and resume. Historical `recover_in_place` executions retain the same reconciliation semantics. Manual cancellation and retry-in-place recovery retain their existing bounded abort guards.

OpenCode `session.error` events are a separate authoritative terminal channel. Runtime owners retain the newest sanitized event per child session in a bounded registry and each prompt attempt observes only entries at or after its own dispatch boundary, so historical failures cannot terminate a retry or resume. A terminal model-not-found event settles immediately with any readable partial preview and references, projects `failureKind: model_unavailable`, disables agent retry, and parks the result for user-selected Model Recovery instead of waiting for the task deadline. Runtime owners also check an exact directory-scoped provider/model pair against `/config/providers` before child creation when that catalog is readable; catalog transport or shape failure is non-authoritative and falls back to terminal-event observation.

`supportsManagedReadOnlyProvider(providerId, { cursorReadOnly })` and `supportsManagedReadOnlyAgent(agent)` are the shared compatibility boundaries. Web/Electron reject an incompatible read-only provider with `MANAGED_READ_ONLY_PROVIDER_UNSUPPORTED` and reject Designer with `MANAGED_READ_ONLY_AGENT_UNSUPPORTED` before scheduler persistence. The scheduler repeats the agent gate for recovery overrides, and the executor retains fail-closed checks before child creation or same-child prompting. The native host preserves the configured Cursor model when its restricted execution capability is enabled. Automatic backup planning carries the task ID and cancellation generation for independently verified catalog access. The compatibility managed-tool plugin resolves plan policy before execution selection, rejects Designer immediately, and otherwise substitutes the active non-Cursor parent model, then the configured non-Cursor Plan-agent model; if no compatible provider exists, it returns the provider error without creating a managed task.

A managed child that remains `busy` with no canonical transcript or verified live semantic progress for five minutes is treated as a silent provider-stream stall unless its current attempt has a tool that is actually running or still carries material input. An exact `pending` tool shell with no start time, structured input, or raw input means the provider stopped while constructing the call; it does not exempt the child from recovery and is aborted before any continuation is sent. In-flight tool checks are scoped after the latest recognized same-child continuation, so an abandoned pending tool from an earlier attempt cannot keep a recovered attempt live forever. Native text/reasoning fragments are live-only until their end event, so matched current-assistant deltas also advance the in-memory idle watchdog. Exact event IDs distinguish new output from duplicate delivery; growing full snapshots count only content not already observed in deltas. Empty content, unchanged snapshots, busy/reconnect heartbeats, prior assistants and mismatched children or directories do not count. This attempt-scoped subscription survives the one-time first-output stamp and is replaced before same-child recovery; it does not renew the hard deadline or add per-token task writes or status reads. The executor aborts only that child and sends the existing timeout continuation once in the same canonical session, preserving completed tools and partial work without replaying the original prompt. Provider `retry` backoff and real running tools remain exempt. If the continuation also becomes silent, the child is stopped and settles as a visible resumable failure with a stream-idle-timeout reason instead of remaining busy until its task deadline.

Resume waits up to 30 seconds for a just-aborted `busy` turn to finish teardown, then anchors its continuation to the pre-prompt assistant tail. Resume and `retry_in_place` ignore that stale tail until a new assistant message appears, re-post a continuation at most once after a two-minute start grace, and then settle honestly instead of waiting to the hard deadline. Transcript observation restores authoritative `info.time.created` order when complete timestamps expose mixed legacy Cursor and native OpenCode ID ordering, so a newer recovery tail cannot be mistaken for stale work or trigger duplicate prompts. The anchor is per dispatch rather than transcript-lifetime, so a child may be recovered again after an earlier continuation. Aborted-tool boilerplate is excluded from preview selection so the latest substantive assistant text remains visible while canonical references are retained.

Runtime owners give focused Oracle attempts 15 minutes, preserve an explicitly requested 30-minute deep-review window, keep Designer and Fixer at a 60-minute floor, and retain 30 minutes for other ordinary specialists. The specialist floor is a recovery boundary for one closed work unit, not permission to widen a task or replace decomposition. Packaged Orchestrator guidance reserves larger explicit deadlines for closed, inherently indivisible build, browser, or release-verification work. Every retry, resume, and retry-in-place follow-up inherits at least the source task's full `timeoutAt - createdAt` window, transitively across attempts; an explicit larger recovery timeout wins, while a source without a deadline keeps the owner-supplied floor. Historical recovery-in-place attempts retain the same agent-aware default during reconciliation. Council submits use a private deadline class that preserves the separate three-minute councillor limit. The scheduler uses that existing private Council class to bypass semantic duplicate-dispatch matching because its independent models intentionally share a prompt and role. Per-councillor idempotency keys still deduplicate literal retries; results must never be attributed to another councillor’s model.

Running writable Fixer/Designer tasks renew their deadline when a changed live transcript is observed with ten minutes or less remaining. The scheduler persists fifteen minutes from that observation under the current execution lease and re-arms the timer only after persistence succeeds. Startup/history baselines, unchanged busy heartbeats, provider retry status, stale/future observations, read-only work, cancellation, and terminal tasks cannot renew it. Renewal uses the existing bounded transcript refresh cadence and adds no streaming subscription or per-poll transcript fetch. Stopped progress still reaches its deadline; the existing five-minute silent-provider recovery remains independent. Review, exploration, and Council deadlines stay fixed. An old timer must recheck the persisted deadline after any in-flight renewal before cancelling.

When a hard deadline expires, the deadline remains the task's primary failure reason even if provider abort cleanup is slow or unconfirmed. The scheduler aborts the transport request at its own bounded cleanup deadline and logs cleanup failure separately. If the timed-out task has a canonical child session, the result remains resumable so the parent can use its one managed `resume` attempt: a still-live child remains under observation, while an idle terminal child receives one same-child continuation from its saved progress. The original prompt is never replayed. Manual cancellation and agent-handoff cleanup do not gain this timeout-specific resumability fallback.

`formatManagedTaskDisplayName(label)` is the shared presentation boundary for durable task labels. It trims and normalizes whitespace, hyphens, and underscores; collapses adjacent duplicate words; title-cases ordinary lowercase words; keeps internal short articles and conjunctions lowercase; canonicalizes known technical initialisms (API, CLI, CSS, HTML, HTTP, JSON, MCP, PDF, PR, SDK, SSE, UI, URL, and UX); and preserves intentional mixed or all-uppercase token casing. The raw label remains immutable in the ledger and safe event projection, while both canonical child-session creation and Agent Dispatch rows use the same display name.

`isManagedTaskPlaceholderSession(session)` recognizes the generated `Managed <agent> Task` session title only with a non-empty parent ID and matching canonical agent. The server title coordinator and shared UI session merges use this same predicate, so a summarized child title survives late placeholder events and snapshots while explicit child labels and root titles retain normal rename semantics.

On restart, queued tasks retain order. Starting/running children are reconciled: live children resume observation, an unaccepted `resume` relaunches only when its transcript continuation marker is absent, terminal children otherwise settle without another prompt, transient runtime/transport unavailability retries reconciliation without replaying the prompt, and only an authoritatively missing child becomes interrupted while preserving recoverable output. Shutdown clears owned timers/waiters, including reconciliation retries, while leaving nonterminal records durable for the next owner.

Transcript and status reads have independent failure clocks. Failed transcript
reads back off exponentially to at most 30 seconds while cheap status polling
continues; a successful transcript resets its own clock and delay. After five
minutes of unreadability, the executor attempts bounded child teardown and
requires a fresh idle status before releasing ownership with retained partial
output. An uncertain teardown keeps the task owned, suppresses ordinary event
settlement, and retries cleanup no faster than every 30 seconds. This applies
to ordinary observation and Stop cleanup. Fresh cancellation harvesting bypasses
the polling backoff and retains the full host transcript timeout.

Authentication retry cleanup requires a canonical failed assistant belonging to
the current latest user within the attempt, an exact matching failure, and fresh
unchanged retry status and transcript identity before one abort. The executor
does not chase a busy child or a changed retry. An authentication `session.error`
additionally requires the same failed assistant/user identity cached before the
event: the SDK event has no turn ID, so receipt time alone is insufficient.
Missing identity, stale events, changed turns, and failed verification skip the
extra abort while retaining the failed, resumable result for manual recovery.

### Settled attempts stop their runs

A terminal commit of a task whose child ran under a scheduler lease records a
durable `runCleanup` intent on its result envelope (`pending`, bound to the
task, its lease token and child session) when the host provides
`stopAttemptRuns`. Once the exclusive section is released (`afterCommit`: work a
commit registers runs after it, never inside it, even if the operation failed
after that commit), the scheduler asks the host to stop that attempt's runs (a
dev server, a watcher) with `reason: 'task_settled'` and `settledAt`, then
records `done` (with the count stopped) or `failed` (with its code) and retries
a failure after 5 s, 30 s, 2 min, then every 10 min. Initialization re-arms
unfinished intents. Each outcome reaches `onRunCleanup` (journaled as
`task_run_cleanup`); cleanup bookkeeping never advances the result's collection
sequence. `childAttempt(childSessionId, directory)` names the attempt a child's
runs belong to: the active task's `{ taskId, leaseToken }`, `{ state: 'none' }`
once its tasks have settled, `{ state: 'unknown' }` before initialization, or
null for a session no task owns. Leases and shell wakes use it
(`packages/web/server/lib/opencode/DOCUMENTATION.md`).

### Cancellation ownership

Every managed prompt uses the same attempt-scoped guard immediately before
transport submission. It checks the captured lease/controller and current
operator Stop, and forwards the attempt signal to the transport. Stop checks
keep their original attempt boundary through recovery. A withdrawn request no
longer suppresses dispatch; a newer user message discards the pending automatic
continuation and is observed through its own assistant, including delayed output.

Cancellation and handoff hold terminal-settlement ownership under the scheduler
mutation queue. Ordinary executor results are deferred while that owner awaits
abort and recovery harvesting. A committed cancellation discards the deferred
result; an unsuccessful cancellation releases ownership and replays it under
the normal lease checks. Local signal cancellation does not prove remote
termination: an unconfirmed remote abort leaves observation active, using only
status reads while the child is busy, so handoff stays blocked and can retry.

`getLastRecoverableResult(task)` is an optional synchronous getter for the exact
active lease. It returns a defensive snapshot bounded to the 64 KiB preview and
256 canonical references, with no retained transcript. Cancellation captures it
before abort cleanup and uses it only if fresh harvesting throws. Fresh reads
retain the host's existing 120-second transcript allowance. Matching execution
cleanup and shutdown release the snapshot; stale leases cannot clear another
attempt's controller or assistant-activity subscription.

### Interrupted provider response recovery

A classified transient transport failure receives one same-model continuation,
then one continuation on the agent's configured, distinct backup if that recovery
also fails with a transient transport error. Both use the existing child and
preserve completed work, agent, directory and applicable tool restrictions; the
backup uses its configured thinking level. Backup failure or unavailability leaves
manual Model Recovery. Transport incidents never charge quota rejection counters,
probe quota reset times, or enter the quota backoff ladder.

- The executor waits up to 30 seconds for the exact failed assistant and tools to
  settle. Busy/native retry, unfinalized output, newer input, and tools aborted
  with unknown effects cannot authorize continuation. It rechecks live state
  after reserving recovery and before dispatch.
- `transportRecovery` is an optional, validated task receipt carrying revision,
  phase, cause, same-model/backup attempt counts, failed/recovery message IDs,
  consumed event ID and dispatch timestamps. `recordTransportRecovery` commits
  it under the task lease before sending a fresh OpenCode-sortable message ID.
  That ID correlates execution; it does not imply provider idempotency.
- Lost or ambiguous POST responses are observed by exact message/parent identity
  and never resent. Restart observes reserved/submitted receipts; only a durable
  `backup_pending` follow-up that has not reserved its POST may launch. Missing
  execution evidence becomes uncertain after the existing two-minute startup
  grace. Stop and cancellation fence the lease and in-flight request; a newer
  user turn blocks recovery without aborting it. Cancelling a reserved/submitted
  recovery preserves its receipt and resumable `interrupted` executor outcome;
  the scheduler still owns the terminal status of explicit task cancellation.
- A safely exhausted same-model receipt enables an `autoResume` envelope with
  `trigger: provider_transport`. Its scheduler budget is one backup, including
  across restart and toggles. The host revalidates the configured backup and its
  catalog availability at dispatch. Absent triggers retain legacy quota policy;
  historical transport failures without receipts are never automatically revived.
- Model-switch prompts and task cards name connection interruption, actual quota
  exhaustion, or neutral manual continuation according to the evidence. Receipt
  transitions are published on the existing managed-task event channel; terminal
  Error Log context includes bounded phase/cause/count and message/event IDs.

### Assignment preservation during recovery

Initial prompts, same-child resume, model switch, transport recovery, empty-output
recovery, stale-tail re-post, and Fixer's turn-budget prompt share the v2 assignment
renderer with child compaction. It includes task/root identity, agent, label, the
original brief, complete current corrected `requiredChecks`, and separately named
`rootRequiredChecks`. A constructor-owned resolver refreshes checks before dispatch;
root checks provide context and never expand child ownership. Exact command, cwd,
environment and paths remain intact; only compaction's prose may be shortened.
If mandatory metadata cannot fit the compaction budget, the matching assignment
is unavailable rather than silently losing checks. It is reference
context for completing remaining work, not a request to replay completed tools
or restart the original assignment. Missing identity or brief rejects dispatch;
the executor never reconstructs the assignment from search, recent edits, or
another conversation. The context remains private prompt content and is absent
from task projections. Recognition accepts complete v1/v2 envelopes and older bare
continuations, preserving bounded recovery and restart reconciliation.

### Designer primary step budget

Designer has a 240-step native cap per accepted prompt. The native accepted-prompt
owner records its canonical user boundary; the native primary-step owner validates
`session.step.started` and canonical turn ownership before tools run. Its private
scheduler record deduplicates assistant IDs, excludes compaction, fences old leases
and old prompt replay, and survives reattachment. A newly accepted queued prompt
does not reset the active budget until its own first primary step starts. A
completed old turn cannot abort an accepted pending continuation using its old
count; a queued prompt behind an unfinished turn does not disable enforcement.
Typed completed native compaction and synthetic maintenance (including shell completion
and `compaction_continue`) retain the original allowance; only a native user
acceptance renews it. An unknown maintenance parent or pre-upgrade live task uses
a bounded private native-sequence read (2,000 rows / 8 MiB / 20 pages) to recover
the accepted user and ordinary Designer step IDs. The scheduler persists that
parent mapping and deduplicated history; later steps use the small normal path.
Missing or out-of-bounds lineage fails closed rather than inventing a reset.

At 180 primary steps, the first settled tool result can atomically claim one
`designer_step_budget_warning` notice. The persisted latch is claimed before the
notice is composed: a crash can omit that advisory, but cannot duplicate it after
restart. Result composition retains the actual tool outcome and permit recheck.
At 260 primary steps the executor stops the child and retains resumable partial
work. Designer never receives the old queued 150/170-message wrap-up prompts.
Fixer's 150-message warning and 20-message abort grace are unchanged. Recovery
and accepted-prompt boundaries retain conversation context; deadline floors,
progress renewal and bounded recovery policy remain independent.

### Automatic resume after a provider usage limit

A result that parks on a definite provider usage limit (`isAutoResumeEligible`: unacknowledged, definite-limit failure reason, and manual Model Recovery required) receives an `autoResume` record on its envelope. `auto-resume-policy.js` is the pure planner: it inherits counters only from the still-`attempting` state of the task a park continues, records rejections per reset window, and picks the next target — the agent's backup model immediately when one differs and its provider is not broken, otherwise the original execution once the earliest known reset (OpenCode status hint, Meridian quota, or the provider breaker) plus jitter has passed, falling back to a 15/30/60-minute ladder when no reset is known. Caps: 8 attempts, 6 hours per lineage, 2 rejections per reset window, 5 host failures. The lineage origin is the root task's execution, so an attempt that ran on the backup returns to the user's model when the original provider resets. A distinct, compatible, available backup takes precedence over primary rejection-window waits and is attempted once per primary recovery cycle. Durable `recoveryCycleTaskId` and `backupAttemptTaskId` fields prevent repeating a failed backup even without a reset hint; older records derive them from automatic task lineage before replanning. Only primary rejections charge the primary reset window. After both models are limited, all reset/backoff attempts target the primary, never the backup; a new primary attempt opens the next fallback cycle. A backup that becomes blocked after planning is replanned rather than scheduled for its own reset.

The scheduler owns the timers, the per-`(providerId, ownerKey)` breakers and probe stagger, and the ledger commits. Hosts pass `autoResume: { resolveOwnerKey, resolveBackupExecution, resolveProviderReset, attempt, startupGraceMs?, probeStaggerMs?, defaultEnabled? }`; without `attempt` the feature is inert. `attempt(params)` receives the exact `retry_in_place` acknowledgement to make (`taskId`, root/directory scope, `auto-resume:<taskId>:<generation>:<attempt>` idempotency key, target provider/model/variant, and `autoResumeGeneration`) and answers `started` (with the follow-up id, or null when the result already moved on), `deferred` (host busy; re-armed after `retryAfterMs` without spending an attempt), or `rejected` (counts as a host failure). A `backup_changed` rejection, or quota-triggered `backup_unavailable`, for a backup target replans immediately, refunds the undispatched provider attempt, and retains the host-failure cap; other host failures retain their timed backoff. Quota backup catalog deferrals retain their first timestamp in `lastError`; after 90 seconds or the primary reset, the scheduler skips that backup and schedules the original model without charging either failure budget. Ordinary host-admission deferrals keep their existing behavior. `acknowledgeResult` accepts `autoResumeGeneration` only from that hook and throws `auto_resume_stale` when the generation no longer matches; any manual acknowledgement bumps the generation. `setResultAutoResume(taskId, { enabled })` is the user toggle (`auto_resume_not_applicable` for ineligible results; enabling re-plans immediately), and `cancelAutoResumeForSession(sessionId, 'session_deleted' | 'cancelled')` disables every active plan whose root or child session matches. On restart, active plans re-arm after `startupGraceMs`. `getDiagnostics()` reports `pendingAutoResumeCount` and `providerBreakerCount`.

### Launch admission (concurrency cap and memory pressure)

The scheduler itself imposes no concurrency cap. A host may supply `admitLaunch({ task, activeCount, queuedCount, now })` (sync or async) returning `{ admit: true }` or `{ admit: false, reason: 'capacity' | 'system_pressure', limit?, retryInMs? }`. Every pump walks the queue in FIFO order and asks before each queued→starting commit; `activeCount` is the number of `starting`/`running` tasks including those admitted earlier in the same pump. The first hold stops the walk (no task jumps a held one) and stamps `waitingReason: { kind, activeCount, limit, since }` on that head task only when the kind, limit, or active count changed (`since` survives while the kind is unchanged); `limit` is forced to null for `system_pressure`. One shared retry timer re-pumps after `retryInMs` (default 5 s, clamped 1–60 s; the earliest pending due time wins), any task finishing pumps as before, and shutdown clears the timer. `waitingReason` is mutable only while queued and is forced null on launch or abort; old ledgers hydrate with null. A throwing or malformed hook admits (fail open). Running work is never touched by a hold. `getDiagnostics()` reports `admissionHeldCount` and `admissionRetryPending`. No DevRyan host wires `admitLaunch`; sub-agent launches are never capped or held (user requirement, 2026-09-04).

## A child that stopped between steps

OpenCode ends a turn without a final answer when the user rejects a permission or a question: the last assistant step has `finish: 'tool-calls'`, every tool is settled and the session is idle. Such a child never continues on its own, and its task used to run until its deadline (60 minutes for Designer and Fixer) while the parent waited. `open-code-executor.js` reports it after the same stopped step has been observed for 30 seconds (`MANAGED_STOPPED_HANDOFF_MS`): a `failed`, resumable result, `partial` when earlier work is useful, with the reason "a tool permission or question was rejected" when the step carries that rejection. A busy status, an in-flight tool, a pending continuation or newer user input keep it waiting. `DEVRYAN_MANAGED_STOPPED_HANDOFF=0` restores the previous behaviour.

## Persistence bounds

Retry/resume follow-up creation and its source result acknowledgement share one
durable scheduler transaction. Failed writes or final authorization roll both
back; launches occur only after that commit. Repeated acknowledgement returns
the same linked child even with a different retry idempotency key. V2 settled
waits respect their cursor through scheduler, native owner and executor: only
attention intersecting `changedTaskIds` or full selection settlement returns
control to the model. An unchanged parked child with a running sibling remains
attached across bounded private slices. Scalar v1 ready/attention behavior stays
unchanged. The composed regression is in
`packages/web/server/lib/opencode/runtime-host/managed-task-attached.test.js`.

Owner adapters provide atomic `load()` and `save()` operations, and optionally the three atomic proof-shard operations (see proof shards above). The codec (below) decodes every loaded ledger, so legacy records missing `dispatchGroupId` or `dispatchWaveId` hydrate to `null`, and records predating plan-mode task policy hydrate with `readOnly: false`, before validation so upgrades do not quarantine historical ledgers or lock old results. Before every save, the core removes the oldest unreferenced terminal history to enforce 2,000 terminal records, 14 days, and 20 MiB of UTF-8 serialized state. Every task transition clones, validates and serializes the whole ledger, so its size is a per-transition cost; 90 days of history had reached 1,670 records and the 20 MiB cap. Each successfully persisted removal is published before the task event whose commit caused it, and a task removed by its own terminal commit is not republished. This lets long-lived renderers release the same projection without polling or retaining tombstones. Nonterminal work, auto-resuming results, unacknowledged grouped results of an active conversation, and retained attempt lineage are never compacted; new work is rejected honestly when protected state alone cannot fit the byte boundary. Retained native proofs are tombstoned instead of removed, are excluded from both caps and, with proof shards, leave the ledger file (see the contract boundary above). A conversation is active while it has unfinished work or while any of its tasks or results changed within the age bound; an unacknowledged result in a conversation idle for longer ages out like other history (`expireUnacknowledged: false`, or `DEVRYAN_ORCHESTRATION_UNACKNOWLEDGED_EXPIRY=0` in the scheduler, keeps it until collected).

## Orchestration codec

`codec.js` owns the persisted ledger shape and the host-to-UI wire shapes. Its dependency-free leaf `codec-primitives.js` holds the shared constants and helpers so the record validators (`contract.js`, `result-envelope.js`) can use them without an import cycle; `codec.js` re-exports all of it. Both stay browser-safe (no `Buffer`), because `packages/ui` imports this package.

- **Persisted records.** `decodeManagedTaskRecord` and `decodeResultEnvelope` apply the single legacy-default table and then validate. Decoding spreads the stored record and then sets each default, so stored fields keep their position and absent ones are appended in table order. Saved bytes depend on that order.
- **Ledgers.** `decodeLedgerSnapshot(value, { requireResultEnvelopes, createError })` checks the version, uniqueness of task ids, idempotency keys and envelopes, and each envelope's match with its task. The atomic ledger uses the default (`requireResultEnvelopes: true`, coded `TypeError`s, which quarantine the file); the scheduler passes `false` and maps the codes onto `ManagedOrchestrationError`. Record-validation failures are thrown as the validators raise them. `encodeLedgerSnapshot(snapshot)` returns the persisted text: the decoded snapshot as one JSON line.
- **Wire payloads.** `decodeTaskEventRecord`, `decodeResultEnvelopePayload`, `decodeTaskEventPayload` and `decodeSnapshotPayload` take `{ mode: 'strict' | 'lenient' }` (default strict) and bound text for display. A record that cannot be shown decodes to `null`; the snapshot decoder throws `TypeError` instead, because one bad record makes the whole snapshot unusable. Strict mode applies the persisted validator to the envelope's `autoResume` and rejects a malformed `waitingReason` or one on a task that is not queued. Lenient mode, for consumers that must tolerate a newer host, keeps the envelope and reads an unknown `autoResume.reason` as `null`, and any other invalid `autoResume` or `waitingReason` as `null`.
- **Constants.** Task statuses (all, live, terminal), failure kinds, auto-resume states, active states, reasons and reset sources, the result payload fields an envelope copies from its task and the fields a tool result may compact, and the `dvr_task_`/`dvr_wave_` prefixes. `isManagedTaskId`, `isAutoResumeActiveState` and `findManagedResultPayloadMismatch` are the shared checks. The managed-orchestration plugin cannot import the package; `managed-orchestration-codec-parity.test.mjs` holds its literal copies equal.
- **Cursor helpers.** `encodeBase64Url`/`decodeBase64Url` with an explicit `pad` flag (`dvr_result_cursor_v1.` restores padding before decoding, `dvr_result_section_v2.` decodes as given; both encode unpadded) and `stableStringify` (object keys in code-unit order; the metadata identity digest and native input hashes depend on it).

`fixtures/` pins the formats through golden bytes: a legacy and a current ledger saved through the scheduler and the atomic ledger, an envelope with `autoResume`, canonical and legacy task-event SSE payloads, an HTTP snapshot, and one cursor of each kind (`dvr_result_cursor_v1.`, `dvr_result_section_v2.`, `dvr_wait_v2:` and legacy `dvr_wait_v1:`). A fixture difference is a format change, never a refactor: persisted ledger bytes, key order and model-visible cursors must stay byte-identical. Each writer has its own expected file: `ledger-legacy.scheduler-saved.json` carries `"transportRecovery":null` on every task while `ledger-legacy.atomic-saved.json` does not, because the scheduler snapshots tasks through `cloneTask`, which always writes the field, while the atomic ledger only decodes and re-encodes the stored record and the codec's `TASK_LEGACY_DEFAULTS` table has no `transportRecovery` entry, so an absent field stays absent. That divergence is accidental drift in the legacy defaults table, pinned as-is; the web atomic-ledger persistence cases live in `web/server/lib/orchestration/atomic-ledger.test.js` and the HTTP snapshot case in `runtime.test.js`.

## Public entrypoints

- `ABORT_SOURCES` / `ABORT_SOURCE_HEADER` / `normalizeAbortSource(value)`: the single cross-host contract for which UI path requested a session abort. The UI sends it on every `session.abort`, and the web server journals it as `control` `payload.source` and classifies operator stops from it. Unknown values normalize to `'unknown'`. `createAbortSourceRegistry({ now, ttlMs, maximumSessions })` keeps the latest accepted abort source per session (60-second TTL, bounded): `record` replaces it (an `'unknown'` source only clears), `withdraw` removes a rejected request's own entry, `read` returns the source or `null`, and `clear` drops it when the next turn is accepted. OpenCode reports every interrupt as reason `user`, so the web host attaches this source to the projected `MessageAbortedError` as `data.source`.
- `createManagedTaskRecord(input)`: creates and validates a queued task record.
- `formatManagedTaskDisplayName(label)`: derives the shared child-session and Agent Dispatch display name without mutating the durable label.
- `supportsManagedReadOnlyAgent(agent)`: returns false for Designer and missing identities so plan-mode work cannot enter implementation ownership.
- `MANAGED_READ_ONLY_AGENT_UNSUPPORTED` / `MANAGED_READ_ONLY_AGENT_UNSUPPORTED_MESSAGE`: stable cross-runtime pre-admission failure contract for plan-mode Designer dispatch.
- `validateManagedTaskRecord(task)`: rejects malformed, provider-owned, non-JSON, or over-limit records.
- `decodeLedgerSnapshot` / `encodeLedgerSnapshot` / `decodeManagedTaskRecord` / `decodeResultEnvelope` / `decodeTaskEventPayload` / `decodeSnapshotPayload`: the orchestration codec (see above).
- `isTerminalManagedTaskStatus(status)`: classifies immutable terminal states.
- `toManagedTaskEvent(task)`: creates the safe `devryan:managed-task` projection, including `agentRetryAvailable` without exposing the private dispatch group.
- `toManagedTaskRemovalEvent(task)`: creates the safe identity-only `devryan:managed-task-removed` projection.
- `createManagedTaskScheduler(options)`: creates the runtime scheduler owner.
- `scheduler.waitForTask(taskId, options)`: waits until terminal by default, or returns the latest cloned snapshot after an optional positive finite polling slice.
- `scheduler.waitForResultAction(taskId, options)`: waits for a durable result action and returns a cloned acknowledged envelope.
- `scheduler.listReadyProviderRecoveryContinuations(options)`: derives collectable terminal results that need an idle parent continuation after a detached wait. Parked Model Recovery results are omitted.
- `scheduler.claimProviderRecoveryContinuation(input)` / `scheduler.releaseProviderRecoveryContinuation(input)`: atomically own or release the short-lived parent-wake lease for one collectable result. Claims are private, process-local scheduler state and never enter the durable ledger.
- `scheduler.waitForDispatchBarrier(rootSessionId, options)`: waits for grouped work to settle and reports any result envelopes still awaiting disposition.
- `scheduler.inspectDispatchBarrier(rootSessionId)`: reports grouped barrier state without blocking.
- `scheduler.inspectAgentHandoff(scope)` / `scheduler.confirmAgentHandoff(scope)`: inspect or confirm the explicit grouped Orchestrator-to-Builder cleanup handoff.
- `createManagedOpenCodeExecutor(options)`: executes and reconciles canonical child sessions through an injected web transport without owning HTTP or provider state.
- `createKeyedSingleFlight()`: pending-only exact-key request sharing for host-owned transports.
- `projectManagedTaskResult(...)` / `projectManagedResultEnvelope(...)`: immutable eager/reference private result wrappers.
- `readManagedResultReference(...)`: validates and reads the next stateless UTF-8 page from the retained immutable preview.
- `classifyProviderRetryStatus(status)`: classifies structured retry action metadata before falling back to provider message wording.
- `isManagedTransientTransportContinuationPrompt(value)`: recognizes the executor's exact timeout/connection continuation transcript records, including their read-only form.
- `isManagedResumeContinuationPrompt(value)`: recognizes the executor's exact active-resume continuation transcript record, including its read-only form.
- `resolveProviderPromptTools(providerId, agent?, { readOnly? })`: returns the shared provider/agent prompt-tool override, or `undefined` when none applies. Copilot disables both OpenCode names for the optional Resend MCP namespace. Orchestrator disables provider-native `task`. Native v2 has no executable `invalid` placeholder, so the profile does not inject that unsupported permission action; admission continues to refuse unknown tool actions. Read-only managed tasks deny all actions before allowing native `read`, `glob`, `grep`, `webfetch` and the fixed read-only `devryan_plan_read` assigned-plan tool; other custom aliases remain denied without guessing their permission actions. This wildcard denial supersedes Copilot's custom namespace patterns. Cursor separately applies its host-owned SDK inspection allowlist on creation and recovery.
- `deriveXaiDuplicateToolOverrides(catalog)` / `createXaiToolCatalogCache(options)`: derive and retain fail-open, schema-verified Grok duplicate-tool disables without provider IO.
- `createManagedTaskResultEnvelope(task, options)`: creates a terminal parent handoff, carrying `providerResetAt` and an initially null `autoResume` record.
- `isAutoResumeEligible(task, envelope)` / `isAutoResumeActive(envelope)` / `initialAutoResumeState(input)` / `recordProviderRejection(state, input)` / `planAutoResumeAttempt(input)` / `buildAutoResumeAcknowledgeParams(input)`: the pure automatic-resume planner and its state helpers; `validateManagedTaskAutoResume(value)` validates the durable record.
- `createKeyedSingleFlight()`: coalesces overlapping asynchronous work by key; hosts use it for status observers and quota probes.
- `compactManagedOrchestrationState(state, options)`: applies durable count/age/byte policy.
- `assertManagedTaskTransition(previous, next)`: validates lifecycle and immutable identity.

## The scheduler core in process

`scheduler-core.js` runs the Rust scheduler core (`packages/native/crates/scheduler-core`, plan package X3b) as WebAssembly in this process. It is not exported from `index.js` and no host loads it yet: the product keeps `createManagedTaskScheduler` until the cutover (plan section 0c), and the scheduler conformance harness judges the core through it (`process-run.mjs --wasm`, docs/TESTING.md).

- The module and its provenance are tracked under `lib/native/` (`scheduler-core.wasm`, `scheduler-core.json`), written by `node scripts/build-scheduler-core.mjs` from the crates `scheduler-core-wasm`, `scheduler-core`, `scheduler-policy` and `js-layer` and the ledger's JavaScript layers js-layer compiles by path. `--check` rebuilds and fails unless the tracked files are byte-identical; `--verify` adds fmt, clippy and cargo test of the crates. `scripts/build-scheduler-core.test.mjs` checks the provenance against the sources with no Rust.
- `loadSchedulerCoreModule()` checks the provenance (schema, size, SHA-256, ABI 1) and the exports before compiling, once per process. `openSchedulerCoreChannel({ onMessage })` opens an instance and speaks the candidate protocol (`devryan-scheduler-candidate` version 6) through its one import (`devryan_scheduler_core.host_exchange`) and its re-entrant export (`sc_deliver`).
- `createSchedulerCore(options, { onFailure })` returns the scheduler's 53 members (`SCHEDULER_MEMBERS`, the JavaScript scheduler's order) over one instance. It supplies the JavaScript scheduler's defaults for a missing clock, timers (handles `unref`'d), identifiers, `publishEvent`, `logger` and `persistence`, answers the core's hidden reads (`performance.now()`, `crypto.randomUUID()`, `process.env`), and runs the core's jobs in one microtask after the delivery that queued them (decision OD-X3-2).
- Bounded boundary (version 6, `release`): the shell holds the core's objects, functions and signals weakly and reports the functions it dropped (`release`); the core reports the host values it dropped (`rel`) and its id table sweeps dead entries, so it holds what is live and at most twice that.
- Changes synced at each crossing (version 6, `eager`): every message of the core carries the objects it changed since the last one (`d`), written into the live JavaScript objects, so a caller sees the scheduler's changes as it would the JavaScript scheduler's.
- No switch and no fallback. A missing or altered module, a refusal, a trap or a protocol failure throws an `Error` with `code` `scheduler_core_<cause>` (`SCHEDULER_CORE_ERROR_CAUSES`), status 500. After a failure inside a call the instance is not used again: `onFailure` hears it once, pending member promises reject with it and every member throws it.
- The host's async context crosses (version 7, `context`): each delivery carries `AsyncLocalStorage.snapshot()` as a host value the core holds until its last frame holding it is gone (`rel`); the core runs the delivery and every job it queues in a frame holding it, as V8 carries the context into each job, and the shell runs each request of the core (a port, an option, a timer, an abort) inside the snapshot the request names. So a port sees the caller's stores, never those of whichever delivery queued the drain (two concurrent submissions each read their own `nativeBackendSelection`). Pinned by the job-order programs `scripts/scheduler-conformance/async-context.mjs` under Electron's Node, with a plant that drops the snapshot.
- Option B of decision OD-X3-2, built and not yet used by the product (`createSchedulerCore(options, { interleave: true })`, version 7's `interleave`): every message of the core counts the jobs it queued since the last (`qj`, the job layer's `on_queue` hook), the shell queues one V8 microtask for each at that moment, and each runs the core's oldest job alone (`step`, the job layer's `run_next`), so the core's jobs and the server's run in the one order a single queue gives them, as the JavaScript scheduler's do. Without it (the default, option A) the core's jobs drain in one microtask after the deliveries that queued them, and the order of effects across tasks may differ from the JavaScript scheduler's; the cutover (X3b-3) needs option B. A promise settled across the boundary reaches its awaiter in the job the JavaScript scheduler's would, both ways (X3b-2d): a member's promise settles the shell's in the same instant (a watch in the core, no observer job; one already settled when the call returns crosses settled, `settled`), and a port's answer runs the core's awaiters in the shell's own reaction job (the job layer's `settle_in_place`), so the job-order programs show no expected difference under option B. One promise of the core is one promise of the shell, under either option (X3b-2d): a promise that crosses names its id (`p`, sent because the shell asks for `release`), the same each time the same promise crosses, and the shell hands back the one promise it made for that id while it holds it (weakly; released to the core once collected), so a member that returns the same promise twice (`shutdown`) gives the caller the same promise, and reactions on either run in registration order. Pinned by `scheduler-core.test.js` (one script, the same order of effects across tasks as the JavaScript scheduler) and the job-order programs of `scripts/scheduler-conformance/async-context.mjs` under Electron's Node (arm `core-b`), with a plant whose step drains the whole queue.
- Not yet covered (plan packages X3b-2c, X3b-3): the product configuration the core still refuses.

## Testing

Run `bun run --cwd packages/orchestration-runtime test` (or `node scripts/test-isolation-guard.mjs bun test packages/orchestration-runtime`). The current suite covers contract validation, live retry-policy projection, narrow prompt-rejection classification, fresh-child rewritten-prompt recovery and its one-attempt ceiling, transition immutability, unbounded immediate admission, idempotency races, mode leases, dispatch checkpoints and barriers, non-blocking barrier inspection, abortable result-action waits, confirmed cleanup handoff locking/idempotency/partial retry, acknowledgement locking, grouped retry/resume ceilings, provider-limit and exhausted-agent manual-recovery enforcement, manual retry-in-place selection and exemption, legacy `recover_in_place` hydration, retry lineage, barrier abort cleanup, canonical OpenCode execution (including stale-launch disposal, live provider retries, bounded same-child transport continuation, transient observation and reconciliation recovery, retained interruption output, and empty completed assistant shells), provider prompt-tool isolation, cancellation isolation/cascade, partial envelopes, retry/resume, active timeouts, bounded aborts, 60-second lease recovery, deadline-bounded restart reconciliation, durable-write failure, corrupt result/task mismatches, reentrant publication, compaction, and shutdown cleanup. The root full test gate and changed-file validation planner include this package and its web/UI dependents.


The observed xAI `personal-team-blocked:spending-limit` error is a definite
provider usage limit. It enters the existing configured-backup auto-resume
policy, subject to its ordinary admission, cancellation and attempt limits.
A local primary-recovery bridge failure is not a provider usage limit.

A provider region/privacy-policy rejection (for example the Go Global-region rejection, matched as a normalized bounded phrase) is `provider_configuration`, not a transient transport failure. It creates a safely exhausted recovery receipt, skips a futile same-model prompt, and permits the existing single configured-backup policy. The persisted receipt keeps the v1.2.6+ wire shape (a historical transport `kind`, `sameModelAttempts: 1` recorded as spent, no new fields) so a downgraded build can still load the scheduler; the configuration class is derived at runtime from the failed task's reason, and a backup follow-up reads its predecessor's reason through the scheduler's read-only `readPriorFailureReason()` task control. Configuration failures do not open provider quota breakers. Missing backup leaves the actionable provider reason visible.

`readManagedResultReport` reads the retained child’s terminal marker for presentation only. Completed transport with a blocked report displays “Child reports blocked”; incomplete, missing, or ambiguous reports display “Result needs review”. These reports never establish authoritative execution safety.

New task-event projections use `devryan:*`. The immutable pre-rename golden
payload remains pinned and is tested through the connection dialect encoder;
legacy and canonical clients receive identical property bytes.

## Explicit continuation after a user stop

Canonical operator-stop settlement persists `terminationIntent: "user_stopped"` on its immutable terminal task. A retained, resumable, unacknowledged aborted result projects `userStoppedRecoveryAvailable` separately from provider Model Recovery and the agent retry allowance. It is attention, never automatic work. Model RPCs cannot acknowledge or retry that parked result; the authenticated UI supplies a private Symbol grant for explicit resume or dismissal. Resume uses `retry_in_place` with an explicit provider/model/variant and creates one idempotent follow-up in the same child, preserving the assignment and checks. Ordinary child prompts neither mutate the old task nor acknowledge its envelope.

Operator Stop preparation persists a private `pending` request/lease identity before forwarding the native abort. Pending suppresses continuation, settlement, agent retry and automatic recovery; it grants no accepted-stop provenance. A2xx response accepts that exact request and then records `terminationIntent: user_stopped` on an active task. Rejection withdraws only its matching pending/uncertain receipt, preserving earlier accepted intent. Acceptance/withdrawal may resolve the private receipt after an independent terminal outcome without rewriting that outcome or its envelope; `hasAcceptedUserStop` gives all policies one authoritative acceptance predicate.

Pending receipts rearm after restart and expire through the existing `abortTimeoutMs` bound (default5seconds). A lost response becomes `uncertain` and active work settles as resumable `interrupted` with `Stop request outcome could not be confirmed`. It never infers acceptance or re-prompts the provider; only explicit UI-selected Resume/Dismiss may dispose of that result. A late exact response can still resolve its private receipt. New attempts remain isolated by task/lease identity. Legacy aborted/resumable records expose explicit selected-model recovery without claiming user-stop provenance.

Managed child prompts disable `todoread` and `todowrite` alongside provider-native `task` and `opencode_session_rename` on initial execution and every continuation. The parent retains task tracking and child title ownership; child tracking schemas add no execution authority. Read-only wildcard denial and native admission remain unchanged.


### Failure categories and specialist handoffs

Terminal error registry entries retain `v2Type`. Managed execution preserves
structured `provider.auth`, `ProviderAuthError`, and untyped HTTP 401/403 evidence
before reducing errors to persisted failure text; transport-looking messages cannot
turn those permanent access failures into automatic connection recovery. Historical
OpenCode Go subscription refusals remain classified as authentication failures.
Native permission capability refusals project `failureKind: runtime_capability`.
They allow result collection/abandonment but refuse model retry and continuation
attempts: repair/update the runtime, then start new work. UI explains that repair
instead of presenting a bare Error or suggesting provider connection recovery.

Managed specialist contracts request narrow searches and relevant source ranges,
reuse of supplied findings, and concise evidence handoffs naming owners, callers,
checks and unresolved questions. Rereading decisive source for verification stays
allowed; no tool-count or context-size limit substitutes for a grounded answer.


## Required verification completion

`required-checks.js` owns declared requirements and their existing durable receipts. Public projections use `pending`, `passed`, `failed`, `blocked`, `skipped`, or `waived`; historical `not-observed` receipts project as pending. `projectRequiredCheckCompletion` exposes `ready` and exact `remaining` names, statuses and reasons. No declared requirements preserves legacy readiness. Child text, screenshots alone and result disposition never create a pass. The scheduler refuses `continue` for a task with unmet declared requirements; report/detail reads, corrective work and root check reruns remain available.

Root objectives declare immutable requirements through `declare_checks`; exact
repetition is idempotent. Objective records live in the existing orchestration
ledger and use the same command observer, current-content proof, audited runner
correction and authenticated waiver rules as child tasks. `correct_objective_check`
retains the original declaration and receipt. The native host supplies current
root/directory/objective authority; ordinary model or compatibility RPC fields
cannot grant it. Objective-wide inspection includes root declarations and stale
requirements from already-collected children.
Objective records count toward the existing serialized ledger byte limit, with
no separate lifetime count ceiling. Confirmed native session deletion removes
its records; a current root may expire its own superseded records only after
the existing retention age and when no old task remains live or undispositioned.
Capacity pressure preserves current evidence and fails explicitly.

Optional `taskPrerequisites` reference a same-objective completed producer's
current passing check, exact declared coverage and content hash. Native start
uses `prerequisites: [{task_id, check_name, paths, content_hash}]`; the supplied
hash is only compared with host evidence. Admission and every new launch
revalidate it. A stale prerequisite holds that dependent with waiting kind
`prerequisites`, while independent work remains runnable. Observing an already
live child does not relaunch it. Retention protects producer records needed by
queued or active dependents rather than discarding their evidence under pressure.

Command checks retain their exact command and bounded project-relative source-file declarations. A pass requires canonical invocation identity, observed exit zero and matching before/after/current content hashes. A later edit invalidates it. A visual declaration adds `kind: "visual"` and `visual: {state: "populated", dataSource: "fixture" | "live", assertions: string[], reportPath: string}`. Its bounded JSON report must name the same state/data source, named assertion results `{name,status}` and nonempty evidence references `{path,sha256}`. The host reads and verifies those project-contained artifacts, retains their hashes, and rechecks them on projection. An observation's optional `servedFreshness` (`fresh`, `unknown` or `stale`, for loopback servers the check named) must be absent or `fresh` for a pass. Fixture evidence establishes fixture coverage only; it does not imply production coverage.

Requirements follow `dispatchGroupId`, the root objective user-message ID. `selectRequiredCheckTasks` supersedes an ancestor only when a retry in that objective retains an equivalent requirement set. Abandonment is not a waiver, and a new human objective does not inherit old groups. UI projections carry `verification.objectiveId` instead of exposing the private raw dispatch group. They include current hashes, readiness and observation time; the wire codec validates both declarations and verification.

Only the authenticated web UI owner can create a waived receipt, with a reason and exact current source hash. Scheduler waiver commits require `USER_CHECK_WAIVER`, a private in-process Symbol grant; ordinary check-recording and model RPC cannot create waivers. A source edit invalidates a waiver just as it invalidates a pass. Source files, tests and prior execution evidence remain intact.

Managed child creation carries the trusted `prewarmExecutionView` transport hint for Cursor (`cursor-acp`) or tasks satisfying `managedTaskMayWrite`. This advisory preparation overlaps private-view setup with dispatch; it does not change `mayWrite`, read-only provider admission, or tool permissions. Other inspection-only children do not request preparation.

Runtime replacement uses `withRuntimeRestart` to hold dispatch while reconciling
only terminal results and awaiting their atomic task/envelope commits before
controller teardown. Live, transient, relaunch, or unconfirmed cancellation
refuses replacement. `recoverStoppedRuntime(assertStopped)` is a private host
capability: the callback must reprove controller exit and execution drainage (or
cold absence of previous owners) at each serialized commit. It loads without
activating the scheduler and settles starting/running records as
interrupted, or aborted when user stop was accepted. Partial output, references,
operator stop identity, and history survive. It never calls the executor,
replays a resume, pumps queued tasks, or arms auto-resume; normal initialization
after readiness activates queued work. Failed writes retain the original record
and remain retryable under the same proof.

### Audited check runner correction

`check-correction.js` owns the pure correction contract. `validateCheckCorrection(correction, check)` accepts only the supported Edge runner correction, unchanged name/coverage and a host-pinned runner identity. `applyCheckCorrection({checks,receipts,history}, correction)` returns deeply frozen copies: only the selected command changes, its active receipt is removed, and the complete prior definition plus receipt and runner identity are appended to immutable audit history. It never creates passing evidence. The caller must persist the result atomically through the scheduler's existing authority and compare-and-set boundary. Stale prior commands or receipt mismatches refuse the commit. `validateCheckCorrectionHistory` validates up to 128 archived corrections within 256 KiB; reaching capacity refuses further corrections rather than discarding history.

The bounded contract corrects `npx vitest run supabase/functions/<function>/__tests__ [--maxWorkers=N]` to `npm run test:edge -- --function <function>`. The host must verify the repository-defined runner before supplying the correction; these pure shape validators are not proof of caller authority or script semantics. Arbitrary replacement commands, different function selectors, paths outside the same function and visual requirements are refused. Kind, purpose, prerequisites and paths remain unchanged. A genuine execution with fresh coverage evidence is still required afterward.

The scheduler exposes `correctRequiredCheck` only with the private `REQUIRED_CHECK_CORRECTION` Symbol grant, a live root/directory/objective fence and an authorization recheck inside its atomic commit. Terminal task mutations are limited to the validated appended correction and receipt invalidation; execution outcomes and old history remain immutable. `dispatchObjectiveId` is an optional host-captured original objective, independent of the assistant dispatch group. Legacy absence is preserved byte-for-byte; follow-ups inherit a bound objective. Check selection and duplicate suppression use this binding. Unresolved legacy lineage remains explicit blocked verification rather than disappearing after collection or equivalent-task supersession.

Compaction in `persistence.js` hard-protects collected grouped tasks with declared checks while their conversation remains active under the existing retention policy. A cached passing receipt cannot prove current source freshness, so it does not release this protection. Normal result disposition or idle-conversation expiry restores ordinary compaction. Count, byte and eager lineage limits report pressure rather than silently erasing live verification requirements.

Managed abort transport carries the current `taskId` and `leaseToken` alongside the canonical child identity, including silent-stream cleanup and retry preparation. Local native web/permit/task authorization refusals remain runtime failures even if retained text previously labeled them provider authentication.

Provider failure classification requires explicit authentication rejection or the
structured `provider.auth` category. Structured `provider.internal` remains an
internal failure even when its prose mentions authentication; generic process
exit/login advice cannot classify it as a sign-in failure. Managed read-only
prompt tools include read/glob/grep/webfetch and the fixed assigned-plan reader; unsupported native websearch is no
longer granted or advertised.

## Truthful check execution and assignment continuation

Required checks bind exact command, project-relative `cwd` (default `.`), named `environment` (native by default), and current declared-file bytes into one content identity. The observer accepts only matching canonical bash executions and rejects pipelines or ambiguous shell control as pass evidence. A canonical Docker/UID prerequisite failure may carry `environmentUnavailable` with a bounded diagnostic code and actionable hint; it remains explicitly skipped, keeps its nonzero exit receipt, never passes or waives checks, and does not suppress independent work. SQL, assertion and application failures keep their failed outcome.

Completed approved-plan assignments refuse retry/resume mutation. Managed prompt tool maps expose `devryan_plan_read` only when the task retains an assigned approved snapshot. Acknowledged-result replies explicitly direct the parent to continue remaining work from confirmed evidence under a new closed scope.

Only complete canonical process output can establish an environment skip. Skipped checks permit disposition and closeout with completion status `skipped`, never `passed`; SQL/assertion/application failures remain blocking. Content changes invalidate skip receipts as well as passes.
