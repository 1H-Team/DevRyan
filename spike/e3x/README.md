# E3-x: an installed DevRyan updates to an app without Electron

A spike on a branch that is never merged. It asks whether the public DevRyan, installed and unchanged, can update itself to a small Rune app, and what is left when that app refuses, crashes or stays silent.

| File | What it is |
|---|---|
| `guard/` | `Contents/MacOS/DevRyan`: starts the app and guards it during an update. No window; it links only libSystem and libiconv |
| `app/` | `Contents/MacOS/DevRyan-app`: a Rune window with the version. In the control bundle it is the main executable and answers the update itself |
| `update/` | The candidate's side of the shipped update protocol |
| `bundle.mjs` | Builds `DevRyan.app` and its DMG around them; the runtime files, the service bridge and the LaunchAgents come from the public app |
| `plan.mjs` | The cases, what is predicted for each, and how a run is judged |
| `run.json` | The public version under test (with its published size and SHA-256) and the runs, in three groups |
| `rehearse.mjs`, `stand-in-installer.mjs` | The local half: the shipped updater's functions on a real test DMG, with the programs started outside a bundle |
| `run.mjs` | The real thing. It refuses to run anywhere but on a GitHub-hosted Mac without a DevRyan |

## The guardian

On a start without an update, `DevRyan` becomes `DevRyan-app` in the same process. During an update it first forks a guardian, an orphan that macOS does not know as an app. The guardian records itself as the candidate, accepts 5 s after the app's first frame, and then clears the update's record. If the app dies, reports a failure or draws nothing within 60 s, it asks for the rollback. If the guardian dies, the app does that. If both die, the next start does.

**Never open the test DMG or start the bundle on a Mac you use.** It carries DevRyan's identity. The programs do nothing unless their data folder holds a marker file that only these scripts write, but macOS would still register the app.

## Start a run

Push the commit to a branch named `packaged-run/e3-x`, and delete that branch afterwards. The report, the log and the screenshots are in the run's `e3-x-report-<group>` artifacts; the DMGs never leave the runner.

To test another public version, change `baseline` in `run.json`. Its size and digest come from:

    gh release view vX.Y.Z --json assets --jq '.assets[] | [.name, .size, .digest]'

## Local checks

    node --test e3x.test.mjs
    cargo test --release --locked
    node rehearse.mjs --binary <target>/release/e3x-app --guard <target>/release/e3x-guard --installed 2.0.14 --out <report.json>

`rehearse.mjs` needs `packages/web/runtime/darwin-arm64` (`bun scripts/build-native-runtime.mjs`).
