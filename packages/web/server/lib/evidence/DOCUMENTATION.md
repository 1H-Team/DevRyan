# Turn evidence

This module owns the web host integration for optional Git-backed turn checkpoints.
It derives a stable primary repository from Git's common directory, stores the
per-project opt-in in project config, and subscribes to shared lifecycle events.

Checkpoint IDs are opaque at every route boundary. The module exposes read-only
list and diff operations plus explicit retention cleanup. It does not expose
refs or any restore, reset, apply, attribution, or revert capability.

Evidence is interval-based: user edits, external processes, and overlapping
sessions may be included. Capture failures become explicit gaps and never block
prompt delivery.

Evidence Git follows the rule for commands that only read (`gitReadEnv` and
`GIT_READ_DIFF_FLAGS` of `@devryan/harness-runtime`): it starts no hook,
`core.fsmonitor`, external diff or text conversion of the repository. Clean filters run, because without them the evidence would
store the full content of Git LFS files. While the multi-user runtime is enabled,
Git and those filters get `managedGitProcessEnv` (`../managed-process-env.js`);
otherwise they get the server's environment.
