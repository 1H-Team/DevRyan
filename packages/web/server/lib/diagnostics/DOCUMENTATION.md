# Diagnostics

Journal sanitization retains managed-wait task selections and `until: settled`, plan-save `sourceMessageID`, and finite canonical-context cause classifications. `scripts/journal.mjs summary` reports nonzero canonical command exits separately from tool-status errors and includes managed wait selections; a completed shell tool with exit 1 is not silently counted as successful verification.

The diagnostics module exposes the always-on local harness journal without
uploading it. `GET /api/diagnostics/status` reports bounded storage health,
including `sessionCount`, plus `commandDeadlineRecovery` with active,
recovered, and unresolved counts plus the latest sanitized outcome/error,
and `eventLoop` (`windowMs`, `p50Ms`, `p99Ms`, `maxMs`): the host process's
event-loop delay since the previous status read (in Electron, the main
thread that also serves UI IPC and SSE; each read starts a new window), and
`ledgerWorker` (`running`, `pendingCalls`, `heapUsedMB`, `heapTotalMB`): the
session mutation ledger's worker thread, or `null` when the ledger runs inline;
`DELETE /api/diagnostics?range=24h|7d|14d|all`
removes records in the selected recent window (or every session/runtime bucket
plus legacy segments for `all`) while leaving chat history untouched, for an
administrator, local access or edit access to the About settings page;
`POST /api/diagnostics/export` streams a branded task- or runtime-scoped ZIP;
and `POST /api/diagnostics/sanitize` lets existing support text use the same
redactor.

Version 2 exports contain a manifest, redaction report, one sanitized NDJSON
file per included session, `runtime.ndjson`, `sessions/index.json`, correlated
durable worktree receipts, optional turn-evidence records, decompressed
plain-text sanitized blobs, and a sharing warning. Task scope includes the
requested session and descendants discovered from canonical session events.
Every textual export entry receives a second deny-pattern pass.

Electron owns the native save dialog and streams the local HTTP response into a
private sibling temporary file before fsync and rename. Browser web downloads the
streamed response through the browser download surface. Native hosts remove
abandoned diagnostics temporary files after 24 hours.

The administrator Error Logs surface is a separate multi-user audit contract,
not the local harness journal. Error Log event UUIDs are durable locators for a
bounded sanitized administrative summary and classification; they are not
journal record IDs and are not expected to appear in journal content. Resolve a
UUID through the Error Log detail API, capture its `sessionId`, timestamp,
action/kind, and available `callId`, `toolId`, `messageId`, or `taskId`, then
query the corresponding host journal by session and strongest identifier (for
example, `bun scripts/journal.mjs show <sessionID> --grep <callId>`). Fall back
to another identifier or a bounded timestamp window and run
`bun scripts/journal.mjs gaps` before drawing conclusions. Prompts, tool output,
lifecycle ordering, recovery behavior, and detailed failure evidence come from
the journal. If it is unavailable, expired, or contains a qualifying gap,
report that limitation instead of reconstructing evidence.

The Error Log `DELETE /api/error-logs` snapshot clear uses the durable audit
outbox barrier and the `20260810182541_clear_managed_error_diagnostics`
Supabase migration; clearing either store never implicitly clears the other.

Journal summaries report Bash share across all observed tool calls and tools per deduplicated canonical native `step-link` assistant. A missing primary-step observation leaves the ratio unavailable; prepared model requests are counted separately by kind. Compaction triggers and outcomes are deduplicated by trigger ID. Token/cache rows remain observations, not active context snapshots or a comparison of different agent workloads.
