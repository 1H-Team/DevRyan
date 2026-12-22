//! The group's own planted behaviour changes (test-only). With the `plants` feature, the command line's
//! `--plant <id>` switches on exactly one change: one of these, or one of the shared request path's
//! (devryan_route_common::plant). scripts/backend-conformance/rust-plants.mjs names the row that must catch each.
//! A build without the feature has no `--plant` option and `on` is always false.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plant {
    /// The route matches its letter case exactly.
    CaseSensitiveRoute,
    /// The legacy openchamber folder is never the config root.
    LegacyIgnored,
    /// A dangling legacy link is taken as the config root.
    LegacyDanglingTaken,
    /// The blank and trim checks know ASCII whitespace only.
    TrimAsciiOnly,
    /// The variant is matched in any letter case.
    VariantAnyCase,
    /// `syntax.highlights.lineNumber` is not required.
    LineNumberOptional,
    /// A blank colour string is accepted.
    BlankColorAccepted,
    /// The answered id is not trimmed.
    IdUntrimmed,
    /// The answered name is not trimmed.
    NameUntrimmed,
    /// Blank tags are kept.
    TagsUnfiltered,
    /// A description that is not a string is left out instead of answered as ''.
    NoDescriptionDefault,
    /// A version is answered trimmed.
    VersionTrimmed,
    /// The default version is 1.0.
    VersionDefault10,
    /// The rewritten metadata keys move to the end of the metadata.
    MetadataKeysAppended,
    /// Duplicates are found by the untrimmed id.
    DuplicateUntrimmed,
    /// The theme's metadata moves to the end of the theme.
    MetadataMovedLast,
    /// A link to a file counts as a file.
    LinksFollowed,
    /// The folder is ordered ignoring ASCII letter case.
    OrderCaseInsensitive,
    /// The folder is taken in the order the system lists it.
    OrderUnsorted,
    /// Only a lower-case `.json` counts.
    ExtensionCaseSensitive,
    /// A file of exactly 512 KiB is skipped.
    LimitOffByOne,
    /// The size limit is not applied.
    LimitIgnored,
    /// A byte-order mark is dropped before the parse.
    BomStripped,
    /// A missing folder answers 500.
    MissingFolderFails,
    /// An unreadable file fails the whole answer (500).
    UnreadableFails,
    /// A later duplicate replaces the earlier theme.
    DuplicateLastWins,
    /// The answer is the bare list, not `{ themes }`.
    BareList,
}

pub const ALL: &[(&str, Plant)] = &[
    ("case-sensitive-route", Plant::CaseSensitiveRoute),
    ("legacy-ignored", Plant::LegacyIgnored),
    ("legacy-dangling-taken", Plant::LegacyDanglingTaken),
    ("trim-ascii-only", Plant::TrimAsciiOnly),
    ("variant-any-case", Plant::VariantAnyCase),
    ("line-number-optional", Plant::LineNumberOptional),
    ("blank-color-accepted", Plant::BlankColorAccepted),
    ("id-untrimmed", Plant::IdUntrimmed),
    ("name-untrimmed", Plant::NameUntrimmed),
    ("tags-unfiltered", Plant::TagsUnfiltered),
    ("no-description-default", Plant::NoDescriptionDefault),
    ("version-trimmed", Plant::VersionTrimmed),
    ("version-default-10", Plant::VersionDefault10),
    ("metadata-keys-appended", Plant::MetadataKeysAppended),
    ("duplicate-untrimmed", Plant::DuplicateUntrimmed),
    ("metadata-moved-last", Plant::MetadataMovedLast),
    ("links-followed", Plant::LinksFollowed),
    ("order-case-insensitive", Plant::OrderCaseInsensitive),
    ("order-unsorted", Plant::OrderUnsorted),
    ("extension-case-sensitive", Plant::ExtensionCaseSensitive),
    ("limit-off-by-one", Plant::LimitOffByOne),
    ("limit-ignored", Plant::LimitIgnored),
    ("bom-stripped", Plant::BomStripped),
    ("missing-folder-fails", Plant::MissingFolderFails),
    ("unreadable-fails", Plant::UnreadableFails),
    ("duplicate-last-wins", Plant::DuplicateLastWins),
    ("bare-list", Plant::BareList),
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
