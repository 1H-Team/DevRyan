//! The group's own planted behaviour changes (test-only); the shared request path's are in
//! devryan_route_common::plant. scripts/backend-conformance/rust-plants.mjs names the row that must catch each.
//! The ids differ from every id of the crates this one builds on (devryan-route-plans, devryan-route-image-assets),
//! whose switches are read from the same `--plant`.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plant {
    // ---- the settings read
    /// `normalizePwaAppName` keeps runs of white space.
    NameWhiteSpaceKept,
    /// `normalizeSettingsPaths` leaves the approved and pinned directories as they are.
    PathArraysKept,
    /// A project's legacy config is moved without merging it into the canonical one.
    ProjectConfigsNotMerged,
    /// Projects keep their legacy ids.
    LegacyIdsKept,
    /// Orphan project configs are recovered on every read, not once per process.
    OrphansEveryRead,
    /// Stale settings temporaries are not swept.
    SweepSkipped,
    /// The settings are read without their migrations.
    MigrationsSkipped,
    /// Migrated settings are not written back.
    SettingsNotWritten,
    /// The icon manifest's version is not checked.
    IconVersionIgnored,
    /// A project's `iconImage` is kept when the icon manifest disagrees.
    IconImageKept,
    // ---- the static files
    /// The extension's case counts in the type lookup.
    TypeCaseSensitive,
    /// Text types without their charset.
    TextWithoutCharset,
    /// Dot files are served.
    DotfilesServed,
    /// The request path is looked up without its percent-decoding.
    StaticPathUndecoded,
    /// Files under `assets/` are revalidated like the rest (no `immutable`).
    AssetsNotImmutable,
    /// The service worker gets the revalidating Cache-Control.
    ServiceWorkerCached,
    /// The index fallback does not set `Cache-Control: no-cache` first.
    FallbackCacheDropped,
    /// A folder's redirect drops the query.
    RedirectQueryDropped,
    /// Range requests answer the whole file.
    RangesIgnored,
    /// Of several ranges, the first is sent (206).
    MultipleRangesFirst,
    /// If-Range is not checked.
    IfRangeIgnored,
    /// If-Match is not checked.
    IfMatchIgnored,
    /// A 304 keeps its Content-Type.
    NotModifiedKeepsType,
    /// The file's ETag is strong.
    EtagStrong,
    /// An unsatisfiable range answers the whole file.
    UnsatisfiableFull,
    /// The final handler's page prints no frames.
    FinalPageWithoutStack,
    // ---- the manifest
    /// The manifest route's path is matched case-sensitively.
    ManifestCaseSensitive,
    /// The manifest route takes no trailing slash.
    ManifestStrictSlash,
    /// A repeated query key gives its last value as a string.
    QueryArrayLast,
    /// The orientation is written as given (`portrait`, not `portrait-primary`).
    OrientationUnmapped,
    /// The short name is not cut to 30.
    ShortNameUncut,
    /// A shortcut's title is not cut to 48.
    TitleUncut,
    /// A shortcut's session id is not encoded in its URL.
    SessionUrlUnencoded,
    /// Four session shortcuts instead of three.
    FourShortcuts,
    /// The manifest's Cache-Control is dropped.
    ManifestCacheable,
    /// The shortcuts are not cached.
    ShortcutCacheOff,
    /// An empty scoped list does not fall back to the global list.
    GlobalFallbackSkipped,
    /// A list failure with a status fails the shortcuts (no global fallback).
    ListStatusThrows,
    /// The request's directory header is not read.
    DirectoryHeaderIgnored,
    /// `~` is not expanded in a requested directory.
    HomeTildeUnexpanded,
    /// `sessions.list` asks without its directory.
    ListDirectoryDropped,
    /// The list's truncation diagnostic is not recorded.
    TruncationDiagnosticDropped,
    // ---- without a dist folder
    /// The client routes answer 200 without a dist folder.
    NoDist200,
}

pub const ALL: &[(&str, Plant)] = &[
    ("name-white-space-kept", Plant::NameWhiteSpaceKept),
    ("path-arrays-kept", Plant::PathArraysKept),
    ("project-configs-not-merged", Plant::ProjectConfigsNotMerged),
    ("legacy-ids-kept", Plant::LegacyIdsKept),
    ("orphans-every-read", Plant::OrphansEveryRead),
    ("sweep-skipped", Plant::SweepSkipped),
    ("migrations-skipped", Plant::MigrationsSkipped),
    ("settings-not-written", Plant::SettingsNotWritten),
    ("icon-version-ignored", Plant::IconVersionIgnored),
    ("icon-image-kept", Plant::IconImageKept),
    ("type-case-sensitive", Plant::TypeCaseSensitive),
    ("text-without-charset", Plant::TextWithoutCharset),
    ("dotfiles-served", Plant::DotfilesServed),
    ("static-path-undecoded", Plant::StaticPathUndecoded),
    ("assets-not-immutable", Plant::AssetsNotImmutable),
    ("service-worker-cached", Plant::ServiceWorkerCached),
    ("fallback-cache-dropped", Plant::FallbackCacheDropped),
    ("redirect-query-dropped", Plant::RedirectQueryDropped),
    ("ranges-ignored", Plant::RangesIgnored),
    ("multiple-ranges-first", Plant::MultipleRangesFirst),
    ("if-range-ignored", Plant::IfRangeIgnored),
    ("if-match-ignored", Plant::IfMatchIgnored),
    ("not-modified-keeps-type", Plant::NotModifiedKeepsType),
    ("etag-strong", Plant::EtagStrong),
    ("unsatisfiable-full", Plant::UnsatisfiableFull),
    ("final-page-without-stack", Plant::FinalPageWithoutStack),
    ("manifest-case-sensitive", Plant::ManifestCaseSensitive),
    ("manifest-strict-slash", Plant::ManifestStrictSlash),
    ("query-array-last", Plant::QueryArrayLast),
    ("orientation-unmapped", Plant::OrientationUnmapped),
    ("short-name-uncut", Plant::ShortNameUncut),
    ("title-uncut", Plant::TitleUncut),
    ("session-url-unencoded", Plant::SessionUrlUnencoded),
    ("four-shortcuts", Plant::FourShortcuts),
    ("manifest-cacheable", Plant::ManifestCacheable),
    ("shortcut-cache-off", Plant::ShortcutCacheOff),
    ("global-fallback-skipped", Plant::GlobalFallbackSkipped),
    ("list-status-throws", Plant::ListStatusThrows),
    ("directory-header-ignored", Plant::DirectoryHeaderIgnored),
    ("home-tilde-unexpanded", Plant::HomeTildeUnexpanded),
    ("list-directory-dropped", Plant::ListDirectoryDropped),
    ("truncation-diagnostic-dropped", Plant::TruncationDiagnosticDropped),
    ("no-dist-200", Plant::NoDist200),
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
