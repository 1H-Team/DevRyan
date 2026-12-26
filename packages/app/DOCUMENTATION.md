# The app (`packages/app`)

DevRyan's own windows, on [Rune](https://github.com/anomalyco/rune). It starts `devryan-edge` with the server behind it, signs the owner in and shows a page in each window, of this server or of a DevRyan on another machine; when something goes wrong it shows a screen with a way on. It is a Cargo workspace of its own (lockfile, `rust-toolchain.toml`, `deny.toml`) and takes the crates of `packages/native` by path. No build or release script calls it yet, and it is not packaged.

## Crates

| Crate | What it is | May depend on |
| --- | --- | --- |
| `crates/lifecycle` | `Lifecycle::step(at, event) -> effects`: starting, held, running, failed, stopping. `Access`: whether a server lets the user in. No I/O, clock or window. | nothing |
| `crates/backend` | One run of the backend: starts the edge, holds the channel, tells `Fact`s; `Connection` is the server for a page, `connect` finds one on another machine (`remote.rs`). | `lifecycle`, `devryan-edge`, `ureq`, `rustls` |
| `crates/ui` | Colours, type, logo, controls, and the lifecycle's screens as functions of its state. | `lifecycle`, `rune` |
| `crates/app` | `devryan-app`: the owner of the backend (`owner.rs`), the servers windows show (`hosts.rs`, `server.rs`), the windows (`shell.rs`), pages (`page.rs`), Rune's app (`window.rs`). | all of them |

`ui` never sees `backend`, and `backend` never sees `rune`.

## One backend, many windows

- One process has one `Owner` (`crates/app/src/owner.rs`): the lifecycle, the run, and while it serves the `Connection` to it. No window starts, stops or holds a backend. The owner knows no window either: each turn returns what changed (the server is gone, one came, the app ends) and the shell passes it on.
- `Shell` (`crates/app/src/shell.rs`) is Rune's one state, shared by all windows: the owner, and a `View` for each window under its key with what is that window's alone (its page, whether its diagnostics were copied). Every window draws from the same lifecycle, so a failure, a restart and its notice are the same in all of them, and the notice is read once.
- A window shows one server (`View::host`): this machine's (`local`) or one the user has saved (`desktopHosts` in the settings, `hosts.rs`). The app has one `Guest` for each, however many windows show it: it asks who may come in, holds what is typed, and once in, the `Server` for the pages. This machine's lets its owner in without asking unless it has accounts; its guest ends with the run, another's stays until the app ends. A window on another machine's server does not notice how this machine's does.
- Closing one of several windows closes it and its page. Closing the last one on screen hides it, page included, and the backend goes on; the Dock, a second start and New Window bring it back. Rune's first window (`main`) can only hide, because it is the one that hears the system ask the app to quit; closed beside others, its view is dropped and the window stays away until none is left.
- One process runs for a user (`window.rs`, `rune::single_instance`): a second start hands its links over, brings the running one forward and ends. In a bundle macOS itself does this.
- The first window comes back where it rested (`place.rs`): size, position, zoomed and full screen, in `app-window.json` in the data root. Until that file exists the place is read from `desktopWindowState` in the server's `settings.json`, where the app before this one kept it. The app reads `settings.json` (`settings.rs`) and never writes it: it is the server's. It never makes the data root either, because the server may still have to move the old folder there. Further windows open in the standard size, as today.
- The menu (`menu.rs`) holds today's titles and shortcuts. An item is the shell's own or a `Command` (`command.rs`) for the page of the front window; an item is greyed while that page does not take it (`Page::takes`, asked at every poll, so it must be cheap). A slice that brings a feature says so in its page's `takes` and `command`; the menu itself needs no change.
- The server's settings are the selected runtime bundle's `web-data/settings.json`, and the data root's only while there is no bundle (`settings.rs`).
- Whatever is opened outside the app goes through `open.rs`: only `http` and `https` addresses, only absolute paths.
- The server's `desktop.notification` becomes a `Notice` (`crates/backend/src/notice.rs`), which the shell shows through `notice.rs` unless it is only for a user who looks elsewhere and a window has the keyboard; the server hears of that too (`window.focused`). Notifications need a bundle: started from the checkout, the app shows none.
- What is asked from outside, by a click on a notification or by a link (`link.rs`: `devryan://` and `openchamber://` with `session/<id>`, `project/<path>` or `host/<id>`), brings the app to the front and goes to the front window's page as `Command::OpenSession` or `OpenProject`; a host is shown in that window, and only a saved one. Without a server it waits for one; the last one asked wins. A link comes from any web page: it may show something, never do something. The system learns of the schemes from the bundle.
- `desktopKeepAwakeEnabled` keeps the display on from the start, also with every window hidden (`awake.rs`, macOS's `caffeinate`, which ends with the app). The settings page of a later slice calls `Shell::keep_awake` when the user changes it. After the computer has slept every page hears `Page::woke`.
- A quit asks the server first what it would interrupt (`Effect::CheckQuit`, answered within two seconds whatever the server does) and puts today's question over the page if there is something, or if the server could not say. Cancel is what Return and Escape do. A signal, the guardian's stop and the end of the session do not ask (`Action::Stop`).

## A server on another machine

- `/health` must name a DevRyan version. From before the rename (1.x) it names the old one only: `Connection` then asks for `/api/devryan/…` under its old name, `/api/openchamber/…`. Nothing else depends on the version: a page asks for what it needs and says so when it is not there.
- `/auth/session` says how a person signs in: a password, an account, or, on this machine only, a test identity without a password ([runtime verification](../../docs/AGENT_RUNTIME_VERIFICATION.md)). The answers and the words are `SessionAuthGate.tsx`'s.
- The session is in the `Connection`'s memory, shared by its clones, and nowhere else: after a restart of the app the user signs in again. It goes to the server's own origin only; a redirect is not followed.
- `https` trusts what this Mac trusts (`rustls-native-certs`), as a browser on it does. An address with a password in it is none.
- A window opens on `desktopDefaultHostId`. The app reads the saved servers and never writes them.

## The stream and the engine

Not built yet; their place is the `Server` (`crates/app/src/server.rs`), of which there is one for each server the user is signed in to. The session list and the chat build on this together:

- **One stream, one reader.** `Server::new` starts one thread. It alone reads the server's event stream (`GET /api/global/event`, server-sent events for all directories, through `Connection`), reconnects it with the last event's id, and alone holds the client engine (`packages/native/crates/client-engine`), whose values are `Rc` and never leave their thread. No window, page or other thread opens a stream or sees an engine value.
- **A window gets a snapshot.** A page asks the `Server` in `connect` for a watch on what it shows (all sessions, one chat). A watch holds the newest `Arc` of a plain Rust value made by the engine's thread, `Send`, without engine or JSON types, and is filled at once if the engine already has it: a second window, or one opened late, waits for nothing. Two windows with the same subject hold the same `Arc`.
- **News is a wake.** After it has put a new snapshot in a watch, the engine's thread calls the wake once per batch, at most once per frame. `poll` takes the newest and says whether it was new; those in between are never seen. A subject nobody watches is not made into snapshots.
- **What a user does** goes to the server over `Connection` from the page's own thread. What must show before the server answers (a message just sent) is told to the engine's thread first, as today's `packages/ui/src/sync/optimistic.ts` does, so that every window shows it.
- **A restart** of this machine's server drops its `Server` and with it the thread, the stream and the engine. Pages keep the last snapshot on screen under the lifecycle's notice and get new watches from the next `connect`; nothing is carried from one engine to the next, because the server is the authority.

Each subject is a module of its own with its snapshot type, its watch and the engine families it needs, so the list and the chat share only the reader. Whoever starts first builds the reader with its first subject.

## A start and its end

- `DevRyan-app` is started by the updater's guardian, a small program without window code that also answers `--runtime-service` (`packages/native/crates/app-update`). The app owes it two things: word of its first real frame (`crates/app/src/launch_report.rs`, one function, nobody listens yet), and a clean end when told to stop (a stop signal quits as Command-Q does).
- `devryan-app --edge PATH [--server-directory PATH] -- PROGRAM ARGUMENTS...` names what to start. Without them the app opens on its recovery screen.
- The window opens at once. A run (`crates/backend/src/run.rs`) makes a private 0700 directory, listens on `s.sock`, starts the edge with `--spawn --shell` and a key and the launch secrets on a descriptor, and proves both ends ([packages/native](../native/DOCUMENTATION.md), "An app that owns a supervised server"). A launch secret is what `launch-secret-names.js` calls one among this process's variables (`crates/backend/src/environment.rs`): it is in no environment the app gives a program, because `ps` shows those. The server's phases are the progress; its code and message are the failure.
- Once the server is ready the app asks `runtimeBundle.inspect`; a held start waits for the user, any other gets the owner's session (`issueLocalOwnerSession`) and the pages of all windows are connected.
- A run ends with exactly one of `StartFailed`, `Lost` and `Ended`, when the edge has exited. A loss starts the next run at once and is told until the user has read it; three within five minutes are left to the user.
- Quitting asks the server to stop (`server.stop`, 25 s), then closes the channel, which makes the edge stop it. A second quit, or the end of the login session, does not wait. If the app dies, the channel ends and the edge stops the server.

## Adding a page

Every window has a page of its own (`crates/app/src/page.rs`), which holds that window's state and implements `Page`: `connect`, `disconnect`, `poll`, `view`. `connect` gives it the app's one `Server`, also when the window opens long after the start. Work that blocks runs on the page's own threads and comes back over a channel, followed by `Server::wake()`; `poll` takes it before the next frame. Handlers are written on the page's type with `on(|page: &mut MyPage, tx| …)`, which finds the page of the window they were used in. Neither `lifecycle` nor `shell.rs` learns what a page holds. `sessions.rs` is the example.

- HTTP: `Server::connection().get`, through the edge with the owner's session, off the windows' thread.
- Calls to the server's process: methods of `Connection` over the channel (`start_open_code`).

## Look

Nothing is copied by hand where the web UI has a file for it: colours are `packages/ui/src/lib/theme/themes/devryan-default-{light,dark}.json`, the button size is `typography.ts`, the fonts are the IBM Plex Sans files `bun install` puts in `packages/ui/node_modules` (so it must have run before a build), the mark is `DevRyanLoad.svg`. Measures that are only in a component or a page are constants beside a comment that names it. The appearance follows the system unless the user chose one in the View menu.

## Tests

- `cargo test` in this directory: the lifecycle's table; the whole app headless with several windows (`crates/app/src/shell/tests.rs`: screens, Tab order, names and roles from the accessibility tree, closing and restarting under open windows); `crates/backend/tests/run.rs` against the real edge and server entry, and `launch_secrets.rs` against the server's own rule (needs `node`, `node scripts/ensure-edge-native.mjs` and `bun scripts/build-native-runtime.mjs`: without the native ledger a server cannot close in order and is stopped by its watchdog after 20 s).
- `cargo build -p devryan-app --features driver && node --test packages/app/qa/window.test.mjs`: a real window that opens inactive and is driven through Rune's inspector socket (`qa/drive.mjs`). `DEVRYAN_APP_BINARY` names another build of the app than the debug one; under `scripts/test-isolation-guard.mjs`, which takes that name out, `CARGO_TARGET_DIR` does. Every wait has a limit, so an app that is missing, does not start or does not end fails its test with the reason. The `driver` feature is off in the product: no socket, no milestones on stdout.
- `node packages/app/qa/measure.mjs`: start to first frame, start to signed in, memory and idle CPU, against a real server.
- `cargo deny --offline check bans licenses sources`.

The App workflow (`.github/workflows/app.yml`, one macOS job) runs all of these but the measurement when something the app is built from changes; the window test does not fail it yet. It is apart from `ci.yml` because a release waits for that one.

Every test has a home of its own in the OS temp directory and leaves no process.
