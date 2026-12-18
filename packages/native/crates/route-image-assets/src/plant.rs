//! The group's own planted behaviour changes (test-only); the shared request path's are in
//! devryan_route_common::plant. scripts/backend-conformance/rust-plants.mjs names the row that must catch each.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plant {
    // ---- the route and its body
    /// The route's path is matched case-sensitively.
    CaseSensitiveRoute,
    /// The route's own JSON parser takes the shared 50 MiB limit instead of 64 KiB.
    RouteLimitShared,
    /// The session and message ids are not trimmed.
    IdsUntrimmed,
    /// Thirteen sources are accepted.
    MaxSourcesOffByOne,
    /// A source of white space only is accepted.
    BlankSourceAccepted,
    // ---- the message read
    /// No `withNativeWebOperation` before an OpenCode request.
    WebOperationSkipped,
    /// OpenCode requests without the auth header.
    AuthHeaderDropped,
    /// An assistant row is projected without its message page.
    MessagePageSkipped,
    /// The route policy's parameter patterns are not applied.
    RoutePatternsIgnored,
    /// The route policy's refusal records no diagnostic.
    DenyDiagnosticDropped,
    /// A 404 is not taken as `null` (allowNotFound ignored).
    NotFoundThrows,
    /// A client failure with a status answers 502 too.
    ClientErrorsAre502,
    // ---- the message's checks
    /// A message of any role is prepared.
    RoleUnchecked,
    /// `time.completed` of 0 counts as completed.
    CompletedZeroAccepted,
    /// An incomplete message answers 400.
    IncompleteStatus400,
    // ---- the authorized sources
    /// A tool still running authorizes its output.
    UnfinishedToolAccepted,
    /// A tool's `mimeType` must start with lower-case `image/`.
    MimeCaseSensitive,
    /// A text reference keeps a tool output's source from counting as a tool output.
    TextWinsOverTool,
    // ---- prepareSource
    /// The canonical source is prepared instead of the source as given.
    CanonicalPrepared,
    /// `..` segments are not refused.
    TraversalIgnored,
    /// The remote check is case-sensitive.
    RemoteCheckCaseSensitive,
    /// A name starting with `..` counts as inside its root.
    DotDotNameInside,
    /// A text reference may name the temporary root too.
    TemporaryForText,
    /// A link out of its root is followed.
    LinkEscapeIgnored,
    /// The extension's case counts.
    ExtensionCaseSensitive,
    /// A file of exactly 10 MiB is too large.
    SizeLimitInclusive,
    /// A signature of another image type is accepted.
    MismatchAccepted,
    /// The answer's directory is the workspace as the message gives it, not its real path.
    DirectoryLexical,
    /// The grant token keeps the UUID's dashes.
    TokenDashesKept,
    /// The answer's file name is the lexical path's, not the real path's.
    FilenameFromSource,
}

pub const ALL: &[(&str, Plant)] = &[
    ("case-sensitive-route", Plant::CaseSensitiveRoute),
    ("route-limit-shared", Plant::RouteLimitShared),
    ("ids-untrimmed", Plant::IdsUntrimmed),
    ("max-sources-off-by-one", Plant::MaxSourcesOffByOne),
    ("blank-source-accepted", Plant::BlankSourceAccepted),
    ("web-operation-skipped", Plant::WebOperationSkipped),
    ("auth-header-dropped", Plant::AuthHeaderDropped),
    ("message-page-skipped", Plant::MessagePageSkipped),
    ("route-patterns-ignored", Plant::RoutePatternsIgnored),
    ("deny-diagnostic-dropped", Plant::DenyDiagnosticDropped),
    ("not-found-throws", Plant::NotFoundThrows),
    ("client-errors-are-502", Plant::ClientErrorsAre502),
    ("role-unchecked", Plant::RoleUnchecked),
    ("completed-zero-accepted", Plant::CompletedZeroAccepted),
    ("incomplete-status-400", Plant::IncompleteStatus400),
    ("unfinished-tool-accepted", Plant::UnfinishedToolAccepted),
    ("mime-case-sensitive", Plant::MimeCaseSensitive),
    ("text-wins-over-tool", Plant::TextWinsOverTool),
    ("canonical-prepared", Plant::CanonicalPrepared),
    ("traversal-ignored", Plant::TraversalIgnored),
    ("remote-check-case-sensitive", Plant::RemoteCheckCaseSensitive),
    ("dot-dot-name-inside", Plant::DotDotNameInside),
    ("temporary-for-text", Plant::TemporaryForText),
    ("link-escape-ignored", Plant::LinkEscapeIgnored),
    ("extension-case-sensitive", Plant::ExtensionCaseSensitive),
    ("size-limit-inclusive", Plant::SizeLimitInclusive),
    ("mismatch-accepted", Plant::MismatchAccepted),
    ("directory-lexical", Plant::DirectoryLexical),
    ("token-dashes-kept", Plant::TokenDashesKept),
    ("filename-from-source", Plant::FilenameFromSource),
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
