//! The group's own planted behaviour changes (test-only). With the `plants` feature, the command line's
//! `--plant <id>` switches on exactly one change: one of these, or one of the shared request path's
//! (devryan_route_common::plant). scripts/backend-conformance/rust-plants.mjs names the row that must catch each.
//! A build without the feature has no `--plant` option and `on` is always false.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plant {
    /// A kept text gets no final newline.
    NoFinalNewline,
    /// The blank check knows ASCII whitespace only.
    TrimAsciiOnly,
    /// Exactly 1 MiB is refused.
    LimitOffByOne,
    /// The limit counts UTF-16 units instead of UTF-8 bytes.
    LimitInUnits,
    /// The limit answers 400 instead of 413.
    LimitStatus400,
    /// The limit's message ends with a full stop.
    LimitText,
    /// The file is written even when the text is what it holds.
    AlwaysWrite,
    /// An unchanged save marks a change too.
    RevisionOnUnchanged,
    /// The coordinator never records changedAt.
    ChangedAtMissing,
    /// An unchanged save moves changedAt.
    ChangedAtOnUnchanged,
    /// An unchanged save does not call the marker (no status in the answer).
    NoMarkWhenUnchanged,
    /// The change is classified as an agents change.
    ScopeAgents,
    /// canForceRestart is false for the local administrator.
    CanForceFalse,
    /// The coordinator's revision starts at 1.
    RevisionStartsAt1,
    /// An empty text truncates the file instead of removing it.
    ClearTruncates,
    /// The folder is not created before a write.
    NoMkdir,
    /// The folders are created with mode 0700.
    FolderMode700,
    /// The file is created with mode 0600.
    FileMode600,
    /// The file is written to a temporary file and renamed over.
    ReplacedNotInPlace,
    /// A byte-order mark is dropped when the file is read.
    BomStripped,
    /// Bytes that are not UTF-8 are dropped instead of replaced.
    InvalidBytesDropped,
    /// A missing file answers 404.
    MissingIs404,
    /// A missing file is answered as existing.
    ExistsWhenMissing,
    /// A failed file call answers 400.
    ErrorStatus400,
    /// A failed file call's message loses its path.
    ErrorTextWithoutPath,
    /// A numeric content is saved as its text.
    NumberAsString,
    /// A URL-encoded body's content is ignored.
    FormIgnored,
    /// GET answers exists before content.
    KeyOrder,
    /// PUT answers the saved text (lone surrogates replaced) instead of the submitted one.
    EchoSaved,
    /// The file is compared as UTF-8 bytes (a lone surrogate equals its replacement).
    CompareBytes,
    /// Routes match their letter case exactly.
    CaseSensitiveRoutes,
    /// Saves do not wait for their turn.
    NoSaveOrder,
    /// A refused removal names `rm` instead of Node's `unlink`.
    RmText,
}

pub const ALL: &[(&str, Plant)] = &[
    ("no-final-newline", Plant::NoFinalNewline),
    ("trim-ascii-only", Plant::TrimAsciiOnly),
    ("limit-off-by-one", Plant::LimitOffByOne),
    ("limit-in-units", Plant::LimitInUnits),
    ("limit-status-400", Plant::LimitStatus400),
    ("limit-text", Plant::LimitText),
    ("always-write", Plant::AlwaysWrite),
    ("revision-on-unchanged", Plant::RevisionOnUnchanged),
    ("changed-at-missing", Plant::ChangedAtMissing),
    ("changed-at-on-unchanged", Plant::ChangedAtOnUnchanged),
    ("no-mark-when-unchanged", Plant::NoMarkWhenUnchanged),
    ("scope-agents", Plant::ScopeAgents),
    ("can-force-false", Plant::CanForceFalse),
    ("revision-starts-at-1", Plant::RevisionStartsAt1),
    ("clear-truncates", Plant::ClearTruncates),
    ("no-mkdir", Plant::NoMkdir),
    ("folder-mode-700", Plant::FolderMode700),
    ("file-mode-600", Plant::FileMode600),
    ("replaced-not-in-place", Plant::ReplacedNotInPlace),
    ("bom-stripped", Plant::BomStripped),
    ("invalid-bytes-dropped", Plant::InvalidBytesDropped),
    ("missing-is-404", Plant::MissingIs404),
    ("exists-when-missing", Plant::ExistsWhenMissing),
    ("error-status-400", Plant::ErrorStatus400),
    ("error-text-without-path", Plant::ErrorTextWithoutPath),
    ("number-as-string", Plant::NumberAsString),
    ("form-ignored", Plant::FormIgnored),
    ("key-order", Plant::KeyOrder),
    ("echo-saved", Plant::EchoSaved),
    ("compare-bytes", Plant::CompareBytes),
    ("case-sensitive-routes", Plant::CaseSensitiveRoutes),
    ("no-save-order", Plant::NoSaveOrder),
    ("rm-text", Plant::RmText),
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
