# The app (`packages/app`)

DevRyan's own window, on [Rune](https://github.com/anomalyco/rune). It starts `devryan-edge` with the server behind it, signs the owner in and shows a page; when something goes wrong it shows a screen with a way on. It is a Cargo workspace of its own (lockfile, `rust-toolchain.toml`, `deny.toml`) and takes the crates of `packages/native` by path. No build or release script calls it yet, and it is not packaged.

## Crates

| Crate | What it is | May depend on |
| --- | --- | --- |
| `crates/lifecycle` | `Lifecycle::step(at, event) -> effects`: starting, held, running, failed, stopping. No I/O, clock or window. | nothing |
| `crates/backend` | One run of the backend: starts the edge, holds the channel, tells `Fact`s; `Connection` is the server for a page. | `lifecycle`, `devryan-edge`, `ureq` |
| `crates/ui` | Colours, type, logo, controls, and the lifecycle's screens as functions of its state. | `lifecycle`, `rune` |
| `crates/app` | `devryan-app`: the window's state (`shell.rs`), pages (`page.rs`), Rune's app (`window.rs`). | all of them |

`ui` never sees `backend`, and `backend` never sees `rune`.

## A start and its end

- `DevRyan-app` is started by the updater's guardian, a small program without window code that also answers `--runtime-service` (`packages/native/crates/app-update`). The app owes it two things: word of its first real frame (`crates/app/src/launch_report.rs`, one function, nobody listens yet), and a clean end when told to stop (a stop signal quits as Command-Q does).
- `devryan-app --edge PATH [--server-directory PATH] -- PROGRAM ARGUMENTS...` names what to start. Without them the app opens on its recovery screen.
- The window opens at once. A run (`crates/backend/src/run.rs`) makes a private 0700 directory, listens on `s.sock`, starts the edge with `--spawn --shell` and a key on a descriptor, and proves both ends ([packages/native](../native/DOCUMENTATION.md), "An app that owns a supervised server"). The server's phases are the progress; its code and message are the failure.
- Once the server is ready the app asks `runtimeBundle.inspect`; a held start waits for the user, any other gets the owner's session (`issueLocalOwnerSession`) and the page is connected.
- A run ends with exactly one of `StartFailed`, `Lost` and `Ended`, when the edge has exited. A loss starts the next run at once and is told until the user has read it; three within five minutes are left to the user.
- Quitting asks the server to stop (`server.stop`, 25 s), then closes the channel, which makes the edge stop it. A second quit, or the end of the login session, does not wait. If the app dies, the channel ends and the edge stops the server.

## Adding a page

A page (`crates/app/src/page.rs`) holds its own state and implements `Page`: `connect`, `disconnect`, `poll`, `view`. Work that blocks runs on the page's own threads and comes back over a channel, followed by `wake()`; `poll` takes it before the next frame. Handlers are written on the page's type with `on(|page: &mut MyPage, tx| …)`. Neither `lifecycle` nor `shell.rs` learns what a page holds. `sessions.rs` is the example.

- HTTP: `Connection::get`, through the edge with the owner's session, off the window's thread.
- Calls to the server's process: methods of `Connection` over the channel (`start_open_code`).

## Look

Nothing is copied by hand where the web UI has a file for it: colours are `packages/ui/src/lib/theme/themes/devryan-default-{light,dark}.json`, the button size is `typography.ts`, the fonts are the IBM Plex Sans files `bun install` puts in `packages/ui/node_modules` (so it must have run before a build), the mark is `DevRyanLoad.svg`. Measures that are only in a component or a page are constants beside a comment that names it. The appearance follows the system.

## Tests

- `cargo test` in this directory: the lifecycle's table; the whole window headless (`crates/app/src/shell/tests.rs`: screens, Tab order, names and roles from the accessibility tree); `crates/backend/tests/run.rs` against the real edge and server entry (needs `node` and `node scripts/ensure-edge-native.mjs`).
- `cargo build -p devryan-app --features driver && node --test packages/app/qa/window.test.mjs`: a real window that opens inactive and is driven through Rune's inspector socket (`qa/drive.mjs`). The `driver` feature is off in the product: no socket, no milestones on stdout.
- `node packages/app/qa/measure.mjs`: start to first frame, start to signed in, memory and idle CPU, against a real server.
- `cargo deny --offline check bans licenses sources`.

Every test has a home of its own in the OS temp directory and leaves no process.
