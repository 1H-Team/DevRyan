//! The group's own planted behaviour changes (test-only); the shared request path's are in
//! devryan_route_common::plant. scripts/backend-conformance/rust-plants.mjs names the row that must catch each.
//! The ids (`ev-…`) differ from every id of the crates this one builds on; the last two are
//! devryan-route-pwa-static's own, read there by name (crate::READ_BY_NAME).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plant {
    /// A binary file's `-` counts are 0, not null.
    BinaryCountsZero,
    /// A binary file is answered with its patch.
    BinaryPatched,
    /// `cat-file blob` gets an ended pipe for stdin, not /dev/null.
    BlobStdinPipe,
    /// The body's `directory` is not read.
    BodyDirectoryIgnored,
    /// The routes are matched case-sensitively.
    CaseSensitiveRoute,
    /// DELETE clears by the record's `directory`, not its `projectDirectory`.
    ClearByDirectory,
    /// The output of `rev-parse --git-common-dir` is not trimmed.
    CommonDirUntrimmed,
    /// The project config is written with mode 0644.
    ConfigModeLoose,
    /// A string `createdAt` orders as NaN.
    CreatedAtStringsNaN,
    /// The cron search's loop limit raises no error: the search stops there and takes the time it reached.
    CronLoopUnlimited,
    /// A day of month a single month cannot have is accepted.
    CronMonthLengthUnchecked,
    /// Month and weekday names are matched case-sensitively.
    CronNamesCaseSensitive,
    /// A six-field (seconds) expression is refused.
    CronSecondsRefused,
    /// The fields are split at single spaces only.
    CronSplitOnSpaceOnly,
    /// A cron expression is not checked.
    CronUnchecked,
    /// A weekday of 7 is kept as 7.
    CronWeekdaySevenKept,
    /// A record whose id is already loaded moves to the end.
    DuplicateIdMovesLast,
    /// Any truthy `enabled` enables.
    EnabledTruthy,
    /// The error's code is not answered.
    ErrorCodeDropped,
    /// An incomplete checkpoint answers the fixed text, not its gap reason.
    GapReasonDropped,
    /// Git's stderr is not trimmed in the error.
    GitStderrUntrimmed,
    /// The prune groups by `directory`, not `projectDirectory || directory`.
    GroupedByDirectory,
    /// 24:mm is a valid time.
    HourTwentyFour,
    /// Years divisible by 400 are not leap years.
    LeapCenturiesRefused,
    /// The legacy config root is never taken.
    LegacyConfigIgnored,
    /// Record files that are symbolic links are read.
    LinkedRecordsRead,
    /// The config lock is not removed.
    LockLeftBehind,
    /// A lock's owner always counts as alive.
    LockOwnerAlwaysAlive,
    /// The metadata describes the before side first.
    MetadataBeforeFirst,
    /// A numeric error code is answered as a string.
    NumericCodeAsString,
    /// A renamed file's patch leaves out its old path.
    OldPathDropped,
    /// The parameter is used without its percent-decoding.
    ParamUndecoded,
    /// A file of exactly 1 MiB is answered as metadata.
    PatchLimitInclusive,
    /// The project is not cached under its primary repository.
    PrimaryNotCached,
    /// The project cache is not read.
    ProjectCacheSkipped,
    /// The start does not prune.
    PruneSkipped,
    /// The public record has `projectDirectory`.
    PublicProjectDirectory,
    /// An invalid record file is left in place.
    QuarantineSkipped,
    /// The record files are read in code-unit order.
    RecordsByCodeUnits,
    /// Any ref is deleted.
    RefPrefixUnchecked,
    /// The trimmed ref is passed to `update-ref -d`.
    RefTrimmedArg,
    /// A deleted record's refs are kept.
    RefsKept,
    /// A rename's old path is dropped from the summary.
    RenameOldPathDropped,
    /// The summary has no `--find-renames`.
    RenamesNotFound,
    /// A record exactly seven days old is pruned.
    RetentionInclusive,
    /// `rev-parse` gets an ended pipe for stdin.
    RevParseStdinEnded,
    /// The SHA-256 is upper-case.
    Sha256Uppercase,
    /// Equal elements are swapped by the sort.
    SortUnstableTies,
    /// A spawn error does not name git.
    SpawnErrorWithoutFile,
    /// Every error answers 500.
    StatusAlways500,
    /// A record's status is not checked.
    StatusUnchecked,
    /// The routes take no trailing slash.
    StrictTrailingSlash,
    /// The PUT writes the scheduled tasks as an empty list.
    TasksDropped,
    /// The prune keeps 201 records per repository.
    TurnLimitOffByOne,
    /// An unsafe record key is not refused on delete.
    UnsafeKeyIgnored,
    /// The `userMessageID` filter is ignored.
    UserMessageIgnored,
    /// Zone names are matched case-sensitively.
    ZoneCaseSensitive,
    /// An offset zone needs its colon.
    ZoneOffsetColonRequired,
    /// V8's JSON.parse message without its line and column.
    JsonErrorWithoutLine,
    /// V8's JSON.parse message with the whole text as its context.
    JsonErrorWholeContext,
}

pub const ALL: &[(&str, Plant)] = &[
    ("ev-binary-counts-zero", Plant::BinaryCountsZero),
    ("ev-binary-patched", Plant::BinaryPatched),
    ("ev-blob-stdin-pipe", Plant::BlobStdinPipe),
    ("ev-body-directory-ignored", Plant::BodyDirectoryIgnored),
    ("ev-case-sensitive-route", Plant::CaseSensitiveRoute),
    ("ev-clear-by-directory", Plant::ClearByDirectory),
    ("ev-common-dir-untrimmed", Plant::CommonDirUntrimmed),
    ("ev-config-mode-loose", Plant::ConfigModeLoose),
    ("ev-created-at-strings-nan", Plant::CreatedAtStringsNaN),
    ("ev-cron-loop-unlimited", Plant::CronLoopUnlimited),
    ("ev-cron-month-length-unchecked", Plant::CronMonthLengthUnchecked),
    ("ev-cron-names-case-sensitive", Plant::CronNamesCaseSensitive),
    ("ev-cron-seconds-refused", Plant::CronSecondsRefused),
    ("ev-cron-split-on-space-only", Plant::CronSplitOnSpaceOnly),
    ("ev-cron-unchecked", Plant::CronUnchecked),
    ("ev-cron-weekday-seven-kept", Plant::CronWeekdaySevenKept),
    ("ev-duplicate-id-moves-last", Plant::DuplicateIdMovesLast),
    ("ev-enabled-truthy", Plant::EnabledTruthy),
    ("ev-error-code-dropped", Plant::ErrorCodeDropped),
    ("ev-gap-reason-dropped", Plant::GapReasonDropped),
    ("ev-git-stderr-untrimmed", Plant::GitStderrUntrimmed),
    ("ev-grouped-by-directory", Plant::GroupedByDirectory),
    ("ev-hour-twenty-four", Plant::HourTwentyFour),
    ("ev-leap-centuries-refused", Plant::LeapCenturiesRefused),
    ("ev-legacy-config-ignored", Plant::LegacyConfigIgnored),
    ("ev-linked-records-read", Plant::LinkedRecordsRead),
    ("ev-lock-left-behind", Plant::LockLeftBehind),
    ("ev-lock-owner-always-alive", Plant::LockOwnerAlwaysAlive),
    ("ev-metadata-before-first", Plant::MetadataBeforeFirst),
    ("ev-numeric-code-as-string", Plant::NumericCodeAsString),
    ("ev-old-path-dropped", Plant::OldPathDropped),
    ("ev-param-undecoded", Plant::ParamUndecoded),
    ("ev-patch-limit-inclusive", Plant::PatchLimitInclusive),
    ("ev-primary-not-cached", Plant::PrimaryNotCached),
    ("ev-project-cache-skipped", Plant::ProjectCacheSkipped),
    ("ev-prune-skipped", Plant::PruneSkipped),
    ("ev-public-project-directory", Plant::PublicProjectDirectory),
    ("ev-quarantine-skipped", Plant::QuarantineSkipped),
    ("ev-records-by-code-units", Plant::RecordsByCodeUnits),
    ("ev-ref-prefix-unchecked", Plant::RefPrefixUnchecked),
    ("ev-ref-trimmed-arg", Plant::RefTrimmedArg),
    ("ev-refs-kept", Plant::RefsKept),
    ("ev-rename-old-path-dropped", Plant::RenameOldPathDropped),
    ("ev-renames-not-found", Plant::RenamesNotFound),
    ("ev-retention-inclusive", Plant::RetentionInclusive),
    ("ev-rev-parse-stdin-ended", Plant::RevParseStdinEnded),
    ("ev-sha256-uppercase", Plant::Sha256Uppercase),
    ("ev-sort-unstable-ties", Plant::SortUnstableTies),
    ("ev-spawn-error-without-file", Plant::SpawnErrorWithoutFile),
    ("ev-status-always-500", Plant::StatusAlways500),
    ("ev-status-unchecked", Plant::StatusUnchecked),
    ("ev-strict-trailing-slash", Plant::StrictTrailingSlash),
    ("ev-tasks-dropped", Plant::TasksDropped),
    ("ev-turn-limit-off-by-one", Plant::TurnLimitOffByOne),
    ("ev-unsafe-key-ignored", Plant::UnsafeKeyIgnored),
    ("ev-user-message-ignored", Plant::UserMessageIgnored),
    ("ev-zone-case-sensitive", Plant::ZoneCaseSensitive),
    ("ev-zone-offset-colon-required", Plant::ZoneOffsetColonRequired),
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
