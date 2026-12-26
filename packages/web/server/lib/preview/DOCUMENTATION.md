# Preview module documentation

## Scope

The preview proxy supports a project app running on the same host as the DevRyan server, including viewers who reach DevRyan through a Cloudflare or managed tunnel. Tunnel and unknown-public registration requires a live project grant; the proxy stays loopback-only. The routing and isolation rules are enforced in `proxy-runtime.js` and `project-instances-runtime.js`.

A remote DevRyan host previewing an app that runs on an individual user's laptop is not supported. Only a design proposal exists.

## Shutdown

`createPreviewProxyRuntime` keeps every WebSocket it is asked to upgrade. `closeConnections()` ends them; graceful shutdown calls it once native settlement is done, because `server.close` waits for upgraded sockets and `closeAllConnections` does not cover them. `shutdown()` runs when the server has closed and only drops the targets.
