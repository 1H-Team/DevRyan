# SSH remotes

The saved SSH remotes of an app that does not host its server, and who may use them. `ssh` itself runs in the edge ([packages/native](../../../../native/DOCUMENTATION.md#ssh-remotes-cratesedgesrcssh)); this module owns the settings and the owner check. The app calls it with the `sshRemotes.*` rows of the shell channel (`../edge/shell-server.js`). There is no HTTP route, and Electron does not use it: its own `ssh-manager.mjs` stays as it is until the app goes.

## Entry point

`remotes.js`: `createSshRemotes({ ownsHost, readSettings, updateSettings, edge, version, environment })` returns the six handlers. Each takes `session` besides what the table names: the Cookie header the app sends with its API requests, or nothing where there are no accounts.

| Row | Takes | Returns |
|---|---|---|
| `sshRemotes.list` | | `{ remotes, statuses, passwordsSaved }` |
| `sshRemotes.save` | `remotes`, the whole list | `{ remotes, passwordsRemoved }` |
| `sshRemotes.import` | | host names from the user's SSH config: `[{ host, pattern, source, sshCommand }]` |
| `sshRemotes.connect` | `id` | the remote's status once it is ready, with `passwordsRemoved`; it may take minutes; the edge tells the app of each new status with `sshRemotes.changed` (`{ id }`), and `list` then gives it |
| `sshRemotes.disconnect` | `id` | nothing, once it is closed |
| `sshRemotes.logs` | `id`, `limit` (200), `clear` | lines, each after its UTC time (`2026-12-17T02:26:54.120Z text`) |

## Rules

- **The owner only**, for reading too: `ownsHost` in `../multi-user/host-owner.js`, the rule of the Supabase connection routes. Anybody else gets `ssh_owner_only`.
- **Saved remotes keep their shape** in `settings.json`: `desktopSshInstances`, and one entry each in `desktopHosts` (with `desktopDefaultHostId` set back to `local` when its remote is deleted). The server is the only writer, through `updateSettings` of `../opencode/settings-runtime.js`, under the lock every other settings change takes.
- **No saved SSH or UI password.** An older app's (`auth`) is never read for use, sent to the edge or shown. The first write by this code, which is a save or a connection that succeeded, removes all of them and says `passwordsRemoved: true` once. `passwordsSaved` in `list` tells the app that this is still to come.
- **A new command is checked by the edge** (`ssh.check`) before it is saved. One that was saved before stays as it is and in the list, also when the edge refuses it: `list` and `save` then give the remote `refused: { code, message }`, whose message names the option ([which and why](../../../../native/DOCUMENTATION.md#ssh-remotes-cratesedgesrcssh)). `refused` is never saved.
- **A tunnel open to the network** (`0.0.0.0`) that was saved before stays, marked `warnings: ["open_to_network"]`. A new one is refused with `ssh_bind_address`.
- **A remote deleted while it connects** is closed again and not written back.

The errors of a connection come from the edge with its codes; [packages/native](../../../../native/DOCUMENTATION.md#ssh-remotes-cratesedgesrcssh) lists them.

Tests: `remotes.test.js`, `../multi-user/host-owner.test.js`, `../edge/shell-server.test.js` (the rows), and `packages/native/crates/edge/tests/app_shell.rs` (`sshRemotes.list` through the real application).
