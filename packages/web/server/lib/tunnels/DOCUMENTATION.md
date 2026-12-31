# Tunnels Module Documentation

## Purpose
This module contains tunnel provider orchestration for DevRyan, including provider registry/service wiring, managed remote token config lifecycle, and tunnel HTTP route registration.

## Entrypoints and structure
- `packages/web/server/lib/tunnels/index.js`: tunnel service orchestration.
- `packages/web/server/lib/tunnels/registry.js`: provider registry.
- `packages/web/server/lib/tunnels/managed-config.js`: managed remote tunnel token/preset persistence runtime.
- `packages/web/server/lib/tunnels/managed-token.js`: authoritative parser for raw Cloudflare tunnel tokens and supported Cloudflare-generated connector commands.
- `packages/web/server/lib/tunnels/origin-relay.js`: loopback-only raw TCP relay for a stable managed-remote Cloudflare origin port.
- `packages/web/server/lib/tunnels/public-reachability.js`: bounded public-hostname verification against the current DevRyan runtime instance.
- `packages/web/server/lib/tunnels/routes.js`: tunnel API route registration and request orchestration runtime.
- `packages/web/server/lib/tunnels/types.js`: tunnel constants, normalization, and shared type helpers.
- `packages/web/server/lib/tunnels/providers/cloudflare.js`: Cloudflare tunnel provider implementation.

Managed remote tunnel tokens are normalized by `managed-token.js` both before configuration persistence and immediately before cloudflared launch. Persisted configuration and generated token files therefore contain raw tokens only, while the launch boundary also recovers supported legacy command-form values.

## Managed remote origin contract

Managed-remote profiles use schema version 2 and include `originPort` (default `3000`). The
Cloudflare dashboard service remains fixed at `http://127.0.0.1:<originPort>`. When DevRyan's
active web port differs, `origin-relay.js` binds only IPv4 loopback and forwards raw TCP bytes to
the active port, preserving HTTP, SSE, and WebSocket traffic. No relay is created when both ports
match.

The relay is bound before `cloudflared` starts and remains open until the connector exits. Port
conflicts fail with `managed_remote_origin_port_in_use` before connector launch. Managed profile
files are replaced atomically with mode `0600`; schema-v1 entries migrate to origin port `3000`
without rewriting token values.

Each server process has an in-memory random instance ID exposed only in the
`X-DevRyan-Instance-ID` response header on `/health` and `/api/health`. After cloudflared reports a
connection, `public-reachability.js` probes the public hostname for at most 15 seconds and requires
that exact header. A timeout, DNS failure, Cloudflare 502/1033-style response, or mismatched
instance returns `managed_remote_public_unreachable` before the tunnel is reported ready.

Controller reuse is identity-bound to provider, mode, normalized hostname, origin port, and an
in-memory token digest. Reused controllers are publicly verified again before direct account access
is reported ready. During initial startup, a public verification failure accompanied by a cloudflared QUIC
failure triggers exactly one connector restart with `--protocol http2`; there is no retry loop.
Provider metadata exposes only safe origin and lifecycle state: `cloudflareOriginUrl`,
`activeOriginUrl`, `originRelayActive`, `publicReachabilityVerified`, `connectorState`,
`effectiveTransportProtocol`, `lastPublicVerificationAt`, `lastPublicVerificationAttemptAt`,
`publicReachabilityReason`, and `lastPublicStatus`. `localOriginUrl`, `transportProtocol`, and
`cloudflareConfigRequiresManualOriginMatch` remain compatibility aliases for one release.

The status route performs a cached single-attempt public probe for managed-remote controllers.
Failures mark the controller `degraded`. Unexpected connector
exit suspends the service controller and live connections while preserving durable sessions; an explicit stop
continues to wait for process exit before clearing either.

Tunnel start is also gated by authoritative OpenCode readiness. Manual starts return
`503 runtime_not_ready` before connector launch or managed-token persistence. Cold startup awaits
the OpenCode bootstrap before launching a configured connector. An already-connected Cloudflare
connector remains visible during a later OpenCode restart, but `runtimeReady` and `connectReady`
become false and clients must show the stable hostname as unavailable until readiness returns.
Start and status responses expose both booleans. For managed-remote mode, `connectReady` requires a
ready runtime, a non-degraded connector, and either managed-account login or an enrolled
local owner in effective Supabase Off/unconfigured mode. Startup rejects missing
authentication before persisting configuration or launching the connector. With
Supabase Off it returns a private owner link; with On it never issues a bootstrap link.

## Link routing contract

Managed-remote tunnels use Supabase-backed individual account login at the stable
hostname with Supabase On (`policy: account-login`). With Supabase Off or absent,
an enrolled local owner can start or resume the tunnel (`policy: owner-link`).
Manual startup returns a one-time owner link; automatic resume restores the connector
and existing sessions without minting a link. The local settings page can issue a
replacement using `POST /api/devryan/tunnel/links`. Owner links are the only
links an enrolled owner issues; other tunnel modes issue none. A database
outage while On never enables owner-link authentication.

Owner links use the encrypted vault, hashed credentials, single-use POST exchange,
15-minute link expiry, seven-day session expiry, origin/CSRF checks, and revocation.
A persisted `access: owner` grant is accepted only with local-owner authentication
and a managed-remote profile. Grants saved by the retired Bot-only link mode (no
access field, or `access: bots`) still parse and are dropped when the controller
initializes; the vault key `bot-tunnel-authorization-v1` keeps its name. Owner sessions grant the local administrator's workspace
access, including chat, files, Git, terminal and preview streams. Native capabilities,
tunnel/Supabase controls, passkey enrollment and cloud-only features remain unavailable
remotely. Logout revokes only that owner's remote grant. The early boundary records
verified owner requests in a private WeakMap; auth adapters never trust a supplied
principal or a local-owner cookie forwarded through the tunnel.

On an active managed hostname, stale tunnel cookies are cleared before normal
account authentication. Clearing a stale cookie never authenticates a visitor. WebSocket upgrades follow
the same distinction and still require downstream account authentication.

Before all of this, `../security/request-security.js` (`registerCrossSiteBoundary`,
the first layer that can answer) refuses with 403 `cross_site_request` what a page
of another website, or of another port of this machine, makes the browser send, by
the browser's `Sec-Fetch-Site` (`cross-site`, `same-site`):
every method but GET and HEAD, and GET and HEAD of `/api` and `/auth`, upgrades
included. A GET of `/api` or `/auth` that the browser makes before anybody opens the
address (`Sec-Purpose: prefetch`) is refused too when it names no site (`none`), and
so is opening such an address as a page (`Sec-Fetch-Mode: navigate`): a typed or
bookmarked one, or one that another program opened. Only the owner enrolment link and
the interview pages below `/api/devryan/interviews/` are opened that way; an address
that the app opens itself is `same-origin`. A new page for the system browser belongs
outside `/api` and `/auth`.
Opening a page of the app stays possible (tunnel links, invitations, an
MCP server's sign-in coming back), so does the owner enrolment link
`/auth/local-owner-bootstrap` as a whole page, and so does what a previewed app loads below
`/api/preview/proxy/<id>`. A request without that header (the CLI, a server, an
older browser) goes on to the checks here, which refuse a foreign `Origin` or
`Host`. `../security/request-boundary.test.js` holds the table for every sign-in mode.

`access-control.js` is the production authority, initialized before private native
routes, the disconnected boundary, proxies, or WebSocket handlers. Direct-local
classification uses the socket, raw Host and matching Origin, rejecting all
`forwarded`, `x-forwarded-*`, `cf-*`, `x-real-ip`, `true-client-ip`,
`x-client-ip`, `fly-client-ip`, `x-cluster-client-ip` and `via` headers. An inactive connector never makes
a remote peer local. Only requests recorded in this boundary's private WeakSet
can pass the disconnected boundary. Terminal, OpenCode and preview WebSocket
handlers also honor the early upgrade rejection.

Links use `/tunnel/connect#t=...`. GET renders a landing page, removes the fragment
from history and exchanges nothing. Connect sends a same-origin, CSRF-protected
POST. Tokens expire within 15 minutes and are single-use. Fixed seven-day sessions
and hashed link credentials live in the private encrypted authorization vault.
Sessions bind owner, grant access, durable profile, hostname and
authorization generation. Raw credentials do not enter server logs or referrers.
Two fixed installation/tunnel buckets limit exchanges without trusting forwarding headers.


Normal restart resumes the saved managed-remote profile with its existing connector
configuration and preserves unexpired sessions. Recovery suspends live connections
without deleting sessions. Stop, grant revocation, owner changes, authentication-mode
changes and hostname changes invalidate authorization and close associated streams.
Expired/lost sessions require another locally issued link; remote passkey enrollment
is unsupported. `POST /api/devryan/tunnel/links` issues an owner link;
`DELETE /api/devryan/tunnel/grants/:grantId` revokes an owner grant. Both require direct-local
owner authentication and CSRF protection. The routes that start, stop, share or
configure a tunnel themselves ask for an administrator, local access or edit
access to the Tunnel settings page.

Electron enrolls an absent local owner through its in-process server handle.
Standalone web owners explicitly run
`openchamber enroll-owner --port <port>` with the matching `DEVRYAN_DATA_DIR`.
The private filesystem challenge expires after two minutes and is consumed only
by a loopback, same-origin POST. Visiting localhost cannot enroll an owner. Missing
or corrupt vault/key state fails closed; restore the matching pair to recover access.
After enrollment, CLI tunnel commands prove filesystem ownership through a new
one-use challenge and retain their owner cookie only in memory. They cannot
silently enroll a new owner. About reports failed On startup as a connection
failure while preserving On and its managed authentication policy.

## Shutdown contract

Tunnel shutdown is asynchronous and process-authoritative. Provider controllers first send
`SIGINT`, wait for the connector to exit, then escalate to `SIGTERM` and `SIGKILL` with bounded
grace periods. `createTunnelService().stop()` keeps the active controller registered until the
provider confirms exit and coalesces concurrent stop requests onto the same promise.

The `/api/devryan/tunnel/stop` route waits for that promise before revoking bootstrap/session
artifacts or clearing the active tunnel identity. If the connector cannot be stopped, the route
returns `tunnel_stop_failed` and preserves both controller and authentication state; this prevents a
still-public connector from being reclassified as a local unauthenticated request path.

On POSIX, `spawnCloudflared` (`cloudflare-tunnel.js`) starts every connector in its own process
group and ties it to the host with `startCommandParentDeathWatchdog`
(`opencode/parent-death-watchdog.js`). If the host exits without stopping the tunnel (crash,
`SIGKILL`, or a shutdown step that threw), the watchdog signals the connector group with `SIGTERM`
and then `SIGKILL`, but only while that PID still runs the exact launched argv. A watchdog that
cannot start logs `cloudflared_watchdog_unavailable` and the tunnel keeps running. Host shutdown
stops the tunnel even when an earlier step fails: the bundle checkpoint's producer stop runs
`tunnelService.stop()` after any producer failure and rethrows afterwards, and graceful shutdown
stops the active controller even if UI auth disposal rejects.

## Public exports (routes.js)
- `createTunnelRoutesRuntime(dependencies)`: creates tunnel routes runtime and helpers.
- Returned API:
  - `registerRoutes(app)`
  - `startTunnelWithNormalizedRequest(request)`
