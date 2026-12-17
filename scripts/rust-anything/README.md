# The devryan CLI recording

The unit ports this folder once served (`packages/native/ported/<unit>-rs`) were retired on 2026-12-17
(plan 0d, W0.4); git history keeps them. What is left is the recording of the whole `devryan` CLI,
the only proof of the workspace crate `packages/native/crates/cli`.

`packages/native/ported/cli/` holds the recording of the `devryan` CLI (`packages/web/bin/cli.js`)
made with the whole-app commands, and how to replay it; the Rust it is replayed against is the
workspace crate `packages/native/crates/cli` (`devryan-cli`, binary `devryan`).
`packages/native/ported/cli/MAP.md` has every command, its state and the numbers. The CLI manages real things (servers, pid files, signals, the
DevRyan and OpenCode configuration, tunnels, updates), so:

- The original runs only through `packages/native/ported/cli/run.sh`: under
  `scripts/test-isolation-guard.mjs` (private HOME, XDG folders and Git config; DevRyan/OpenCode
  location, endpoint and credential variables removed), and only for the argument vectors in
  `allowed.txt`, which `gen-inputs.mjs` writes with `inputs.jsonl`. Anything else, and no arguments
  at all (that is `serve`), is refused with exit 97. Never add a vector that reaches `serve`, `stop`,
  `restart`, `update`, `enroll-owner`, the tunnel network commands, `tunnel profile add` or a valid
  `runtime bundle resume`; an empty first word and a port-only vector are `serve`.
- Every build is replayed through `packages/native/ported/cli/replay-build.sh <binary>`: the guard,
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
C="$PWD/packages/native/ported/cli"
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
`RUST_ANYTHING_REPO=<repo>/packages/native/ported/cli` at build time (the version and the runner
are found by path from the crate otherwise). `app record`, `app front-door` and `app wire` are not
needed to replay; re-record only after changing `gen-inputs.mjs`. Remove the scratch folder and the target folder by their exact paths when done.
