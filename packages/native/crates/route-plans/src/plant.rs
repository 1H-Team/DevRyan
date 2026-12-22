//! The group's own planted behaviour changes (test-only); the shared request path's are in
//! devryan_route_common::plant. scripts/backend-conformance/rust-plants.mjs names the row that must catch each.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plant {
    // ---- the requests to OpenCode and the native runtime
    /// No `withNativeWebOperation` before an OpenCode request.
    WebOperationSkipped,
    /// `/api/location` without `x-opencode-directory`.
    LocationHeaderDropped,
    /// OpenCode requests without the auth header.
    AuthHeaderDropped,
    /// `catalog.project` asks the location only (no `/api/project`).
    ProjectListSkipped,
    /// `sessions.message` reads no message page (the row alone).
    MessagePageSkipped,
    /// The privileged sequence reads the session only (no page).
    PrivilegedPageSkipped,
    /// The registered projects are asked after the privileged sequence.
    RegisteredAfterSequence,
    /// The primary record is asked before the continuation receipts.
    PrimaryBeforeReceipts,
    /// The continuation receipts are asked for the source message instead of the objective.
    ReceiptsForSource,
    /// The settlement check never runs.
    SettlementSkipped,
    /// The settlement check runs for a selected (not current) source too.
    SettlementOnSelected,
    /// The web operation's spec leaves out the directory.
    WebOperationWithoutDirectory,
    /// The route policy's parameter patterns are not applied (no scenario reaches them: an unplanted switch).
    RoutePatternsIgnored,
    // ---- the reader and the canonical source
    /// The reader's `context_canonical_source_unavailable` diagnostic is not recorded.
    CanonicalDiagnosticDropped,
    /// Every canonical failure's cause is `transport_or_unknown`.
    CauseCategoryTransport,
    /// The canonical failure's diagnostic has no `sessionID`.
    DiagnosticSessionDropped,
    /// The `<!-- plan -->` sentinel is not looked for.
    SentinelIgnored,
    /// A source a later user turn follows is accepted for a create.
    StaleSourceAllowed,
    /// More than two continuation receipts are accepted (no scenario has receipts: an unplanted switch).
    ContinuationChainUnbounded,
    /// `sourceIdentity.current` is inverted.
    CurrentInverted,
    // ---- the route's answers
    /// An identity mismatch answers 400.
    MismatchStatus400,
    /// `plan_owner_changed` says `Session changed`.
    OwnerChangedText,
    /// The GET fallback text is the write's.
    GetFallbackText,
    /// A settlement refusal's `reason` is not answered.
    ReasonDropped,
    /// A PUT answers the canonical content instead of the submitted Markdown.
    PutEchoesCanonical,
    /// EACCES answers 500.
    EaccesAs500,
    /// The answer's path is relative to the data root.
    PathRelative,
    // ---- the hub
    /// No `session.plan.updated` event.
    EventDropped,
    /// The event is published for a create that found the plan saved.
    EventOnExisting,
    /// The stage `source_validated` is called `validated`.
    StageRenamed,
    /// A refusal's diagnostic has no `code`.
    RefusedCodeDropped,
    /// `authorized` is recorded before `received`.
    StagesReordered,
    /// Every diagnostic has a fresh `requestId`.
    RequestIdPerStage,
    /// The trigger is always `unknown`.
    TriggerIgnored,
    /// No diagnostic is recorded at all.
    DiagnosticsDropped,
    // ---- the storage (through the file system the route hands the store)
    /// The plan is written with mode 0644.
    PlanMode644,
    /// The folders are made with mode 0700.
    MkdirMode700,
    /// The lock file is never removed.
    LockLeft,
    /// The lock is taken outside the plans folder (in effect no lock on the plan).
    LockSkipped,
    /// The temporary file is `<plan>.tmp` (no UUID).
    TemporaryMisnamed,
}

pub const ALL: &[(&str, Plant)] = &[
    ("web-operation-skipped", Plant::WebOperationSkipped),
    ("location-header-dropped", Plant::LocationHeaderDropped),
    ("auth-header-dropped", Plant::AuthHeaderDropped),
    ("project-list-skipped", Plant::ProjectListSkipped),
    ("message-page-skipped", Plant::MessagePageSkipped),
    ("privileged-page-skipped", Plant::PrivilegedPageSkipped),
    ("registered-after-sequence", Plant::RegisteredAfterSequence),
    ("primary-before-receipts", Plant::PrimaryBeforeReceipts),
    ("receipts-for-source", Plant::ReceiptsForSource),
    ("settlement-skipped", Plant::SettlementSkipped),
    ("settlement-on-selected", Plant::SettlementOnSelected),
    ("web-operation-without-directory", Plant::WebOperationWithoutDirectory),
    ("route-patterns-ignored", Plant::RoutePatternsIgnored),
    ("canonical-diagnostic-dropped", Plant::CanonicalDiagnosticDropped),
    ("cause-category-transport", Plant::CauseCategoryTransport),
    ("diagnostic-session-dropped", Plant::DiagnosticSessionDropped),
    ("sentinel-ignored", Plant::SentinelIgnored),
    ("stale-source-allowed", Plant::StaleSourceAllowed),
    ("continuation-chain-unbounded", Plant::ContinuationChainUnbounded),
    ("current-inverted", Plant::CurrentInverted),
    ("mismatch-status-400", Plant::MismatchStatus400),
    ("owner-changed-text", Plant::OwnerChangedText),
    ("get-fallback-text", Plant::GetFallbackText),
    ("reason-dropped", Plant::ReasonDropped),
    ("put-echoes-canonical", Plant::PutEchoesCanonical),
    ("eacces-as-500", Plant::EaccesAs500),
    ("path-relative", Plant::PathRelative),
    ("event-dropped", Plant::EventDropped),
    ("event-on-existing", Plant::EventOnExisting),
    ("stage-renamed", Plant::StageRenamed),
    ("refused-code-dropped", Plant::RefusedCodeDropped),
    ("stages-reordered", Plant::StagesReordered),
    ("request-id-per-stage", Plant::RequestIdPerStage),
    ("trigger-ignored", Plant::TriggerIgnored),
    ("diagnostics-dropped", Plant::DiagnosticsDropped),
    ("plan-mode-644", Plant::PlanMode644),
    ("mkdir-mode-700", Plant::MkdirMode700),
    ("lock-left", Plant::LockLeft),
    ("lock-skipped", Plant::LockSkipped),
    ("temporary-misnamed", Plant::TemporaryMisnamed),
];

/// The group's ids, for the shared `choose`.
pub fn ids() -> Vec<&'static str> {
    ALL.iter().map(|(id, _)| *id).collect()
}

/// Whether the group's change `plant` is switched on.
#[inline]
pub fn on(plant: Plant) -> bool {
    devryan_route_common::plant::active().is_some_and(|id| ALL.iter().any(|(name, which)| *which == plant && *name == id))
}
