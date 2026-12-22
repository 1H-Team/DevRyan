# E3-x: an installed DevRyan updates to an app without Electron

A spike on a branch that is never merged. It asks whether the public DevRyan, installed and unchanged, can update itself to a small Rune app, and what is left when that app refuses, crashes or stays silent.

| File | What it is |
|---|---|
| `app/` | The test app: it answers the update first, then opens a Rune window with its version |
| `bundle.mjs` | Builds `DevRyan.app` and its DMG around it; the runtime files, the service bridge and the LaunchAgents come from the public app |
| `plan.mjs` | The cases, what is predicted for each, and how a run is judged |
| `run.json` | The public version under test (with its published size and SHA-256) and the runs |
| `rehearse.mjs` | The local half: the shipped updater's functions on a real test DMG, with the program started outside a bundle |
| `run.mjs` | The real thing. It refuses to run anywhere but on a GitHub-hosted Mac without a DevRyan |

**Never open the test DMG or start the bundle on a Mac you use.** It carries DevRyan's identity. The program does nothing unless its data folder holds a marker file that only these scripts write, but macOS would still register the app.

## Start a run

Push the commit to a branch named `packaged-run/e3-x`, and delete that branch afterwards. The report, the log and the screenshots are in the run's `e3-x-report` artifact; the DMGs never leave the runner.

To test another public version, change `baseline` in `run.json`. Its size and digest come from:

    gh release view vX.Y.Z --json assets --jq '.assets[] | [.name, .size, .digest]'

## Local checks

    node --test e3x.test.mjs
    cargo test --release --locked
    node rehearse.mjs --binary <target>/release/e3x-app --installed 2.0.14 --out <report.json>

`rehearse.mjs` needs `packages/web/runtime/darwin-arm64` (`bun scripts/build-native-runtime.mjs`).
