# Edge Module Documentation

## Purpose
This module is the server's side of the Rust edge (`packages/native/crates/edge`, design X4a): the one helper every in-process start goes through. From X4b the edge owns the public socket and the server listens only on private Unix sockets, so no caller may start the server on TCP itself.

## Entrypoints and structure
- `packages/web/server/lib/edge/start-server.js`: `startServer(options, { loadServer })` imports the server entry (`server/index.js`, which selects the main or the runtime-bundle recovery application) and starts it; `stopServerAfterFailedStart(options)` runs the entry's graceful shutdown for a start that threw before it returned a handle. Exported as `@devryan/web/server/lib/edge/start-server.js`.

## Listening behind the edge

`packages/web/server/lib/edge/child.js` is how a server learns it sits behind the edge:

- `validateEdgeOptions(edge)` checks the `edge` start option `startWebUiServer` takes from either entry (the main application and the bundle-recovery application): `{ dir, key, publicHost, publicPort, listenHost, ready }`. `dir` is the edge's private directory and `key` the 32-byte MAC key; `publicHost`/`publicPort` is the public address the edge listens on, which the server reports as its own port (the startup `devryan:ready` message, tunnels' origin port, the native interview's `getWebBaseURL`, the recovery handle's `getPort`); `listenHost` is the host the edge was asked to listen on, which the exposure policy reads (a network-exposed host still requires a UI password). With it, the entry listens with `createEdgeServer` on `<dir>/c.sock` and calls `ready()` once listening. The recovery application still refuses any non-loopback `listenHost`.
- `readEdgeChild()` is for a server process `devryan-edge serve --spawn` started (the CLI entry, `cli-entry-runtime.js`, calls it). It reads `DEVRYAN_EDGE_DIR`, `DEVRYAN_EDGE_PUBLIC_HOST`, `DEVRYAN_EDGE_PUBLIC_PORT` and `DEVRYAN_EDGE_LISTEN_HOST` from the environment the edge set, and the key and UI password from descriptor 3 (one JSON line, read once, closed; at most 64 KiB). A malformed line fails with a code only and never echoes the secrets. `ready` then writes `{"event":"ready"}` on descriptor 4 and closes it. Without `DEVRYAN_EDGE_DIR` it returns `null` and the entry listens on TCP as before.
- `edgeRequestSocket(edge)` is `<dir>/c.sock`.

Nothing in the product passes `edge` yet: `devryan serve` and Electron start the edge in X4b step 4.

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
