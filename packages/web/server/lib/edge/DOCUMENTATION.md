# Edge Module Documentation

## Purpose
This module is the server's side of the Rust edge (`packages/native/crates/edge`, design X4a): every start of the web server runs `devryan-edge` as a held child of the server's own process and listens only behind it, on a private Unix socket. There is no direct listen and no fallback: a missing or altered binary, or an edge that cannot bind, refuses the start.

## Entrypoints and structure
- `packages/web/server/lib/edge/held.js`: `startBehindEdge(start, options)` starts the server with `start` (an entry's `startWebUiServer`) behind its own held edge and returns the server's handle, whose `stop` stops the server first and then the edge. Exported as `@devryan/web/server/lib/edge/held.js` (Electron imports it). One start:
  1. checks the binary (`native-edge.js`) and resolves the public host and port as the entries do (`host`, else `DEVRYAN_HOST`, else `127.0.0.1`; `port`, else 3000; `localhost` binds `127.0.0.1`, another name its first address);
  2. makes a 0700 directory `<tmp>/dre-<8 hex>` (under `/tmp` when the OS temp dir would make `c.sock` longer than 103 bytes) and a 32-byte key;
  3. spawns `devryan-edge serve --listen <ip>:<port> --hold --upstream-dir <dir> --secrets-fd 3` in its own process group, so terminal signals reach only the server, which stops the edge itself; writes `{"key":"<base64>"}` on the pipe at descriptor 3 and closes it;
  4. reads the edge's ready line for the bound port (port 0 works; a taken port fails as `EADDRINUSE`);
  5. starts the entry with `edge: { dir, key, publicHost, publicPort, listenHost, ready }`, where `ready(server)`, called by the entry once it listens, gives the listening socket the edge's socket buffers (`tuneEdgeUpstream`) and writes `go`;
  6. if the edge exits on its own, logs it, calls the handle's `recordEdgeExited` (the main application journals a `lifecycle` record `edge_exited` with the exit code or signal) and stops the server (exiting the process when the start asked `exitOnShutdown`). If the server's process dies, the edge's control pipe ends and the edge exits, so a `kill -9` leaves no edge behind.
  The key is never in an environment, a file, a log or argv. The handle carries `edgePid`.
- `packages/web/server/lib/edge/native-edge.js`: `locateEdgeBinary()` is `lib/edge/native/devryan-edge` beside the module (the `app.asar.unpacked` copy in the packaged app); `edgeEligibility(binary)` checks the platform (macOS, Linux), an executable file, a schema-1 provenance (`devryan-edge.json`) naming `devryan-edge` with an `edge+<digest>` build, and the binary's size and SHA-256 against it: `edge_native_platform`, `_missing`, `_provenance`, `_hash`. In a checkout `node scripts/ensure-edge-native.mjs` writes both files (the release build, rebuilt only when the binary's hash, its platform or the edge crate's source digest differ); the packaged app ships them unpacked, signed, with the provenance rewritten after signing (`scripts/edge-native/packaged-edge.mjs`).
- `tuneEdgeUpstream(server, { binary })` (`native-edge.js`) runs `devryan-edge tune-upstream --fd 3` with the server's listening descriptor shared as descriptor 3: the edge sets its send and receive buffers to 1 MiB, which every connection it accepts takes. macOS gives a Unix stream socket 8 KiB, and the sender's buffer alone sets how much one write moves, so without it a large response leaves Node 8 KiB per event-loop turn (a 40 MiB response took six times as long as on loopback TCP). Node has no call for a socket's buffers, so the descriptor is read from the server's handle. It is performance only: a refusal is logged by code and the server keeps the default buffers. Under `serve --spawn` the child's `ready(server)` does the same with this build's binary, checked as a start checks it.
- `packages/web/server/lib/edge/start-server.js`: `startServer(options, { loadServer })` imports the server entry (`server/index.js`, which selects the main or the runtime-bundle recovery application) and starts it through `startBehindEdge`; `stopServerAfterFailedStart(options)` runs the entry's graceful shutdown for a start that threw before it returned a handle. Exported as `@devryan/web/server/lib/edge/start-server.js`.

## Listening behind the edge

`packages/web/server/lib/edge/child.js` is how a server learns it sits behind the edge:

- `validateEdgeOptions(edge)` checks the `edge` start option `startWebUiServer` takes from either entry (the main application and the bundle-recovery application): `{ dir, key, publicHost, publicPort, listenHost, ready }`. `dir` is the edge's private directory and `key` the 32-byte MAC key; `publicHost`/`publicPort` is the public address the edge listens on, which the server reports as its own port (the startup `devryan:ready` message, tunnels' origin port, the native interview's `getWebBaseURL`, the recovery handle's `getPort`); `listenHost` is the host the edge was asked to listen on, which the exposure policy reads (a network-exposed host still requires a UI password). With it, the entry listens with `createEdgeServer` on `<dir>/c.sock` and calls `ready(server)` once listening. The recovery application still refuses any non-loopback `listenHost`.
- `readEdgeChild()` is for a server process `devryan-edge serve --spawn` started (the CLI entry, `cli-entry-runtime.js`, calls it; the QA front lane and the edge's own tests start the server that way). It reads `DEVRYAN_EDGE_DIR`, `DEVRYAN_EDGE_PUBLIC_HOST`, `DEVRYAN_EDGE_PUBLIC_PORT` and `DEVRYAN_EDGE_LISTEN_HOST` from the environment the edge set, and the key and UI password from descriptor 3 (one JSON line, read once, closed; at most 64 KiB). A malformed line fails with a code only and never echoes the secrets. `ready` then writes `{"event":"ready"}` on descriptor 4 and closes it. Without `DEVRYAN_EDGE_DIR` it returns `null` and the CLI entry starts its own held edge (`startBehindEdge`).
- `edgeRequestSocket(edge)` is `<dir>/c.sock`.

`startBehindEdge` passes `edge` on every product start (Electron, `devryan serve` foreground and daemon, the dev servers).

## Socket facts

Behind the edge the request socket is the edge's private Unix socket, so its address, port, TLS state and server say nothing about the client. The edge signs what it saw in one header per request (`X-DevRyan-Edge-Facts`, format in [packages/native](../../../../native/DOCUMENTATION.md#devryan-edge)), and `packages/web/server/lib/security/edge-facts.js` is the server's side:

- `createEdgeServer(app, { key, onRefused })` is the server every entry listens with behind the edge. Its own `emit` verifies the facts before any `request`, `checkContinue`, `checkExpectation`, `upgrade` or `connect` listener runs, prepended or added later ones included; a request without valid facts gets `400` and its connection is closed, and `onRefused` gets the reason (`edge_facts_missing`, `_repeated`, `_malformed`, `_mac`, `_replayed`, `_connection`), never the header. It allows Node's limits plus the facts header: `maxHeaderSize` 16,384 + 1,024 and `maxHeadersCount` 1,001 (Node answers `431` past 1,000 headers when the count is unset, measured on Electron 44's bundled Node, and the edge does the same).
- `verifyEdgeFacts(req, key)` checks one header, its HMAC-SHA256 over the JSON and this request's method and target, and a sequence that grows on its connection; it then removes every `x-devryan-edge-*` header and freezes the facts on `req.edgeFacts`.
- The accessors every site uses: `peerAddress`, `isLoopbackPeer`, `localPort`, `listenAddress`, `isEncryptedSocket` and `clientIp` (Express's `req.ip` under `trust proxy: true`: the leftmost `X-Forwarded-For`, else the peer). Without facts (a server not behind the edge) each reads the socket as before.

The sites that read the socket now read the accessors: `security/direct-local-request.js`, `security/request-security.js`, `multi-user/runtime.js` (`requestIp`, `isLoopbackRequest`), `ui-auth/session-cookie.js`, `ui-auth/ui-auth.js`, `ui-auth/ui-passkeys.js`, `browser-cdp/discovery-runtime.js`, `browser-cdp/lease-runtime.js`, `preview/proxy-runtime.js` and `opencode/ssh-managed-identity.js`. `req.secure` and `req.protocol` need no change: no listener terminates TLS, so they read `X-Forwarded-Proto` or `false` as before. `security/edge-facts-sites.test.js` is the rule that keeps it so (oxlint 1.89 has no `no-restricted-syntax`): it fails on `req.ip`, `req.ips` or a request socket's address, port, TLS state or server anywhere in the server's sources outside `edge-facts.js` and `opencode/openai-oauth-bridge.js` (its own loopback callback listener, which the edge never fronts). The listeners' own `server.address()` reads (the start runtime, the recovery application, `orchestration/private-host.js`, `git/test-https-hosts.js`, `opencode/core-routes.js`, the native interview's `getWebBaseURL`) are not request facts; they change when the entries move onto the private sockets.

## Who starts the server
Every caller that starts the web server, and how. A new caller uses `startServer` or one of the two product start paths; it never imports `server/index.js` to call `startWebUiServer` itself.

| Caller | How |
|---|---|
| `packages/electron/main.mjs` `startLocalServer` | `startBehindEdge(startWebUiServer, …)` in Electron's main process (design §1.4); `killSidecar`'s `handle.stop` stops the edge after the server |
| `packages/web/bin/cli.js` `serve --foreground` | `startServer` in the CLI's own process (it stays the server's process; the edge is its held child) |
| `packages/web/bin/cli.js` `serve` (daemon) | spawns `server/index.js`, whose command-line entry calls `startBehindEdge` |
| `packages/web/package.json` `dev:server`, `packages/web/scripts/dev-server-watch.mjs`, `.claude/launch.json` | run the server entry as a program (`server/index.js --port`): its command-line entry calls `startBehindEdge`; `dev:server` and `dev:server:watch` run `ensure-edge-native.mjs` first |
| `scripts/qa/isolated-host.mjs` (node runtime) | `startServer` |
| `scripts/qa/live-credential-owner.mjs` | `startServer`, `stopServerAfterFailedStart` |
| `scripts/qa/live-provider-handoff.mjs` | `startServer` |
| `scripts/opencode-v2-native/package-application-lifecycle-driver.mjs` | `startServer` |
| `scripts/opencode-v2-native/package-cold-recovery-driver.mjs` | `startServer` |
| `scripts/qa/release-upgrade-lane.mjs` (hop child) | `startServer` in a tree that has this helper; older release trees start their own entry |
| `scripts/qa/front-lane.mjs` | `devryan-edge serve --spawn` in front of `server/index.js` (the edge supervising the server, design §1.3) |
| `packages/web/server/lib/opencode/runtime-host/runtime-bundle-recovery.test.js` | the recovery application's own unit test, through `startBehindEdge` |

Callers that only stub the start (`scripts/opencode-v2-native/package-application-evidence.test.mjs`, `packages/electron/tests/startup-retry.test.mjs`) start nothing. Scripts that start `isolated-host.mjs` as a process (`scripts/qa/run.mjs`, `browser-live.mjs`, `settings-loading.mjs`, `adaptive-delegation-trials.mjs`, the profile preparations) reach the server through it.
