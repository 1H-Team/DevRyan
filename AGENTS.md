# DevRyan agent guidance

DevRyan is the web and Electron interface to OpenCode over HTTP and SSE. Canonical repository: `1H-Team/DevRyan`.

## Hard rules

- Work only inside this repository unless the user authorizes another path in the current task. Do not read, clone, compare or modify upstream OpenChamber (`openchamber/openchamber`, `btriapitsyn/openchamber`, `../openchamber`) or `../opencode` without explicit permission in the current task.
- DevRyan names are canonical: `DEVRYAN_*`, `@devryan/*`, `devryan:*` events, `X-DevRyan-*` headers, `__devryan*` globals and `~/.config/devryan`. The old OpenChamber names are accepted aliases only (readers accept both, new code writes DevRyan names). New app bundles use `dev.devryan.desktop`; retain `dev.openchamber.desktop` and its keychain, launchd and profile identities as migration inputs for installed apps. Preserve the legacy `packages/desktop` compatibility path and the migration contracts listed in [identity compatibility](docs/IDENTITY_COMPATIBILITY.md). None of this authorizes upstream access.
- No new JavaScript dependencies unless requested. Rust crates are allowed where a port needs them: permissively licensed (no GPL-family licence), pinned to an exact version, named with their licence in the package's report, and passing the licence and advisory check (`node scripts/check-native.mjs`). No editor extensions.
- Never add secrets, log sensitive data, or type, store or transmit passwords. Use the password-free agent-test login ([runtime verification](docs/AGENT_RUNTIME_VERIFICATION.md)) for live checks.
- The released desktop app is `packages/electron`; fixes and features for it go there. The native client that will replace it is built in `packages/native` and ships nothing until its cutover. `packages/desktop` is frozen legacy Tauri, kept only for released-install compatibility ([cutover runbook](docs/TAURI_TO_ELECTRON_CUTOVER.md)).
- No `codemap.md` files.
- Commit with explicit `git add <paths>`; other sessions leave work in the tree.
- The public release is exactly one `DevRyan-<version>-arm64.dmg`. Do not break `/releases/latest` updater discovery. The supported install is the latest DMG; in-app upgrades from older installs are best-effort and not a release gate (owner decision 2026-10-26, see [release pipeline](docs/RELEASE_PIPELINE.md#installer-candidate-verification)). Never delete, re-upload or edit a published release or its `devryan-release/` ledger tag ([release pipeline](docs/RELEASE_PIPELINE.md)).

## Code

- Shared UI is `packages/ui`; the web backend is `packages/web/server`; shared runtime packages own their documented contracts. Find ownership through package manifests, entrypoints and the nearest `DOCUMENTATION.md`, and update that file when you change an owner, entrypoint or contract.
- Electron starts the web server in-process or connects to its own runtime service. The backend's Rust processes are supervised children with one owner each: the native ledger (`devryan-ledger`, a child of the server's host) and, from X4, the Rust edge (`devryan-edge`, which owns the listening socket; see the plan's section 0c and research file 35 for which process starts which). Each exits when its parent does and fails loudly; none has a JavaScript fallback. The native client starts and supervises the backend as a child process. Do not add any other backend process. The React UI uses runtime capabilities and the preload bridge, not shell-identity branches.
- Make the smallest correct change in the surrounding style. Enforce safety in core logic, not only in UI or prompts, and make partial failure and recovery explicit.
- Use typed boundaries: no `any`, blind casts or guessed payload shapes. In the React UI, use Base UI wrappers, theme variables and `packages/ui/src/lib/typography.ts`, and import toasts from `@/components/ui`. The native client takes its theme tokens and strings from the same data.
- OpenCode host upgrades start from `bun scripts/opencode-upgrade-report.mjs` and follow the [OpenCode upgrade runbook](docs/OPENCODE_UPGRADES.md).
- Keep streaming paths cheap: stable references, narrow subscriptions ([performance guidance](docs/AGENT_PERFORMANCE.md)). Terminal CLI behaviour follows the [CLI policy](docs/CLI_POLICY.md).

## Rust

- Rust lives in `packages/harness-runtime/native` (the ledger: `ledger-core`, built to WebAssembly and tracked with its provenance, and the `ledger` workspace) and `packages/native` (the edge, the route groups, the scheduler core, the client engine and, later, the native client). One toolchain pin: `packages/harness-runtime/native/ledger-core/rust-toolchain.toml`.
- A port lands only with its proof: tests written first; equality with the JavaScript it replaces shown by vectors generated from that JavaScript, a differential run of both, an outside oracle where one exists (Git for Git data) and a byte comparison of everything persisted (`scripts/ledger-dual-run` for the ledger); and a measurement showing it is not slower or heavier.
- No switch and no fallback. A port ends when the Rust is the only implementation in the product and the JavaScript it replaces is deleted, in a series of packages: freeze the reference first (the JavaScript's answers as tracked vectors, or a pinned reference commit the harness checks out under the OS temp dir), cut over, soak through a full `validate:full` and a live check on an isolated host, then delete. A Rust failure is an error reported like any other. Merging to `main`, tagging and releasing stay the owner's.
- Development and the test suites build and start the native binaries the product starts (`node scripts/build-ledger-native.mjs --package` and its successors); a Rust toolchain at the pinned version is a development prerequisite.
- A port reproduces dispatch, concurrency, retries, timing and persisted bytes exactly. An intended difference is a separate, approved change.
- Generated vectors must come out the same on Linux and macOS: no `**` or `Math.pow` with a base that is not a power of two, no ordering that depends on the default locale.
- No GPL code. Rust sources, lockfiles and build output never ship in the app.
- Verify with `node scripts/build-ledger-core.mjs --verify` and, for the workspaces, their build scripts' `--verify`.

## Verify

- `bun run validate` is the gate before every push and release tag. It lints and type-checks what changed, runs the affected package tests and always the startup contract, and fails if the run left new scratch in `.cache/`. CI runs every check of `bun run validate:full` on every push to `main`, across isolated build and test lanes whose union is verified by the suite contract.
- Tests and QA delete their scratch on success, failure and interruption. Use the OS temp dir (`scratchParent()` in `scripts/qa/run-root.mjs`); only tools that must stay inside the repository write under `.cache/`. Keep a failed run's files only with `--keep-artifacts` or `DEVRYAN_KEEP_ARTIFACTS=1`. `bun run cache:prune` previews `.cache` cleanup.
- Fix failures your change causes. Never weaken an assertion or skip a test. Report what passed, what failed and what you could not run.
- Live and native checks have their own prerequisites: [TESTING.md](docs/TESTING.md), [QA.md](docs/QA.md). Keep them isolated from the user's running app and data.

## Diagnostic journal

For a reported runtime issue (stuck session, failed prompt, abort, stream or sync anomaly), read the diagnostic journal before forming a code-only theory. Resolve Error Log UUIDs through the administrator detail API, correlate session, call, tool, message and task IDs, and run the journal gap check before concluding. Commands: [runtime verification](docs/AGENT_RUNTIME_VERIFICATION.md).
