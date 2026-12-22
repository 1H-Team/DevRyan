# Terminal WebSocket Transport Protocol

## Goal
Use a single persistent WebSocket for terminal input and output, while keeping the legacy SSE output route and HTTP input route as compatibility fallbacks.

## Scope
- Primary full-duplex path: WebSocket (`/api/terminal/ws`)
- Legacy output fallback: SSE (`/api/terminal/:sessionId/stream`)
- HTTP input fallback remains: `POST /api/terminal/:sessionId/input`

## Framing
- Text frame:
  - client -> server: terminal keystroke payload
  - server -> client: raw PTY output chunk
- Binary frame: control envelope
  - Byte 0: tag (`0x01` = JSON control)
  - Bytes 1..N: UTF-8 JSON payload

## Control Messages
- Bind active socket to terminal session:
  - client -> server: `{"t":"b","s":"<sessionId>","v":2,"replay":true,"r":12}`
  - `replay` asks for `replay-start` / `replay-end` around old output. `r` is the number of the last chunk the client
    has (0 for none); without `r` a chunk is sent once per connection.
- Resize the bound session, in order with its input:
  - client -> server: `{"t":"r","s":"<sessionId>","v":2,"cols":80,"rows":24}`
  - Only to a server whose `ok` says `"resize":true`: an older one counts it as a bad frame. Otherwise, and for a session
    that is not the bound one, `POST /api/terminal/:sessionId/resize`.
- Keepalive ping:
  - client -> server: `{"t":"p","v":2}`
  - server -> client: `{"t":"po","v":2}`
- Server control responses:
  - ready: `{"t":"ok","v":2,"resize":true}`
  - bind ok: `{"t":"bok","s":"<sessionId>","runtime":"node|bun","ptyBackend":"...","v":2,"cols":80,"rows":24,"cut":false,"from":12}`
  - exit: `{"t":"x","s":"<sessionId>","exitCode":0,"signal":null}`
  - error: `{"t":"e","c":"<code>","f":true|false}`

## Reconnect
- The server numbers each chunk of a session's output and keeps the last 64 KB. Every text frame is one chunk, and the
  first one after `bok` is number `from + 1`: the client counts, and gives the number back as `r` when it binds again.
  So nothing is missing or doubled.
- `cut` says that output after `r` is gone. The first chunk then begins with escape sequences for the modes in force at
  that place (alternate screen, cursor keys, keypad, mouse, focus, bracketed paste, cursor visibility), and the server
  gives the program one row less for 150 ms, which makes it draw its screen again.
- `GET /api/terminal/capabilities` names the transports, so a reopened page, which creates no session, uses the socket.
- Older servers send no `from`: the client then sends no `r` and gets the whole buffer. Older clients ignore the new
  fields and send no `r`; they also get the modes and the redraw.

## A program that has ended
- After a program ended by itself its last 64 KB of output and its exit code stay for 30 minutes, for at most 20
  terminals. A bind by its owner is answered as for a live one, followed by `x`; the socket is then not bound. A terminal
  that was closed, restarted, killed or timed out leaves nothing, and the HTTP routes answer 404 as before.

## A client that stops reading
- Output is never held back for a client. One with more than 8 MB unread is closed with code `4008`
  (`too much unread output`), its connection ended 5 seconds later if it does not answer; an SSE client's response is
  ended. It connects again as after any drop and gets the replay.

## Multiplexing Model
- Single shared socket per client runtime.
- Socket has one mutable bound session.
- Client sends a bind control when the active terminal changes.
- Text frames always apply to the currently bound session.
- PTY output is pushed back over the same socket as text frames.
- Client keeps the socket primed so both stream subscription and input reuse the same transport.

## Security
- UI auth session required when UI password is enabled.
- Origin validation enforced for cookie-authenticated browser upgrades.
- Invalid or malformed frames are rate-limited and may close the socket.

## Fallback Behavior
- New clients prefer `capabilities.stream.ws` and reuse the same socket for input.
- If stream WebSocket capability is unavailable, clients fall back to SSE output.
- If terminal input cannot be sent over WebSocket, clients fall back to HTTP input.
- The removed `/api/terminal/input-ws` path should fail with `404 Not Found`.
