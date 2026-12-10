# Edge Module Documentation

## Purpose
This module is the server's side of the Rust edge (`packages/native/crates/edge`, design X4a): the one helper every in-process start goes through. From X4b the edge owns the public socket and the server listens only on private Unix sockets, so no caller may start the server on TCP itself.

## Entrypoints and structure
- `packages/web/server/lib/edge/start-server.js`: `startServer(options, { loadServer })` imports the server entry (`server/index.js`, which selects the main or the runtime-bundle recovery application) and starts it; `stopServerAfterFailedStart(options)` runs the entry's graceful shutdown for a start that threw before it returned a handle. Exported as `@devryan/web/server/lib/edge/start-server.js`.

## Who starts the server
Every caller that starts the web server, and how. A new caller uses `startServer` or one of the two product start paths; it never imports `server/index.js` to call `startWebUiServer` itself.

| Caller | How |
|---|---|
| `packages/electron/main.mjs` `startLocalServer` | product path: the server in Electron's main process (Electron topology, design §1.4) |
| `packages/web/bin/cli.js` `serve` (`--foreground` in-process, daemon as a detached child) | product path (design §1.3) |
| `packages/web/package.json` `dev:server`, `packages/web/scripts/dev-server-watch.mjs`, `.claude/launch.json` | run the server entry as a program (`server/index.js --port`) |
| `scripts/qa/isolated-host.mjs` (node runtime) | `startServer` |
| `scripts/qa/live-credential-owner.mjs` | `startServer`, `stopServerAfterFailedStart` |
| `scripts/qa/live-provider-handoff.mjs` | `startServer` |
| `scripts/opencode-v2-native/package-application-lifecycle-driver.mjs` | `startServer` |
| `scripts/opencode-v2-native/package-cold-recovery-driver.mjs` | `startServer` |
| `scripts/qa/release-upgrade-lane.mjs` (hop child) | `startServer` in a tree that has this helper; older release trees start their own entry |
| `scripts/qa/front-lane.mjs` | `devryan serve --foreground` under the edge binary |
| `packages/web/server/lib/opencode/runtime-host/runtime-bundle-recovery.test.js` | the recovery application's own unit test, which starts it directly |

Callers that only stub the start (`scripts/opencode-v2-native/package-application-evidence.test.mjs`, `packages/electron/tests/startup-retry.test.mjs`) start nothing. Scripts that start `isolated-host.mjs` as a process (`scripts/qa/run.mjs`, `browser-live.mjs`, `settings-loading.mjs`, `adaptive-delegation-trials.mjs`, the profile preparations) reach the server through it.
