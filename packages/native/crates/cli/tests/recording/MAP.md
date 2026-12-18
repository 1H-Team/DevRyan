# Rust port of the `devryan` CLI (whole app)

The `devryan` command-line tool (`packages/web/bin/cli.js`, its `openchamber` alias included) ported
the way `rust-anything` 5.0.1 ports a whole CLI: its behaviour recorded from the outside, a Rust front
door that owns the entry point and hands every command it does not answer to the original, and the
commands that need no process, port or network moved into one unit crate, proven by replay. Nothing in the product calls, builds, ships
or installs any of it; the released CLI is `cli.js`, unchanged.

| Folder | What |
| --- | --- |
| `app-cases/` | 232 recorded cases (`<case>.toml` with the arguments and exit code, `.stdout`, `.stderr`; `<case>.in/` is the working folder of a case with fixture state), `rust-anything.json` (how they were recorded) |
| `run.sh`, `allowed.txt`, `inputs.jsonl`, `gen-inputs.mjs`, `free-pids.txt` | How the original is run: only the vectors `gen-inputs.mjs` lists, under `scripts/test-isolation-guard.mjs`; `gen-inputs.mjs` also holds the fixtures and the pids they use |
| `seed.sh` | Inside the guard: copies a case's `./home` into the private home (`*.b64` decoded, `home.modes` applied), then runs the command; refuses any HOME that is not a private test home |
| `replay-build.sh` | The `--build` of every front-door replay: guard, then `seed.sh`, then the binary |
| `setup-scratch.sh` | Lays out the scratch repository the tool works in (`<tmp>/ra-cli-repo/rust/app-cases`) |

The Rust is no longer here: since X7a (2026-12-10) the front door and what was the `cli-pure` unit
are one crate of `packages/native`'s workspace, `packages/native/crates/cli` (`devryan-cli`, binary
`devryan`; see `packages/native/DOCUMENTATION.md`). The front door has no router and no switch:
every argument vector goes to the library, and what it does not answer runs the original through
this folder's `run.sh`. This folder keeps the recording and how to replay it
("Replaying" below). `app-cases/.gitignore` re-includes the pid
records and log files the repository-wide ignore rules would drop; until X7a they had been dropped,
so the replay had not reached the pid and log paths.

## Numbers

| Replay (build under the guard) | Passed | Fallback |
| --- | ---: | ---: |
| The original (`app replay`, fixtures restored) | 232/232 | - |
| `devryan-cli` (`packages/native/crates/cli`), X7a | 232/232 | 0.0% (0/232) |

Every case is answered in Rust (before X7a: 219 in Rust and 13 documented as falling back, of which the
replay saw only 8 because the pid fixtures were not tracked; before fixtures: 163 cases, 18.4%
fallback). Every case ran twice when recorded; none was unstable. Normalized: the guard's own line
after a non-zero exit (`[run-root] test-isolation failed; ... keep <tmp>/devryan-test/run-XXXXXX.`) and
the private home in the profile permission warning (`runroot`), the `crypto.randomUUID()` ids
(`uuids`) and the `Date.now()` times (`nowms`) the original makes up for incomplete profiles. Exit
codes, stdout and stderr match byte for byte.

### Fixture state

Cases with a `files` map in `inputs.jsonl` run in a folder holding `home/...`, which `seed.sh` copies
into the private home under the guard (bytes JSON cannot carry come as `<name>.b64`; `home.modes`
sets file modes):

- pid records: unparsable, `0`, negative, empty and non-UTF-8 pids (with and without `.json`), names
  the CLI ignores (`devryan-0.pid`, `devryan-70000.pid`, `devryan-x.pid`), a record that is a folder,
  and records holding pids 99971 and 99973 of processes that are not running (`free-pids.txt`;
  checked free with `ps -p` before recording and before each replay here). The original sends those
  `process.kill(pid, 0)`; a replay can meet a reused pid, and the original then only probes and reads
  (an HTTP probe of record ports 1 and 9, `ps`), never acts on it; the `logs` cases with them use
  `--no-follow`;
- `settings.json`: no port, a string port, `0`, `70000`, malformed, an array (a valid
  `desktopLocalPort` is never recorded: the original would probe it, possibly the developer's app);
- log files: empty, 500 lines, non-UTF-8, rotated (`.log.1`), legacy `openchamber-*.log` (no case
  can read them: `logs` reads a log only for a running instance);
- tunnel profiles: two valid profiles (mode 600 and 644, the second needing trim and lower-case,
  a string origin port, fractional and `-0` times), a mixed store (duplicates, missing fields,
  non-objects, `0x400`/`80`/`1024.5`/`abc` ports, blank id, Unicode), malformed JSON, `profiles` not
  an array, `null`, version 1, no id, no times, non-UTF-8 bytes, the store as a folder, and a legacy
  `cloudflare-managed-remote-tunnels.json` with and without usable entries.

## Commands

State: **in Rust** (answered by `devryan-cli`), **not recorded** (never run, not even under the guard, for the reason given).

| Command / flags | What it does | State | Cases | Why |
| --- | --- | --- | ---: | --- |
| `-v`, `--version` (any command, `--json`) | Prints package.json's version, before anything else | in Rust | 10 | Pure. The glue reads `packages/web/package.json` |
| `-h`, `--help` (any command; `tunnel ...` gets the tunnel help) | Prints the help | in Rust | 18 | Pure text |
| `tunnel`, `tunnel help` | Tunnel help | in Rust | 3 | Pure text |
| Removed flags (`--try-cf-tunnel`, `--tunnel-qr`, `--tunnel-password-url`, `--tunnel[-provider\|-mode\|-config\|-token\|-hostname]`), unknown options, `--expected-revision` outside `runtime` | Errors, exit 1 (text or `--json`) | in Rust | 30 | Pure |
| Parser errors: `--port`/`-p`, `--host`, `--origin-port` missing, invalid or out of range | `TunnelCliError`, exit 2 | in Rust | 33 | Pure; JS `trim`, `parseInt`, `Number#toString` kept |
| Unknown command (with `Did you mean`) | Error, exit 2 (text or `--json`) | in Rust | 12 | Pure; edit distance over UTF-16 units |
| `tunnel <unknown>` | Error, exit 2 | in Rust | 5 | Pure |
| `tunnel completion [bash\|zsh\|fish\|<other>]` | Completion script or error | in Rust | 10 | Pure text |
| `runtime ...` refused by its checks (`bundle_command_invalid`, `bundle_selection_revision_conflict`) | Error code, exit 2 | in Rust | 12 | Validation before the bundle owner is reached |
| `status` (`--json`, `-q`, `--plain`) with no pid to check and no desktop port | "stopped" | in Rust | 14 | Reads `run/` and `settings.json`; creates `run/` (0700) and removes records with a non-positive pid, as the original does |
| `status` with records holding positive pids, a record that is not a plain file, or a desktop port | `kill(pid, 0)`, then `GET /api/system/info` on the record port and `ps`; the desktop port probed the same way; failed records removed | in Rust | 3 | `discovery.rs`, `http.rs`; recorded only with free pids (the probes never run) |
| `logs` (`--json`, `--no-follow`, `--all`, `--port`, `--lines`, `-q`) with no pid to check | "No running DevRyan instance found[ on port N]." | in Rust | 13 | As `status`; no log is read on this path |
| `logs` with a positive pid | Checks the instance, then tails and follows its log | in Rust | 2 | Recorded only with free pids; tail, follow and the probes are unit-tested |
| `tunnel profile`, `list`, `show`, `remove` of a missing name, errors | Saved managed-remote profiles | in Rust | 44 | Reads the store (permission warning from `stat`), and the legacy file only to see that it has nothing to migrate |
| `tunnel profile` when the store is rewritten (version not 2, `null`), migrated from the legacy file, with made-up ids or times, or `remove` of an existing profile | Writes the store (and the legacy file) atomically, mode 600 | in Rust | 8 | `profiles.rs`; `crypto.randomUUID()` and `Date.now()` from `System` |
| Object-prototype names as commands (`toString`, `constructor`, `valueOf`, `hasOwnProperty`, `isPrototypeOf`, `propertyIsEnumerable`, `toLocaleString`, `__lookupGetter__`, `__lookupSetter__`, `__defineGetter__`, `__defineSetter__`, `__proto__`) | `commands[command](options)`: exit 0 silently, `Object.prototype.__defineGetter__: Expecting function`, or `commands[command] is not a function` | in Rust | 15 | No I/O |
| `serve` (and no command at all, an empty first word, any port-only vector such as `--port 8080` or `--port ' 80 '`) | Starts the server (daemon by default) | not recorded | - | Starts a server, writes pid files, opens a port |
| `stop`, `restart` | Signal and restart instances | not recorded | - | Sends signals |
| `update` | Checks GitHub for a newer release | not recorded | - | Network |
| `enroll-owner` | Creates a local-owner enrollment link | not recorded | - | Auth flow, creates a credential |
| `tunnel providers`, `ready`, `doctor`, `status`, `start`, `stop` | Talk to a running instance (default port 3000) | not recorded | - | Network (could reach the developer's running app), start tunnels |
| `tunnel profile add` | Saves a profile with a token | not recorded | - | Writes a credential |
| `runtime bundle resume --expected-revision <N>` (valid) | Resumes a retained runtime bundle | not recorded | - | Changes runtime bundle state |

Through the front door every "not recorded" command runs the original through `run.sh` (the library
returns no answer for it), but no case exercises it.

## What the library answers, exactly

`devryan_cli::answer(args, context)` mirrors `parseArgs` in full and `main()` up to the command dispatch.
It returns no answer (the original runs) when:

- the arguments are not UTF-8, or package.json's version cannot be read (version only);
- the data-root migration that `main()` runs before help and errors might act: anything but
  "no `~/.config/openchamber`, and either no `~/.config/devryan` or one without
  `.devryan-migration.json`", unless a test runner is detected (`NODE_ENV=test`, `VITEST`,
  `NODE_TEST_CONTEXT`); an explicit `DEVRYAN_DATA_DIR`/`OPENCHAMBER_DATA_DIR` always goes to the original
  (checked: with a legacy folder inside the private root, `--help` falls back and the original migrates);
- an error from `main().catch` would be drawn with clack frames (stdout is a terminal, no `--plain`);
- clack output would be coloured (stdout is a terminal, or `FORCE_COLOR` is set); `TERM=linux` gets
  clack's ASCII symbols;
- for `status`, `logs` and `tunnel profile`: the data root is not surely `<HOME>/.config/devryan`
  (an explicit data root, a legacy `~/.config/openchamber`, a HOME that is not normalized), the data
  root or its `run` is not a folder, a profile file holds a string with a lone surrogate, a read JSON
  file nests deeper than 256 levels, or (`logs` in quiet mode, and `tunnel profile` when it may write)
  an error could need clack frames. Every check is made before anything is removed or written;
- the command is not one of the paths above.

## Replaying

`packages/native/crates/cli/tests/recording/` holds the recording of the `devryan` CLI (`packages/web/bin/cli.js`)
made with the whole-app commands, and how to replay it; the Rust it is replayed against is the
workspace crate `packages/native/crates/cli` (`devryan-cli`, binary `devryan`). The CLI manages real things (servers, pid files, signals, the
DevRyan and OpenCode configuration, tunnels, updates), so:

- The original runs only through `packages/native/crates/cli/tests/recording/run.sh`: under
  `scripts/test-isolation-guard.mjs` (private HOME, XDG folders and Git config; DevRyan/OpenCode
  location, endpoint and credential variables removed), and only for the argument vectors in
  `allowed.txt`, which `gen-inputs.mjs` writes with `inputs.jsonl`. Anything else, and no arguments
  at all (that is `serve`), is refused with exit 97. Never add a vector that reaches `serve`, `stop`,
  `restart`, `update`, `enroll-owner`, the tunnel network commands, `tunnel profile add` or a valid
  `runtime bundle resume`; an empty first word and a port-only vector are `serve`.
- Every build is replayed through `packages/native/crates/cli/tests/recording/replay-build.sh <binary>`: the guard,
  then `seed.sh`, which copies a case's `./home` fixture into the private home (and refuses any HOME
  that is not one), then the binary. A build run under the guard alone sees an empty private home and
  fails the `tunnel profile` fixture cases it answers itself (204/232).
- Fixture pid records hold pids of processes that are not running (`free-pids.txt`): check each with
  `ps -p <pid>` (it must print nothing) before recording or replaying, and pick others if one is
  taken. The original sends them `process.kill(pid, 0)`; a `logs` case with them uses `--no-follow`
  (`gen-inputs.mjs` refuses one without). Never put a valid `desktopLocalPort` in a fixture: the
  original would probe that port.
- `app record` and `app front-door` write `<repo>/rust/`, so they run on a scratch repository in the
  OS temp folder, never on the worktree. `app lift`, `app shadow`, `enable`, `setup`, `package`, `go`
  and `mcp` are not run here.

From the repository root, with `rust-anything` and the pinned Rust toolchain on PATH and
`CARGO_TARGET_DIR` outside the repository:

```sh
C="$PWD/packages/native/crates/cli/tests/recording"
(cd "$C" && node gen-inputs.mjs)                    # after editing the vectors: inputs.jsonl, allowed.txt
S=$(sh "$C/setup-scratch.sh")                       # <tmp>/ra-cli-repo: run.sh with absolute paths, rust/app-cases
for pid in $(cat "$C/free-pids.txt"); do ps -p "$pid" >/dev/null && echo "pid $pid is taken"; done
rust-anything app record "$S" --inputs "$S/inputs.jsonl" --no-traps --name devryan \
  --normalize 'runroot=/[^ ]*/devryan-test/run-[A-Za-z0-9]+' --normalize uuids --normalize 'nowms=17[0-9]{11}' -- ./run.sh
rust-anything app replay "$S"                       # the original: every case must pass
(cd packages/native && cargo build --locked --offline -p devryan-cli)  # falls back through $C/run.sh
rust-anything app replay "$S" --build "sh $C/replay-build.sh $CARGO_TARGET_DIR/debug/devryan"   # 232/232, 0.0% fallback
```

`app record` runs about five cases at once (about 75 MB each). Copy a new recording back with
`cp "$S"/rust/app-cases/*.{toml,stdout,stderr} "$S"/rust/app-cases/rust-anything.json "$C/app-cases/"`
and `cp -R "$S"/rust/app-cases/*.in "$C/app-cases/"` (the working folders of the fixture cases).
The crate is formatted and linted with the workspace (`node scripts/check-native.mjs`). A binary
built elsewhere needs `RA_CLI_PACKAGE_JSON=<repo>/packages/web/package.json` and
`RUST_ANYTHING_REPO=<repo>/packages/native/crates/cli/tests/recording` at build time (the version and the runner
are found by path from the crate otherwise). `app record`, `app front-door` and `app wire` are not
needed to replay; re-record only after changing `gen-inputs.mjs`. Remove the scratch folder and the target folder by their exact paths when done.
