//! The group's own planted behaviour changes (test-only); the shared request path's are in
//! devryan_route_common::plant. scripts/backend-conformance/rust-plants.mjs names the row that must catch each.
//! The ids differ from every id of the crates this one builds on (devryan-route-pwa-static, devryan-route-plans,
//! devryan-route-image-assets), whose switches are read from the same `--plant`; two of this table's are
//! devryan-route-pwa-static's own, read there by name (crate::READ_BY_NAME).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plant {
    // ---- the routes
    /// The route's path is matched case-sensitively.
    CaseSensitiveRoute,
    /// The route takes no trailing slash.
    StrictTrailingSlash,
    /// The parameter is used without its percent-decoding.
    ParamUndecoded,
    /// The project id is not trimmed.
    IdUntrimmed,
    /// A failed write answers the fixed text instead of the error's message.
    ErrorMessageGeneric,
    // ---- GET
    /// Without a manifest entry, the project's `iconImage` type is not read.
    MetadataMimeIgnored,
    /// The type is not taken from the extension (octet-stream).
    ExtensionMimeIgnored,
    /// An SVG's Content-Type has no charset.
    SvgWithoutCharset,
    /// The icon's Cache-Control is not set.
    IconCacheMutable,
    /// A read failure other than ENOENT goes on to the next candidate.
    ReadErrorSkipped,
    /// A repeated `theme` key gives its last value.
    ThemeArrayLast,
    /// The theme is not trimmed or lower-cased.
    ThemeUnnormalized,
    /// `iconColor` without a theme does not theme the SVG.
    ColorWithoutThemeIgnored,
    /// `iconColor` is not trimmed.
    ColorUntrimmed,
    /// Five hex digits make a color.
    ColorFiveDigits,
    /// `<svg` is matched case-sensitively.
    SvgTagCaseSensitive,
    /// `<svg` needs no word boundary after it.
    SvgWordBoundaryDropped,
    /// The style element goes before the opening tag.
    StyleBeforeTag,
    /// The SVG's bytes are themed as they are (no UTF-8 decoding).
    SvgLossyDropped,
    // ---- PUT
    /// `data:` and `;base64,` are matched case-sensitively.
    DataUrlCaseSensitive,
    /// The data URL is not trimmed.
    DataUrlUntrimmed,
    /// `\s` is ASCII white space only.
    UnicodeBlanksRefused,
    /// `image/jpg` is not read as `image/jpeg`.
    JpgAliasDropped,
    /// WebP is accepted.
    WebpAccepted,
    /// Base64 decoding goes on past `=`.
    Base64PastPadding,
    /// An empty icon is accepted.
    EmptyAccepted,
    /// An icon of exactly 5 MB is refused.
    SizeLimitOffByOne,
    // ---- the store
    /// The replaced file is not kept as a backup.
    BackupSkipped,
    /// A failed write does not restore the manifest.
    ManifestNotRestored,
    /// The project's files of other types are kept after a write.
    SupersededKept,
    /// A delete leaves the manifest as it is.
    DeleteManifestKept,
    /// A delete leaves the icon files.
    DeleteFilesKept,
    // ---- discover
    /// Any truthy `force` forces.
    ForceTruthy,
    /// A custom icon never skips the discovery.
    CustomSkipIgnored,
    /// The longest favicon path is taken.
    LongestPathFirst,
    /// A `.jpeg` favicon is taken as JPEG.
    JpegAccepted,
    /// A discovered icon is recorded as `custom`.
    AutoSourceAsCustom,
    /// The answer has no `discoveredPath`.
    DiscoveredPathDropped,
    /// Excluded folder names are matched case-sensitively.
    ExcludedCaseSensitive,
    /// Hidden entries are skipped.
    HiddenSkipped,
    /// Symbolic links are followed.
    LinksFollowed,
    /// The ranked results are not cut to the limit.
    RankSliceSkipped,
    /// Equal scores and lengths are ordered by code units, not `localeCompare`.
    TieByCodeUnits,
    // ---- devryan-route-pwa-static's, read there by name
    /// V8's JSON.parse message without its line and column.
    JsonErrorWithoutLine,
    /// V8's JSON.parse message with the whole text as its context.
    JsonErrorWholeContext,
}

pub const ALL: &[(&str, Plant)] = &[
    ("routes-case-sensitive", Plant::CaseSensitiveRoute),
    ("strict-trailing-slash", Plant::StrictTrailingSlash),
    ("param-undecoded", Plant::ParamUndecoded),
    ("id-untrimmed", Plant::IdUntrimmed),
    ("error-message-generic", Plant::ErrorMessageGeneric),
    ("metadata-mime-ignored", Plant::MetadataMimeIgnored),
    ("extension-mime-ignored", Plant::ExtensionMimeIgnored),
    ("svg-without-charset", Plant::SvgWithoutCharset),
    ("icon-cache-mutable", Plant::IconCacheMutable),
    ("read-error-skipped", Plant::ReadErrorSkipped),
    ("theme-array-last", Plant::ThemeArrayLast),
    ("theme-unnormalized", Plant::ThemeUnnormalized),
    ("color-without-theme-ignored", Plant::ColorWithoutThemeIgnored),
    ("color-untrimmed", Plant::ColorUntrimmed),
    ("color-five-digits", Plant::ColorFiveDigits),
    ("svg-tag-case-sensitive", Plant::SvgTagCaseSensitive),
    ("svg-word-boundary-dropped", Plant::SvgWordBoundaryDropped),
    ("style-before-tag", Plant::StyleBeforeTag),
    ("svg-lossy-dropped", Plant::SvgLossyDropped),
    ("data-url-case-sensitive", Plant::DataUrlCaseSensitive),
    ("data-url-untrimmed", Plant::DataUrlUntrimmed),
    ("unicode-blanks-refused", Plant::UnicodeBlanksRefused),
    ("jpg-alias-dropped", Plant::JpgAliasDropped),
    ("webp-accepted", Plant::WebpAccepted),
    ("base64-past-padding", Plant::Base64PastPadding),
    ("empty-accepted", Plant::EmptyAccepted),
    ("size-limit-off-by-one", Plant::SizeLimitOffByOne),
    ("backup-skipped", Plant::BackupSkipped),
    ("manifest-not-restored", Plant::ManifestNotRestored),
    ("superseded-kept", Plant::SupersededKept),
    ("delete-manifest-kept", Plant::DeleteManifestKept),
    ("delete-files-kept", Plant::DeleteFilesKept),
    ("force-truthy", Plant::ForceTruthy),
    ("custom-skip-ignored", Plant::CustomSkipIgnored),
    ("longest-path-first", Plant::LongestPathFirst),
    ("jpeg-accepted", Plant::JpegAccepted),
    ("auto-source-as-custom", Plant::AutoSourceAsCustom),
    ("discovered-path-dropped", Plant::DiscoveredPathDropped),
    ("excluded-case-sensitive", Plant::ExcludedCaseSensitive),
    ("hidden-skipped", Plant::HiddenSkipped),
    ("links-followed", Plant::LinksFollowed),
    ("rank-slice-skipped", Plant::RankSliceSkipped),
    ("tie-by-code-units", Plant::TieByCodeUnits),
    ("json-error-without-line", Plant::JsonErrorWithoutLine),
    ("json-error-whole-context", Plant::JsonErrorWholeContext),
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
