//! Every planted difference the families' sources hold (`plant::on` sites),
//! by family, with the change it makes. The runner refuses any other name,
//! and a test checks this list against the sources.

use crate::plant::Plant;

const fn plant(id: &'static str, family: &'static str, change: &'static str) -> Plant {
    Plant { id, family, change }
}

pub const PLANTS: &[Plant] = &[
    plant("native-cursor-text-array-is-record", "native-cursor-text", "an array counts as a record"),
    plant(
        "native-cursor-text-reasoning-dropped",
        "native-cursor-text",
        "a reasoning part never has provenance",
    ),
    plant(
        "native-cursor-text-id-unchecked",
        "native-cursor-text",
        "a part id that is no string passes the first check",
    ),
    plant(
        "native-cursor-text-state-swapped",
        "native-cursor-text",
        "text parts read the metadata, reasoning parts providerState",
    ),
    plant(
        "native-cursor-text-missing-namespace-true",
        "native-cursor-text",
        "a state without a devryan record has provenance",
    ),
    plant(
        "native-cursor-text-wrong-namespace",
        "native-cursor-text",
        "the cursor record is read from devryan.native",
    ),
    plant(
        "native-cursor-text-missing-cursor-true",
        "native-cursor-text",
        "a devryan record without a cursor record has provenance",
    ),
    plant(
        "native-cursor-text-owner-key",
        "native-cursor-text",
        "the owner is read from cursor.id, not cursor.partID",
    ),
    plant("native-cursor-text-any-string-owner", "native-cursor-text", "any string owner matches"),
    plant("native-cursor-text-negated", "native-cursor-text", "the owner comparison is negated"),
    plant("tool-status-no-lowercase", "tool-status", "the status is not lower-cased"),
    plant("tool-status-hyphen-kept", "tool-status", "hyphens are kept"),
    plant("tool-status-underscore-kept", "tool-status", "underscores are kept"),
    plant("tool-status-empty-kept", "tool-status", "an empty normalized status is returned as \"\""),
    plant("tool-status-pending-not-active", "tool-status", "pending is not an active status"),
    plant("tool-status-canceled-not-final", "tool-status", "canceled is not a final status"),
    plant("tool-status-infinite-timestamp", "tool-status", "an infinite time counts as a timestamp"),
    plant("tool-status-range-inclusive", "tool-status", "an end equal to the start is an invalid range"),
    plant("tool-status-unknown-not-in-flight", "tool-status", "an unknown status is not in flight"),
    plant(
        "tool-status-finalized-ignores-range",
        "tool-status",
        "an invalid time range does not prevent finalization",
    ),
    plant("sanitize-patch-kept", "sanitize", "the patch field is not stripped"),
    plant("sanitize-holes-filled", "sanitize", "a hole in diffs becomes undefined"),
    plant("sanitize-falsy-entry-object", "sanitize", "a falsy diff entry becomes an empty object"),
    plant("sanitize-non-string-stripped", "sanitize", "a content field is stripped whatever its type"),
    plant("sanitize-strip-in-place", "sanitize", "the entry is stripped in place, not copied"),
    plant("sanitize-first-field-only", "sanitize", "only the first content field of an entry is stripped"),
    plant("sanitize-always-copies", "sanitize", "the target is copied even when nothing was stripped"),
    plant("sanitize-summary-shared", "sanitize", "the original summary gets the stripped diffs"),
    plant("sanitize-summary-key-last", "sanitize", "the summary member moves last in the copy"),
    plant("sanitize-result-prototype-less", "sanitize", "the copy has no prototype"),
    plant("tool-output-status-done", "tool-output", "a completed tool part is one whose status is done"),
    plant("tool-output-truthy-marker", "tool-output", "any truthy outputOmitted marks the output omitted"),
    plant("tool-output-negative-bytes", "tool-output", "a negative byte count is returned"),
    plant("tool-output-ids-unchecked", "tool-output", "keepFullToolOutput does not compare the part ids"),
    plant("tool-output-bytes-kept", "tool-output", "the restored state keeps outputBytes"),
    plant(
        "tool-output-metadata-dropped",
        "tool-output",
        "the restored state does not take the existing metadata",
    ),
    plant(
        "tool-output-never-keeps-existing",
        "tool-output",
        "an equal restored part is returned instead of the existing one",
    ),
    plant(
        "tool-output-first-loaded-wins",
        "tool-output",
        "the first loaded part of an id wins, not the last",
    ),
    plant(
        "tool-output-any-loaded",
        "tool-output",
        "a loaded part replaces the omitted one even when it is not a full output",
    ),
    plant(
        "tool-output-always-copies",
        "tool-output",
        "mergeLoadedToolOutput copies the list even when nothing was restored",
    ),
    plant("message-order-infinite-time", "message-order", "an infinite created time is used, not 0"),
    plant("message-order-ids-reversed", "message-order", "ids break ties in descending order"),
    plant("message-order-ids-ignored", "message-order", "ids do not break ties"),
    plant("message-order-sort-unstable", "message-order", "equal messages come out in reverse order"),
    plant(
        "message-order-insert-before-equal",
        "message-order",
        "an inserted message goes before its equals",
    ),
    plant("message-order-find-last", "message-order", "findMessageIndex returns the last match"),
    plant(
        "message-order-before-copies",
        "message-order",
        "messagesBefore copies the list when the marker is missing",
    ),
    plant("message-order-before-includes-marker", "message-order", "messagesBefore includes the marker"),
    plant(
        "message-order-from-missing-keeps-all",
        "message-order",
        "messagesFrom returns every message when the marker is missing",
    ),
    plant("message-order-from-excludes-marker", "message-order", "messagesFrom leaves the marker out"),
    plant("session-diff-stats-negative-kept", "session-diff-stats", "a negative count is kept"),
    plant("session-diff-stats-true-counts", "session-diff-stats", "true counts as 1"),
    plant("session-diff-stats-string-unparsed", "session-diff-stats", "a numeric string counts 0"),
    plant(
        "session-diff-stats-deletions-ignored",
        "session-diff-stats",
        "diff entries' deletions are not summed",
    ),
    plant(
        "session-diff-stats-totals-need-both",
        "session-diff-stats",
        "summary totals are used only when both are given",
    ),
    plant(
        "session-diff-stats-scoped-trusts-totals",
        "session-diff-stats",
        "the scoped totals trust bare additions and deletions",
    ),
    plant(
        "session-diff-stats-backslash-kept",
        "session-diff-stats",
        "backslashes in touched paths are kept",
    ),
    plant(
        "session-diff-stats-additions-key",
        "session-diff-stats",
        "working-tree stats are read from additions, not insertions",
    ),
    plant("session-diff-stats-files-kept", "session-diff-stats", "the untrusted files count is kept"),
    plant(
        "session-diff-stats-unchanged-copied",
        "session-diff-stats",
        "a target with nothing untrusted is copied",
    ),
    plant("session-working-no-trim", "session-working", "finish and status are not trimmed"),
    plant("session-working-tool-calls-terminal", "session-working", "a tool-calls finish is terminal"),
    plant("session-working-zero-completed", "session-working", "a completed time of 0 counts"),
    plant(
        "session-working-streaming-ignored",
        "session-working",
        "streaming: true does not make a turn incomplete",
    ),
    plant("session-working-done-not-complete", "session-working", "a done status does not complete a turn"),
    plant(
        "session-working-in-flight-is-unfinalized",
        "session-working",
        "a tool part is in flight when it is not finalized",
    ),
    plant(
        "session-working-output-ignored",
        "session-working",
        "a part's output does not make a visible summary",
    ),
    plant(
        "session-working-status-not-authoritative",
        "session-working",
        "a session status does not decide working on its own",
    ),
    plant(
        "session-working-parts-always-last",
        "session-working",
        "live parts always belong to the last message",
    ),
    plant(
        "session-working-scan-past-user",
        "session-working",
        "the backward scan for the live message does not stop at a user message",
    ),
    plant(
        "live-aggregate-created-ignored",
        "live-aggregate",
        "a session without an updated time sorts as 0, its created time ignored",
    ),
    plant(
        "live-aggregate-signature-without-title",
        "live-aggregate",
        "the session signature leaves the title out",
    ),
    plant("live-aggregate-busy-over-retry", "live-aggregate", "busy outranks retry"),
    plant(
        "live-aggregate-attempt-ignored",
        "live-aggregate",
        "statuses that differ by attempt are equivalent",
    ),
    plant(
        "live-aggregate-priority-ties-keep-first",
        "live-aggregate",
        "a status of equal priority does not replace the candidate",
    ),
    plant(
        "live-aggregate-missing-session-zero",
        "live-aggregate",
        "a status whose session is missing ranks as updated at 0, not -1",
    ),
    plant(
        "live-aggregate-identity-not-shortcut",
        "live-aggregate",
        "the same list is compared member by member",
    ),
    plant(
        "live-aggregate-missing-key-equal",
        "live-aggregate",
        "a key missing from the right map is no difference",
    ),
    plant(
        "live-aggregate-ties-keep-first",
        "live-aggregate",
        "a session updated at the same time does not replace the earlier one",
    ),
    plant("live-aggregate-oldest-first", "live-aggregate", "sessions are sorted oldest first"),
    plant("optimistic-parts-unfiltered", "optimistic", "parts without an id are kept"),
    plant("optimistic-duplicate-parts", "optimistic", "a part whose id is present is merged again"),
    plant("optimistic-unchanged-parts-copied", "optimistic", "an unchanged part list is copied"),
    plant("optimistic-confirmed-also-inserted", "optimistic", "a confirmed message is inserted again"),
    plant("optimistic-empty-part-pages", "optimistic", "a message without parts gets a part page"),
    plant("optimistic-cursor-dropped", "optimistic", "the merged page has no cursor member"),
    plant("optimistic-add-duplicates", "optimistic", "a message already present is inserted again"),
    plant(
        "optimistic-add-replaces-list",
        "optimistic",
        "the session's message list is replaced, not changed in place",
    ),
    plant("optimistic-remove-keeps-message", "optimistic", "the removed message stays in the list"),
    plant("optimistic-remove-keeps-parts", "optimistic", "the removed message's parts stay"),
    plant(
        "revert-transactions-revert-key",
        "revert-transactions",
        "a session's revert marker is read from revert.id",
    ),
    plant(
        "revert-transactions-failed-counts",
        "revert-transactions",
        "a failed transaction's message still counts",
    ),
    plant(
        "revert-transactions-session-argument-ignored",
        "revert-transactions",
        "the session given is ignored and looked up again",
    ),
    plant(
        "revert-transactions-failed-hides",
        "revert-transactions",
        "a failed transaction's hidden set still hides",
    ),
    plant("revert-transactions-hidden-set-ignored", "revert-transactions", "the hidden set never hides"),
    plant(
        "revert-transactions-unchanged-list-hides",
        "revert-transactions",
        "a message list the marker does not cut still hides",
    ),
    plant(
        "revert-transactions-visible-hidden",
        "revert-transactions",
        "a message before the marker is hidden",
    ),
    plant(
        "revert-transactions-missing-session-visible",
        "revert-transactions",
        "a transaction whose session is missing hides nothing",
    ),
    plant(
        "revert-transactions-any-session-hides",
        "revert-transactions",
        "a transaction hides whatever the session's effective marker",
    ),
    plant(
        "revert-transactions-filter-without-marker",
        "revert-transactions",
        "filterMessagesForRevert cuts even without a marker",
    ),
    plant("materialization-skip-types-ignored", "materialization", "parts of a skipped type are kept"),
    plant(
        "materialization-part-content-ignored",
        "materialization",
        "part snapshots with the same ids are equivalent whatever their content",
    ),
    plant(
        "materialization-incomplete-replaces-complete",
        "materialization",
        "an incomplete assistant snapshot replaces a complete one",
    ),
    plant(
        "materialization-unchanged-messages-copied",
        "materialization",
        "an unchanged message list is sorted into a copy",
    ),
    plant("materialization-part-time-ignored", "materialization", "a part's own time.end is no end time"),
    plant(
        "materialization-finalized-tool-replaced",
        "materialization",
        "an in-flight tool snapshot replaces a finalized tool part",
    ),
    plant(
        "materialization-diverging-text-kept",
        "materialization",
        "a longer local text is kept even when the snapshot's text diverges from it",
    ),
    plant(
        "materialization-missing-live-parts-dropped",
        "materialization",
        "live streaming parts the snapshot lacks are dropped",
    ),
    plant(
        "materialization-session-summary-kept",
        "materialization",
        "the session's untrusted diff summary is kept",
    ),
    plant(
        "materialization-user-envelope-materialized",
        "materialization",
        "a user record without a parts list is materialized",
    ),
    plant(
        "materialization-status-without-own-key",
        "materialization",
        "a session with no message key has messages",
    ),
    plant(
        "materialization-always-renderable",
        "materialization",
        "a session missing assistant parts is renderable",
    ),
    // The C0i review's 38 (its `rv-*`), kept as switches since its fix round: the JavaScript semantics (`js`), the
    // families, and the runner's codec and protocol writer (`runner`).
    plant("rv-space-nel", "js", "U+0085 counted as white space"),
    plant("rv-space-no-feff", "js", "U+FEFF not counted as white space"),
    plant("rv-trim-start-only", "js", "trim removes leading white space only"),
    plant("rv-lower-ascii", "js", "toLowerCase maps ASCII letters only"),
    plant("rv-lower-no-final-sigma", "js", "toLowerCase without the Final_Sigma rule"),
    plant("rv-lower-lone-fffd", "js", "toLowerCase writes a lone surrogate as U+FFFD"),
    plant("rv-num-exp-20", "js", "Number::toString switches to an exponent from 1e20"),
    plant("rv-num-empty-nan", "js", "Number('') is NaN"),
    plant("rv-num-signed-hex", "js", "Number('-0x10') is -16"),
    plant("rv-num-lenient-suffix", "js", "Number('12px') is 12"),
    plant("rv-index-max", "js", "4294967295 taken as an array index"),
    plant("rv-props-insertion-order", "js", "integer-like keys kept in insertion order"),
    plant("rv-truthy-negative-zero", "js", "-0 is truthy"),
    plant("rv-eq-nan", "js", "NaN === NaN"),
    plant("rv-join-null-text", "js", "join writes null and undefined as text"),
    plant("rv-lt-codepoint", "js", "< compares strings by code point"),
    plant("rv-max-neg-zero", "js", "Math.max(+0, -0) gives its second argument"),
    plant("rv-member-no-prototype", "js", "member reads see no Object.prototype member"),
    plant("rv-in-own-only", "js", "the in operator sees own members only"),
    plant("rv-json-neg-zero", "js", "JSON.stringify writes -0"),
    plant("rv-json-undefined-member-null", "js", "JSON.stringify writes an undefined member as null"),
    plant("rv-mapkey-signed-zero", "js", "Map keys tell -0 from +0"),
    plant("rv-sort-undefined-kept", "js", "sort hands undefined to the comparator in place"),
    plant("rv-sort-unstable-ties", "js", "sort puts equal elements before their earlier equals"),
    plant("rv-nct-owner-svz", "native-cursor-text", "the owner check is SameValueZero"),
    plant("rv-la-status-candidate-svz", "live-aggregate", "status candidates matched by SameValueZero"),
    plant("rv-mat-message-json-ignored", "materialization", "a merged message's JSON text not compared"),
    plant("rv-mat-len-strict", "materialization", "an existing list that is no array not taken as empty"),
    plant("rv-op-id-nonnull", "optimistic", "renderable parts are those with a non-null id"),
    plant("rv-rt-hidden-array-ok", "revert-transactions", "an array taken as a hidden set"),
    plant(
        "rv-sds-first-backslash-only",
        "session-diff-stats",
        "only the first backslash of a path replaced",
    ),
    plant("rv-sds-strip-all-dot-slash", "session-diff-stats", "every leading ./ stripped"),
    plant("rv-sw-lower-then-trim", "session-working", "lower-cased before it is trimmed"),
    plant("rv-sz-empty-string-kept", "sanitize", "an empty string field not stripped"),
    plant("rv-to-zero-bytes-rejected", "tool-output", "zero omitted bytes rejected"),
    plant("rv-ts-no-line-separators", "tool-status", "U+2028 and U+2029 not removed"),
    plant("rv-codec-negative-zero-lost", "runner", "the codec writes -0 as 0"),
    plant("rv-json-raw-line-separators", "runner", "U+2028 and U+2029 written raw on the protocol line"),
    // Package C2: `part-delta` and `message-fetch`, and the runner's port objects (reads, port functions answered
    // from the group's env, effect binds by group position).
    plant("part-delta-overlap-floor-four", "part-delta", "a 4-unit partial overlap is swallowed"),
    plant(
        "part-delta-full-drop-always-logged",
        "part-delta",
        "a dropped full delta is logged at any length",
    ),
    plant(
        "part-delta-debug-unread",
        "part-delta",
        "the debug method called without reading syncDebug.partDelta",
    ),
    plant("part-delta-repeat-names-swapped", "part-delta", "repeatCollapsed names the other collapse pass"),
    plant("part-delta-line-repeat-kept", "part-delta", "a restated line is not de-duplicated"),
    plant(
        "part-delta-first-copy-separator",
        "part-delta",
        "a collapsed line keeps the first copy's line break",
    ),
    plant(
        "part-delta-jammed-scan-one-short",
        "part-delta",
        "the jammed-repeat scan looks for the second copy one unit short of half the rest",
    ),
    plant(
        "part-delta-malformed-line-kept",
        "part-delta",
        "the malformed-tool-call removal stops before the line break (lines no longer joined)",
    ),
    plant(
        "part-delta-diagnostic-end-short",
        "part-delta",
        "a removed diagnostic's match ends one code unit early",
    ),
    plant(
        "part-delta-diagnostic-space-kept",
        "part-delta",
        "the white space before a diagnostic (\\s*) is kept",
    ),
    plant(
        "part-delta-blank-runs-kept",
        "part-delta",
        "runs of three or more line breaks are not cut to two",
    ),
    plant("part-delta-curly-apostrophe", "part-delta", "the workaround line's ['’] class takes no ’"),
    plant(
        "part-delta-reasoning-lines-stripped",
        "part-delta",
        "reasoning text loses the cursor workaround lines too",
    ),
    plant(
        "part-delta-tail-from-last-line",
        "part-delta",
        "past the scan limit the tail starts at the last line",
    ),
    plant(
        "part-delta-tail-dedupe-skipped",
        "part-delta",
        "past the scan limit the restated tail line is kept",
    ),
    plant(
        "part-delta-scan-limit-strict",
        "part-delta",
        "a combined value of exactly 2,048 units skips the full collapse",
    ),
    plant("part-delta-output-collapsed", "part-delta", "an output field delta collapses repeats like text"),
    plant("message-fetch-limit-ceil", "message-fetch", "a fetch limit is rounded up (0.5 becomes 1)"),
    plant("message-fetch-limit-zero-kept", "message-fetch", "a fetch limit of 0 is kept as 0"),
    plant(
        "message-fetch-page-limit-min",
        "message-fetch",
        "the page limit is the smaller of 200 and the limit",
    ),
    plant(
        "message-fetch-retained-count-ignored",
        "message-fetch",
        "the materialized count is not retained",
    ),
    plant("message-fetch-full-page-complete", "message-fetch", "a full page counts as the last one"),
    plant("message-fetch-cursor-kept", "message-fetch", "a complete page keeps its cursor"),
    plant("message-fetch-empty-id-counts", "message-fetch", "a record with an empty info id has info"),
    plant("message-fetch-provenance-ignored", "message-fetch", "native cursor text is normalized too"),
    plant(
        "message-fetch-user-as-assistant",
        "message-fetch",
        "every role's text is normalized as the assistant's",
    ),
    plant(
        "message-fetch-unchanged-copied",
        "message-fetch",
        "a record whose parts did not change is copied",
    ),
    plant(
        "message-fetch-error-text-ignored",
        "message-fetch",
        "an error's `error` text is not its message",
    ),
    plant("message-fetch-status-unset", "message-fetch", "the failure's status is not set on the error"),
    plant("message-fetch-no-data-500", "message-fetch", "a result without data fails with status 500"),
    plant(
        "runner-port-answer-skips-one",
        "runner",
        "a port call is answered one env item past its place in the group",
    ),
    plant(
        "runner-effect-bind-next-index",
        "runner",
        "an effect's arguments are bound as the group's next effect",
    ),
    plant(
        "runner-port-member-always-read",
        "runner",
        "a port object's member is always a read, never a port function",
    ),
    plant(
        "runner-read-unrecorded",
        "runner",
        "a port object's member read is answered but not reported as an effect",
    ),
    plant("runner-read-identity-lost", "runner", "a read's value is rebuilt outside the case's identities"),
    // The toys (src/toys.rs): what the runner does with port calls, continuations and module state, planted.
    plant("toy-relay-settle-one-hop-early", "toy-relay", "the settle chain logs one job early"),
    plant("toy-relay-tally-stateless", "toy-relay", "the call counter is not kept between calls"),
    plant("toy-relay-pair-swapped", "toy-relay", "pair returns its two port answers in the other order"),
    plant(
        "reducer-activity-first-user-message",
        "reducer",
        "the latest user activity keeps the first visible user message's time, not the largest",
    ),
    plant(
        "reducer-activity-goes-back",
        "reducer",
        "a user message older than the recorded activity still moves the activity (the >= guard dropped)",
    ),
    plant(
        "reducer-archived-kept",
        "reducer",
        "session.updated for an archived session keeps it in the list like any update",
    ),
    plant(
        "reducer-assistant-never-normalized",
        "reducer",
        "assistant parts are never normalized (shouldNormalizeAssistantPart always false)",
    ),
    plant(
        "reducer-created-total-not-counted",
        "reducer",
        "session.created of a new root session leaves sessionTotal as it was",
    ),
    plant(
        "reducer-dedupe-field-not-consumed",
        "reducer",
        "a delta keeps its field in __dedupeNextDeltaFields instead of consuming it",
    ),
    plant(
        "reducer-dedupe-fields-dropped",
        "reducer",
        "a part snapshot never marks fields for delta de-duplication",
    ),
    plant(
        "reducer-deleted-todo-callback-skipped",
        "reducer",
        "session.deleted does not call onSetSessionTodo(id, undefined)",
    ),
    plant(
        "reducer-delta-resolver-ignored",
        "reducer",
        "message.part.delta never asks resolveSessionIDForMessage (a skipped callback)",
    ),
    plant(
        "reducer-delta-sanitize-skipped",
        "reducer",
        "a text delta is never normalized as assistant text",
    ),
    plant(
        "reducer-diff-always-changed",
        "reducer",
        "session.diff writes even an equivalent diff list (identity lost)",
    ),
    plant(
        "reducer-empty-parts-kept",
        "reducer",
        "removing the last part keeps an empty list instead of deleting the message's entry",
    ),
    plant(
        "reducer-error-guard-kept",
        "reducer",
        "session.error does not clear the abort guard (a skipped port call)",
    ),
    plant(
        "reducer-final-tool-not-preserved",
        "reducer",
        "a final tool part is replaced by a later non-final snapshot",
    ),
    plant(
        "reducer-global-connected-ignored",
        "reducer",
        "server.connected gives null instead of a refresh",
    ),
    plant(
        "reducer-hidden-activity-kept",
        "reducer",
        "removing a message a revert hides does not recompute user activity",
    ),
    plant(
        "reducer-hidden-message-kept",
        "reducer",
        "message.updated for a message a revert hides inserts it instead of removing it",
    ),
    plant(
        "reducer-longer-local-dropped",
        "reducer",
        "a stale streaming snapshot replaces the longer local text",
    ),
    plant("reducer-lsp-callback-skipped", "reducer", "lsp.updated does not call onLoadLsp"),
    plant(
        "reducer-materialization-session-dropped",
        "reducer",
        "the materialization request has no sessionID member",
    ),
    plant(
        "reducer-message-parts-not-normalized",
        "reducer",
        "an assistant message update never normalizes its stored parts",
    ),
    plant(
        "reducer-new-turn-guard-kept",
        "reducer",
        "a user message that advances the turn does not clear the abort guard",
    ),
    plant(
        "reducer-optimistic-kept",
        "reducer",
        "a server part does not replace the optimistic part of its type",
    ),
    plant(
        "reducer-project-replaced",
        "reducer",
        "applyGlobalProject replaces a known project instead of merging it into the stored one",
    ),
    plant(
        "reducer-provisional-before-normalize",
        "reducer",
        "the provisional message (its clock read) is made before the part is normalized (effect order)",
    ),
    plant(
        "reducer-provisional-clock-always",
        "reducer",
        "the provisional message always takes Date.now(), never the part's start time (a wrong clock use)",
    ),
    plant(
        "reducer-provisional-not-inserted",
        "reducer",
        "a live part of an unknown message creates no provisional message",
    ),
    plant("reducer-question-rejected-ignored", "reducer", "question.rejected leaves the question in place"),
    plant(
        "reducer-refresh-directory",
        "reducer",
        "server.instance.disposed calls onRefresh with the event's directory instead of \"\"",
    ),
    plant("reducer-removed-message-parts-kept", "reducer", "message.removed keeps the message's parts"),
    plant(
        "reducer-request-appended",
        "reducer",
        "a new permission or question is appended instead of inserted by id",
    ),
    plant(
        "reducer-resend-revert-kept",
        "reducer",
        "a session whose committed revert resend is in flight keeps its revert marker (the port's answer ignored)",
    ),
    plant(
        "reducer-retry-attempt-ignored",
        "reducer",
        "retry statuses that differ only by attempt count as equal",
    ),
    plant("reducer-search-reversed", "reducer", "the binary search goes the wrong way on a miss"),
    plant(
        "reducer-skipped-part-unlogged",
        "reducer",
        "a skipped part type is not logged (a skipped debug call)",
    ),
    plant(
        "reducer-stale-message-parts-kept",
        "reducer",
        "session.deleted keeps the parts keyed by the session's message ids",
    ),
    plant(
        "reducer-status-unfiltered",
        "reducer",
        "session.status bypasses the abort guard filter (a skipped port call)",
    ),
    plant(
        "reducer-summary-memo-off",
        "reducer",
        "the session summary memo is never read: a fresh copy each time (identity lost)",
    ),
    plant("reducer-todo-callback-skipped", "reducer", "todo.updated does not call onSetSessionTodo"),
    plant("reducer-tokens-ignored", "reducer", "message token payloads never count as a change"),
    plant("reducer-total-unclamped", "reducer", "sessionTotal may go below zero"),
    plant("reducer-trim-ignores-active", "reducer", "trimSessions evicts a session with a live status"),
    plant(
        "reducer-trim-pops-newest",
        "reducer",
        "trimSessions evicts from the end of the list instead of the front",
    ),
    plant("reducer-unchanged-debug-skipped", "reducer", "an unchanged message update is not logged"),
    plant(
        "reducer-vcs-keeps-record",
        "reducer",
        "vcs.branch.updated keeps the record's other members (default_branch)",
    ),
    plant("reducer-cursor-error-title-meaningful", "reducer", "a cursor-acp error title is no placeholder"),
    plant(
        "reducer-equal-records-differ",
        "reducer",
        "session records never compare equal (identity lost, no-op updates write)",
    ),
    plant(
        "reducer-invalid-lifecycle-kept",
        "reducer",
        "the decode boundary keeps invalid lifecycle values",
    ),
    plant(
        "reducer-lifecycle-not-merged",
        "reducer",
        "an accepted session record does not keep the stored record's lifecycle facts",
    ),
    plant("reducer-older-session-accepted", "reducer", "an older session record is accepted as current"),
    plant(
        "reducer-title-not-preserved",
        "reducer",
        "a placeholder title replaces the stored meaningful title",
    ),
    plant("reducer-viewed-unread", "reducer", "the viewed lifecycle timestamp is never read"),
    plant(
        "runner-clock-step-now",
        "runner",
        "a clock read gets the step's time instead of the recording's value",
    ),
    plant("runner-clock-unrecorded", "runner", "a clock read makes no effect"),
    plant(
        "runner-injected-wrong-name",
        "runner",
        "every injected callback is taken for the port onRefresh",
    ),
    // Package C4: the zustand store shared by the store families (`families/store.rs`, scored on every judged family
    // as the runner's own are), the runner's store protocol, and the four store families.
    plant("store-set-same-notifies", "runner", "a set of the same state still notifies"),
    plant(
        "store-set-replaces",
        "runner",
        "a partial state replaces the state instead of being merged into it",
    ),
    plant("store-listeners-reversed", "runner", "the listeners are called last-subscribed first"),
    plant("store-notify-skipped", "runner", "the engine's listener makes no notify effect"),
    plant("store-notify-previous-is-state", "runner", "a notification's previous state is the new state"),
    plant("store-notify-doubled", "runner", "every notification is made twice"),
    plant(
        "store-unsubscribe-kept",
        "runner",
        "the handed-out unsubscribe removes nothing and answers false",
    ),
    plant("store-seed-lets-unassigned", "runner", "a seed leaves the module's let bindings as they were"),
    plant(
        "runner-entry-at-end",
        "runner",
        "the entry state is taken when the case ends, not before its first input",
    ),
    plant("runner-end-state-skipped", "runner", "no end state is taken"),
    plant("runner-state-changes-dropped", "runner", "every step's change set of state is empty"),
    plant(
        "runner-map-part-unshared",
        "runner",
        "a change set's Map path member is a fresh object in every path",
    ),
    plant(
        "runner-seed-module-not-in-place",
        "runner",
        "a seed rebuilds the const module containers instead of bringing them in place",
    ),
    plant(
        "runner-seed-actions-misbound",
        "runner",
        "a seed binds each recorded action to the module's next one",
    ),
    plant(
        "runner-handed-out-misbound",
        "runner",
        "a handed-out name names the store's getState, not what the step returned",
    ),
    plant("runner-subscriber-not-per-step", "runner", "a subscriber's port is not named by its step"),
    plant("runner-updater-port-renamed", "runner", "setState's updater is the port setter"),
    plant("runner-notify-state-unbound", "runner", "what a store notified with is not bound"),
    plant("runner-callback-no-state", "runner", "a callback step takes no state"),
    plant("global-sync-set-twice", "global-sync-store", "actions.set sets twice"),
    plant("global-sync-set-ignores-patch", "global-sync-store", "actions.set sets an empty patch"),
    plant("global-sync-set-replaces", "global-sync-store", "actions.set replaces the state with the patch"),
    plant("global-sync-epoch-plus-two", "global-sync-store", "retryBootstrap adds 2 to the epoch"),
    plant(
        "global-sync-epoch-from-initial",
        "global-sync-store",
        "retryBootstrap counts from the initial state's epoch",
    ),
    plant("global-sync-retry-ready", "global-sync-store", "retryBootstrap sets ready true"),
    plant("global-sync-retry-ready-dropped", "global-sync-store", "retryBootstrap leaves ready as it was"),
    plant(
        "global-sync-retry-in-place",
        "global-sync-store",
        "retryBootstrap changes the state in place (no notification)",
    ),
    plant(
        "session-worktree-set-in-place",
        "session-worktree-store",
        "setAttachment changes the Map in place (no notification)",
    ),
    plant(
        "session-worktree-set-drops-others",
        "session-worktree-store",
        "setAttachment starts from an empty Map",
    ),
    plant(
        "session-worktree-set-prepends",
        "session-worktree-store",
        "setAttachment puts the session first in the Map",
    ),
    plant(
        "session-worktree-get-first",
        "session-worktree-store",
        "getAttachment answers the first attachment",
    ),
    plant(
        "session-worktree-get-null",
        "session-worktree-store",
        "getAttachment answers null for a missing session",
    ),
    plant("session-worktree-clear-kept", "session-worktree-store", "clearAttachment deletes nothing"),
    plant(
        "session-worktree-clear-absent-unchanged",
        "session-worktree-store",
        "clearAttachment of a missing session keeps the state (no notification)",
    ),
    plant(
        "session-worktree-clear-replaces-state",
        "session-worktree-store",
        "clearAttachment replaces the state, its actions lost",
    ),
    plant(
        "selection-variant-key-unslashed",
        "selection-store",
        "the variant key is providerId and modelId run together",
    ),
    plant(
        "selection-restored-choice-not-written",
        "selection-store",
        "markSessionUserChoiceRestored writes nothing",
    ),
    plant(
        "selection-intent-not-copied",
        "selection-store",
        "a selection intent is stored as given, not copied",
    ),
    plant(
        "selection-last-provider-kept",
        "selection-store",
        "saveSessionModelSelection keeps the last used provider",
    ),
    plant(
        "selection-builder-clearance-kept",
        "selection-store",
        "a non-builder agent keeps the builder handoff clearance",
    ),
    plant(
        "selection-clearance-untrimmed",
        "selection-store",
        "hasBuilderHandoffClearance does not trim the session id",
    ),
    plant(
        "selection-explicit-plan-keeps-restored",
        "selection-store",
        "setSessionPlanMode keeps the restored marker",
    ),
    plant(
        "selection-restore-overrides-explicit",
        "selection-store",
        "restoreSessionPlanMode overrides an explicit toggle",
    ),
    plant(
        "selection-default-always-copied",
        "selection-store",
        "setDefaultPlanModeSelection always sets a new state",
    ),
    plant(
        "selection-draft-plan-in-place",
        "selection-store",
        "setDraftPlanMode changes the Map in place (no notification)",
    ),
    plant(
        "selection-plan-mode-session-ignored",
        "selection-store",
        "setPlanModeSelection ignores the session",
    ),
    plant("selection-plan-mode-draft-ignored", "selection-store", "getPlanModeSelection ignores the draft"),
    plant("selection-empty-draft-variants-kept", "selection-store", "an emptied draft variant Map is kept"),
    plant(
        "selection-clear-draft-keeps-plan",
        "selection-store",
        "clearDraftSelection keeps the draft's plan mode",
    ),
    plant(
        "selection-clear-session-keeps-intent",
        "selection-store",
        "clearSessionSelection keeps the selection intent",
    ),
    plant(
        "selection-promote-plan-dropped",
        "selection-store",
        "promoteDraftSelectionToSession drops the draft's plan mode",
    ),
    plant(
        "selection-agent-model-always-copied",
        "selection-store",
        "saving the same agent model sets a new state",
    ),
    plant("input-principal-change-ignored", "input-store", "a changed storage principal resets nothing"),
    plant(
        "input-active-edit-unclaimed",
        "input-store",
        "an attachment change does not count as an edit of the active composer",
    ),
    plant(
        "input-read-generation-kept",
        "input-store",
        "setting attachments without a target keeps the read generation",
    ),
    plant("input-restored-keyed-by-text", "input-store", "a restored input is queued under its text"),
    plant("input-restored-not-consumed", "input-store", "consumeRestoredInput leaves the input queued"),
    plant(
        "input-restored-revision-unchecked",
        "input-store",
        "consumeRestoredInput ignores the composer revision",
    ),
    plant(
        "input-composer-edit-not-counted",
        "input-store",
        "markSessionComposerEdited does not count the edit",
    ),
    plant("input-reset-not-hydrated", "input-store", "the test reset leaves attachments not hydrated"),
    // Package C5: the time-driven families (`directory-disposal`, `child-store`) and the runner's timers, handed-out
    // code of a family without a store, callbacks, `new`, prototype methods and keyless or member injected ports.
    plant(
        "directory-disposal-generation-kept",
        "directory-disposal",
        "an activation does not advance the generation",
    ),
    plant(
        "directory-disposal-release-twice",
        "directory-disposal",
        "a release schedules its job every time it is called",
    ),
    plant(
        "directory-disposal-stale-job-runs",
        "directory-disposal",
        "the job cleans up only when its generation is stale",
    ),
    plant(
        "directory-disposal-cleanup-unscheduled",
        "directory-disposal",
        "a release cleans up at once, not through the scheduler",
    ),
    plant(
        "directory-disposal-messages-kept",
        "directory-disposal",
        "a released session's message routes are kept",
    ),
    plant(
        "directory-disposal-message-keys-ignored",
        "directory-disposal",
        "the snapshot's message keys are not released",
    ),
    plant(
        "directory-disposal-part-keys-ignored",
        "directory-disposal",
        "the snapshot's part keys are not unrouted",
    ),
    plant(
        "directory-disposal-timer-not-cleared",
        "directory-disposal",
        "a cleared materialization's retry timer is not cleared",
    ),
    plant("directory-disposal-timer-cleared-twice", "directory-disposal", "a retry timer is cleared twice"),
    plant(
        "child-store-trailing-slash-kept",
        "child-store",
        "a subscription key keeps its trailing slashes",
    ),
    plant("child-store-key-case-kept", "child-store", "a subscription key is not lower-cased"),
    plant("child-store-persist-skipped", "child-store", "metadata changes are not persisted"),
    plant("child-store-persist-doubled", "child-store", "every metadata write is made twice"),
    plant(
        "child-store-budget-ignores-parts",
        "child-store",
        "the budget does not reschedule on a part change",
    ),
    plant(
        "child-store-recovery-ignores-messages",
        "child-store",
        "provider recovery is not told of message changes",
    ),
    plant("child-store-configure-drops-evict", "child-store", "configure does not take onHistoryEvict"),
    plant("child-store-registry-silent", "child-store", "registry subscribers are never told"),
    plant("child-store-ensure-unmarked", "child-store", "ensureChild does not mark the directory"),
    plant(
        "child-store-dispose-before-disposers",
        "child-store",
        "the ownership callback runs before the disposers",
    ),
    plant("child-store-failed-retried", "child-store", "a failed directory bootstraps again"),
    plant("child-store-disposers-skipped", "child-store", "a released directory's disposers are not run"),
    plant("child-store-pinned-disposed", "child-store", "a pinned directory may be disposed"),
    plant(
        "child-store-key-bytes-dropped",
        "child-store",
        "a member's key is not counted in a size estimate",
    ),
    plant("child-store-touch-not-dated", "child-store", "touch does not move an entry's access time"),
    plant("child-store-string-bytes-halved", "child-store", "a string counts one byte per code unit"),
    plant("child-store-timer-late", "child-store", "the accounting timer is set a tick late (501 ms)"),
    plant("child-store-timer-early", "child-store", "the accounting timer is set a tick early (499 ms)"),
    plant("child-store-timer-extra", "child-store", "a schedule sets another timer while one is pending"),
    plant("child-store-access-forgotten", "child-store", "accounting gives every entry a new access time"),
    plant("child-store-flush-keeps-timer", "child-store", "flush does not clear its pending timer"),
    plant(
        "child-store-evicts-newest",
        "child-store",
        "eviction takes the most recently used history first",
    ),
    plant(
        "child-store-protection-ignored",
        "child-store",
        "working and blocking sessions are not protected",
    ),
    plant("child-store-eviction-unapplied", "child-store", "an eviction is not written to the store"),
    plant(
        "child-store-removal-keeps-timer",
        "child-store",
        "removing the last dirty directory keeps the timer",
    ),
    plant("runner-timer-unnamed", "runner", "a timer is never bound to the recording's name for it"),
    plant("runner-timer-clear-ignored", "runner", "a cleared timer stays pending"),
    plant("runner-pending-keeps-fired", "runner", "the pending list keeps fired and cleared timers"),
    plant("runner-cleared-timer-fires", "runner", "a timer the case cleared may still fire"),
    plant(
        "runner-whole-port-in-after",
        "runner",
        "a function handed in whole shows as the port in the arguments after the call",
    ),
    plant("runner-method-misresolved", "runner", "a prototype method read gives the object's first method"),
    plant("runner-weak-as-object", "runner", "a weak collection is written as an empty object"),
    plant("runner-callback-no-target", "runner", "a callback step reports no target"),
    plant("runner-new-as-call", "runner", "a new input calls the class instead of constructing it"),
    plant(
        "runner-member-port-in-after",
        "runner",
        "a function handed to a handed-out method shows as the port in the arguments after the call",
    ),
    plant(
        "runner-handed-out-parent",
        "runner",
        "code handed out by handed-out code resolves to the code that handed it out",
    ),
];

#[cfg(test)]
mod tests {
    use super::PLANTS;

    /// The sources' `plant::on("...")` sites, by file.
    const SOURCES: &[(&str, &str)] = &[
        ("native-cursor-text", include_str!("families/native_cursor_text.rs")),
        ("tool-status", include_str!("families/tool_status.rs")),
        ("sanitize", include_str!("families/sanitize.rs")),
        ("tool-output", include_str!("families/tool_output.rs")),
        ("message-order", include_str!("families/message_order.rs")),
        ("session-diff-stats", include_str!("families/session_diff_stats.rs")),
        ("session-working", include_str!("families/session_working.rs")),
        ("live-aggregate", include_str!("families/live_aggregate.rs")),
        ("optimistic", include_str!("families/optimistic.rs")),
        ("revert-transactions", include_str!("families/revert_transactions.rs")),
        ("materialization", include_str!("families/materialization.rs")),
        ("part-delta", include_str!("families/part_delta.rs")),
        ("message-fetch", include_str!("families/message_fetch.rs")),
        ("reducer", include_str!("families/reducer.rs")),
        ("reducer", include_str!("families/session_record.rs")),
        ("runner", include_str!("families/store.rs")),
        ("global-sync-store", include_str!("families/global_sync_store.rs")),
        ("session-worktree-store", include_str!("families/session_worktree_store.rs")),
        ("selection-store", include_str!("families/selection_store.rs")),
        ("input-store", include_str!("families/input_store.rs")),
        ("directory-disposal", include_str!("families/directory_disposal.rs")),
        ("child-store", include_str!("families/child_store.rs")),
        ("toy-relay", include_str!("toys.rs")),
        ("js", include_str!("js/string.rs")),
        ("js", include_str!("js/number.rs")),
        ("js", include_str!("js/value.rs")),
        ("js", include_str!("js/ops.rs")),
        ("js", include_str!("js/sort.rs")),
        ("runner", include_str!("../../client-engine-runner/src/codec.rs")),
        ("runner", include_str!("../../client-engine-runner/src/json.rs")),
        ("runner", include_str!("../../client-engine-runner/src/protocol.rs")),
    ];

    fn sites(source: &str) -> Vec<String> {
        source
            .split("plant::on(\"")
            .skip(1)
            .filter_map(|rest| rest.split_once('"').map(|(id, _)| id.to_owned()))
            .collect()
    }

    #[test]
    fn every_plant_site_is_listed_once_and_every_listed_plant_has_a_site() {
        let mut seen = std::collections::BTreeSet::new();
        for (family, source) in SOURCES {
            for id in sites(source) {
                let listed = PLANTS.iter().find(|plant| plant.id == id).unwrap_or_else(|| panic!("{id} is not in PLANTS"));
                assert_eq!(listed.family, *family, "{id} is listed under another family");
                seen.insert(id);
            }
        }
        for plant in PLANTS {
            assert!(seen.contains(plant.id), "{} has no site in its family's source", plant.id);
        }
        let ids: std::collections::BTreeSet<&str> = PLANTS.iter().map(|plant| plant.id).collect();
        assert_eq!(ids.len(), PLANTS.len(), "plant ids are unique");
    }
}
