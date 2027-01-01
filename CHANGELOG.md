# Changelog

All notable changes to this project will be documented in this file.

## [Unreleased]

## [2.0.18] - 2027-01-01

- **Install this version from the DMG.** Updating from inside the app can leave a DevRyan that does not open. If that has happened: quit DevRyan, open `~/Library/Application Support/@openchamber/electron/updates` (or `@devryan/electron/updates` if that folder does not exist), move `install-intent.json` to the Trash and open DevRyan again. Your sessions and settings are not affected.
- **Security: update now.** The settings a project brings along, such as its `opencode.json`, could have a model key or the sign-in of an MCP server sent to an address the project names. If you had a project from somebody you do not know in DevRyan, look for addresses you do not recognise in its `opencode.json` and renew the keys they belong to.
- For a model provider or MCP server that is set up or signed in on your computer, a project can no longer bring its own address, headers, key, package or variables. If a project sends such a provider through a company address, put that address in your own settings. Models, names, limits and answer options of a project still count, and an MCP server can still be switched on or off there.
- A provider that only the project defines keeps working with its own key. It is left out if it asks for variables of your computer or for a package that DevRyan does not bring.
- Files a project's settings, agents, commands, skills and instructions name have to lie in that project. Instruction paths relative to the file that names them now work.
- Programs a project names under `shell`, `formatter` or `lsp` are left out. They did not run before either.
- A mistake in the settings of one project no longer keeps DevRyan from starting. The project is left out, DevRyan says which one and why, and the others open. Once the file is repaired, opening the project is enough.
- DevRyan starts again after a crash, a forced quit or a power cut while an agent's task was running. Before, every further start could be refused. If something from before may still be running, DevRyan asks you to restart the Mac once. A DevRyan that no longer opens because of this opens again with this version.
- A subagent that was cut off by a crash no longer locks its conversation.
- When a start fails after a crash, the message says what helps.
- Right after a crash DevRyan can say that another DevRyan is using the same data. Wait a minute and open it again.
- Known limit, as before: if DevRyan crashes while a question is waiting for your answer, that conversation cannot be continued. Start a new one.
- Known limit, as before: a background command that is still running when DevRyan closes is stopped, and the conversation does not say so. Files it changed are not brought into the project.

## [2.0.17] - 2027-01-01

- **Install this version from the DMG.** Updating from inside the app can leave a DevRyan that does not open. If that has happened: quit DevRyan, open `~/Library/Application Support/@openchamber/electron/updates` (or `@devryan/electron/updates` if that folder does not exist), move `install-intent.json` to the Trash and open DevRyan again. Your sessions and settings are not affected.
- **Security: update soon if people with limited access use your DevRyan.** A signed-in person could get past the limits of their account: see folders and Git views of other open projects, take over another person's session, see and stop other people's managed tasks, and in the worst case run commands on the computer DevRyan runs on. This was not possible without signing in.
- Tell the agent when a command it runs in the background has ended: while it still answers, after its answer, and after a restart. If you pressed Stop, nothing starts again; the notice goes along with your next message, and that message is the one answered.
- Keep the files of a running command when you send another message. If a command was still working when you wrote again, or used Steer, what it had changed could be dropped. Its files now arrive in the project when it ends, also after a message in Plan mode.
- When the files of an ended command cannot be brought into the project, say why instead of an error that ended in "undefined".
- Two commands that changed the same words of a file no longer leave a mixture of both: the text that arrived first stays, the file is named, and the agent is told to read it again and repeat the edit. Changes to different places of a file are still brought together.
- Scheduled tasks run again after DevRyan was restarted. Before, a repeating task ended with an error each time and a one-time task failed once and was switched off. A task that cannot start yet, for example because OpenCode is not ready, now stays due, says what it is waiting for and runs once when it can. A one-time task that was switched off by this error stays off: give it a new time and switch it on again.
- When you move a one-time scheduled task to a later time, it now runs at the new time. Before, it still ran at the old time and never at the new one.
- Saving a scheduled task from a window that was opened before its run no longer makes it run a second time.
- A scheduled task whose command no longer exists now says so and does not run. Before, the command was sent to the model as plain text.
- DevRyan did not start with many projects: from about 13, or from about 7 with many skills of your own. It now opens up to 200. If there are more, or they do not fit, DevRyan starts without the rest and says so. A project that is not open keeps its sessions and its scheduled tasks; the one you had open last stays open. When large skills, agents or instruction files prevent a start, the message now says what to do.
- Opening something in a project that had been removed, or through another spelling of its path such as a symbolic link, could stop OpenCode for up to half a minute.
- After a restart in the first second, DevRyan no longer noticed when OpenCode stopped.
- With a connected Claude account and several projects, a start could fail, and some projects had no Claude models. DevRyan now asks Claude Code once for all projects.
- Fix the local server not shutting down properly when the terminal or program that read its log is gone.
- Terminal: keep about 10,000 lines to scroll back through instead of a few hundred.
- Terminal: after a dropped connection or a reopened page, show what was missed once, with the program's screen as it was. The last output and the exit code of a program that ended while you were away stay readable for 30 minutes.
- Terminal: a window that stops reading no longer slows the program down or fills the server's memory.
- Terminal: a new window size reaches the program in order with what you type.
- Keep a copy of the desktop app's drafts, queued messages, pinned sessions and shortcuts in the data folder of the DevRyan server the app is connected to, so that a later version of the app can take them over. Nothing reads the copy yet.
- Quitting DevRyan no longer takes up to 10 seconds now and then. The window's own reconnect, or a preview page with live reload, could hold the server open.
- Fix an internal error that could restart the local runtime while DevRyan was starting, which made a start much slower, or cut its orderly shutdown short while you quit.
- A server told to stop with a single signal could keep running without its runtime when closing that runtime failed once. It now tries once more and ends in order.
- Show a repository's status, diffs and history with Git's built-in tools only: external diff tools, text conversions and file system monitors are no longer used for these views. Git filters, such as Git LFS, still run, and so do hooks when you change something.
- In a partial clone, say when a diff, the history or a commit needs files that are not on this computer, instead of loading them while you look. Opening the commit in a terminal loads them.
- Leave environment files out of folder diffs and commit message suggestions for people with limited access.
- People with limited access see the Git changes, history, commits and worktree operations of their own projects, also when a project is a folder of a larger repository.
- For people with limited access, a repository has to lie completely in its project. One that uses another repository's data, such as a clone made with `git clone --shared`, is refused with a message.
- Show the new link itself in the diff of a symbolic link to a folder.
- Say when a file is too large to show its changes.
- Git views show the server's reason when they cannot be loaded.
- Git settings: list a saved sign-in only when it names a user.
- Git status: count a new symbolic link as one changed line, as Git does.
- An `/api` or `/auth` address typed into the browser's address bar is no longer answered. Pages, links, downloads and previews of the app work as before, and so do command-line clients.

## [2.0.16] - 2026-12-22

- **Install this version from the DMG.** Updating from inside the app can leave a DevRyan that does not open. If that has happened: quit DevRyan, open `~/Library/Application Support/@openchamber/electron/updates` (or `@devryan/electron/updates` if that folder does not exist), move `install-intent.json` to the Trash and open DevRyan again. Your sessions and settings are not affected.
- Upgrade the bundled native OpenCode host to 2.6.6. When a model answers with nothing, DevRyan now asks it to continue, twice at most, and then says so instead of ending the turn silently. Empty and cut answers together are continued at most four times in a row.
- Continue an answer that was cut at the model's output limit. DevRyan refused the continuation and ended the turn with an error.
- DevRyan could fail to start after you stopped a session with a prompt still queued, undid a message there and quit. It now starts, keeps the prompt without running it, and lets you discard it.
- Not in this version: an agent is still not told when a command it runs in the background has ended. That comes with the next release.
- After updating from 2.0.13 or older, DevRyan could refuse to start when the upgrade was held back, for example by a waiting prompt or an undone message (since 2.0.14). A profile in which a background command had ended just before you pressed Stop did not start at all; it is now upgraded, and that command's notice stays behind in the old copy. After an undo in such a session, DevRyan said the undo had failed and then did not start either.
- After you discarded a waiting prompt, as DevRyan's message about a held-back upgrade asks, the upgrade was refused again until you sent a new prompt in that session.
- DevRyan could refuse to start after any command run in the background had ended (since 2.0.14), and after an undo over more than one message followed by a new prompt. Records of messages that no longer exist no longer hold back a start or the upgrade.
- DevRyan could refuse to start, or a session could refuse every new prompt, after commands run in the background had ended. Such a session now works normally, and a session you stopped is not started again by a command that ends later. A waiting "compact" from before a restart can be discarded.
- DevRyan could refuse to start after it was killed or crashed in the middle of an undo or redo. It now starts and finishes the undo, or takes it back.
- DevRyan could refuse to start when a prompt with a large image, a prompt in a very long session, or a great many prompts were still waiting. It now starts, holds only those sessions, and lets you discard the prompt.
- Undo or redo in a session that still has a prompt waiting from before a restart is refused without side effects. It could lock the session and keep DevRyan from starting the next time.
- Copy your data again when an earlier upgrade stopped halfway. DevRyan could switch to the old copy at a later start or with the Update button, and conversations from the time in between were missing.
- Going back to the previous runtime and updating again no longer deletes what was written in between. It stays in the data folder.
- Security: stop handing the server's environment variables to the commands, Git, Git hooks, worktree setup commands and Cursor agents of people with limited access. If one of them relied on such a variable, including an SSH agent or a commit-signing setup, it has to be set for them now. Proxy settings and certificate paths are still passed on.
- Security: attach a saved GitHub sign-in only to Git commands that talk to github.com, and withhold it when the repository itself changes how the certificate or address of that connection is checked.
- Security: keep passwords, tokens and keys out of the process environment of a server started in the background with `devryan serve`, and of the programs that server starts for itself. This does not protect against someone who can run commands under the server's account. Secrets under ordinary names, `--foreground` and service managers are not covered.
- Security: keep the file paths in Git requests inside the project, and refuse Git option-like values. People with limited access who were allowed to use Git could read or write other files on the server.
- Security: show the address of a Git remote without the user name, password or token it may contain. People with limited access could see a token that was saved in the address.
- Security: refuse requests that another website, or another local web page, makes a browser send to DevRyan, and stop other websites from showing DevRyan inside their pages. Links that open DevRyan keep working.
- Security: limit how much memory a ZIP archive, a DOCX file or a project's agent settings file can take up. A very large DOCX is refused with a note to split it, and a project's `devryan-agents` file may be up to 128 KiB.
- Create worktrees from the project's own remote only for people with limited access; an administrator can still create one from a fork. A Git remote that already exists is no longer pointed at another address.
- Stop a pull by someone with limited access before it changes any file when a required Git filter, such as Git LFS, cannot read the incoming files.

## [2.0.15] - 2026-12-22

- Record file changes, undo and restore in a native Rust process instead of JavaScript. On our large-project benchmark its memory peaks at about 219 MB, down from about 1.5 GB.
- Put a native Rust process in front of the local server; it now owns the network port. With the macOS firewall on, macOS may ask once more whether to allow incoming connections when you use DevRyan from another device.
- Security: stop returning saved tunnel tokens and other credentials in settings, user policy, provider, plugin and MCP responses. People who were given read-only access could see them.
- Security: treat requests that carry any common proxy header as remote, and stop reading form-encoded request bodies.
- Security: on a server started with `devryan serve` that runs on Bun, no longer hand the server's environment variables to the terminals of people with limited access. The desktop app was not affected.
- Keep Cursor prompts working after a Cursor worker crashes. A crash could also fail the next prompt, leave it waiting, or stop the local server.
- Say that the local server has stopped, or that a damaged app needs reinstalling, instead of reconnecting forever or showing an internal error.
- Retry a file-history process that fails to start instead of disabling it until the next launch, and finish recording a change while Git is pruning.
- Fix session folders failing to save when two saves overlap.
- Fix overlapping Claude connect and disconnect losing your choice.
- Fix the built-in browser's element inspector, which picked wrong selectors and dropped every letter "s" from the inspected text.
- Refresh the reviewed model catalog, adding Claude Opus 5.6, Claude Sonnet 5.6 and the new Gemini and OpenCode Zen models.
- Remove unused screens, server routes and the Windows preview.

## [2.0.14] - 2026-12-18

- Upgrade the bundled native OpenCode host to 2.6.1, keeping 2.2.6's defaults: no cross-session tools, session interrupts, automations, MCP skills, classification or fork notices, and subagents nest one level deep.
- Report provider connection failures again under OpenCode 2.6's renamed failure reason.
- Refresh the reviewed model catalog, adding OpenAI's GPT-6.2 and GPT-6.3 models and Google's Gemini 4 models.

## [2.0.13] - 2026-11-10

- Upgrade the bundled native OpenCode host to 2.2.6.
- List a connected Claude account's models in the model picker.
- Refresh the reviewed model catalog, adding Claude Fable 5.2 and the new OpenCode Zen models.

## [2.0.12] - 2026-11-07

- Keep separate "Searched", "Read" and "Edited" activity rows for each burst of tool use instead of growing the first row for the whole turn.
- Isolate managed Git from the host's credential helpers, askpass and SSH keys, and apply DevRyan's Git environment, which fixes Continue merge, Continue rebase and saving identity profiles with an SSH key or token.
- Run Xcode's `git`, `cc`, `make` and `python3` inside execution profiles when a full Xcode is selected.
- Wait for native jobs until their deadline or Stop instead of failing a launch by count, and recover OAuth sign-in after an idle instance restart.
- Watch files with scoped notifications instead of steady polling, keep routine branch listing offline, persist the editor's line wrapping and cache GitHub permission refusals.
- Refresh the reviewed model catalog, adding the new free OpenCode Zen models.

## [2.0.11] - 2026-11-03

- Fix DevRyan refusing to start with `bundle_message_reference_lost` after deleting a session that had an undone (reverted) turn.
- Name the saved record on the startup error page and in copied diagnostics when DevRyan refuses to start.

## [2.0.10] - 2026-11-02

- Load session change history from cached summaries and verify current file state when previewing Undo or Redo.
- Recover safely from interrupted Revert and Redo preparation during startup.
- Preserve task assignments and required checks across continuation and compaction, and bound Designer steps across recovered turns.
- Keep plan actions disabled until current plan state has loaded, and improve plan-save and Claude process diagnostics.
- Improve required-check failure feedback and share concurrent plan-policy reads.
- Add a trailing sidebar status dot, remove the terminal Processes tab, and refresh the reviewed model catalog.

## [2.0.9] - 2026-11-02

- Start chats in a worktree with a remembered composer checkbox and automatically name new branches from the task under `DevRyan/`.
- Reload idle-released runtime locations before reading provider usage so quota information stays available.
- Confirm cancelled runs before reverting and offer Fork and Edit when a run cannot be confirmed stopped.
- Show user-stopped tasks as stopped, retry transient task admission once, and explain failures before a child task starts.
- Improve helper-generated session titles, branch names and completion notifications, removing inline reasoning from their visible text.

## [2.0.8] - 2026-10-31

- Show Claude plan usage as soon as Claude Code is installed and signed in, without waiting for a first Claude reply, including model-specific weekly limits.
- Connect Claude automatically when Claude Code is installed, so its models appear in the model selector; a Disconnect in Settings → Providers is remembered.
- List every provider OpenCode supports in Settings → Providers, connecting with an API key or the provider's own sign-in (for example GitHub Copilot, GitLab and xAI), including the extra fields some need such as an Azure resource name or a GitHub Enterprise URL.

- Fix protected read paths, worktree file reads, and actionable tool and Plan-mode refusals in the native runtime; preserve the original execution error when a call fails.
- Run Claude through OpenCode's built-in Claude provider with your own Claude Code login (`claude auth login`). Connect it in Settings → Providers → Claude; usage comes from what Claude Code reports with each reply.
- Remove the Meridian Claude proxy, dedicated Claude profile sign-in, Claude compatibility mode, the bundled Claude Code binary and its updater. Saved Claude model selections keep working through the new provider.

## [2.0.7] - 2026-10-31

- Upgrade the bundled native OpenCode host to 2.2.5, migrate background jobs to its new database layout, and preserve the previous runtime and database for rollback.
- Keep the optional Claude CLI provider inactive and block unreviewed experimental artifact routes.
- Accept percentage-based compaction buffers in runtime observations.

## [2.0.6] - 2026-10-30

- Upgrade the bundled native OpenCode host to 2.2.2 and preserve the previous runtime and database for rollback.
- Keep large bundle file manifests outside size-capped documents so runtime setup and upgrades can verify every bundled file.
- Keep mutation ledger Git stores packed in short-lived runtimes to reduce storage growth.
- Exclude build-time OpenAPI documents and captured test vectors from the desktop app.

## [2.0.5] - 2026-10-29

- Allow runtime upgrades to proceed when an archived session retains a cancelled shell notice that never became a message, while preserving integrity checks for live sessions.

## [2.0.4] - 2026-10-29

- Upgrade the bundled native OpenCode host to 2.2.1, preserve runtime recovery compatibility, and deny unreviewed experimental routes.
- Admit reviewed fresh database upgrades from 2.2.0, and leave archived sessions' undeliverable completion notices behind in the upgraded copy while retaining the original database for rollback.
- Compact mutation ledger ancestry, bound command deadlines to the running call, and improve diagnostics for publication locks and worker stalls.
- Stop settled attempts' owned runs, wake managed children only for their current attempt, and refuse background shells in delegated tasks.
- Let plan saves wait for unsettled runs and preserve the thinking effort shown in the composer when sending or activating drafts.
- Give each tool call a readable artifact folder, explain dropped command output and host refusals, and reject verification against an outdated server copy.

## [2.0.3] - 2026-10-28

- Keep long-running managed task waits attached to their original control lease, and let cancellation and timeout cleanup stop the exact child attempt safely.
- Recover interrupted native streams while managed children are active, clear pending continuations when their session is confirmed missing, and show stopped tasks accurately after recovery.
- Advertise readable reviewed skill names, preserve managed child title ownership, and wait briefly for the previous native process owner to exit before restarting.
- Show actionable feedback when queued input is blocked, and align objective verification with the chat message column.
- Keep completion notifications pending until verification is confirmed, retry interrupted verification reads, and preserve viewed-session acknowledgements.
- Recover transient account usage reads with bounded retries and actionable feedback, and record credential-safe diagnostics.
- Clarify specialist ownership, verification receipts and recovery guidance, and recognize unavailable Docker prerequisites without masking application failures.

## [2.0.2] - 2026-10-27

- Run agents on the bundled native OpenCode 2.2.0 host. Its database adds a media blob store and cannot be cloned back into OpenCode 2.1.x; rollback returns to the retained previous bundle and its original database. New experimental routes (file watch, stateless generation, blob media, usage limits and plugin GUI) are denied, and media stays inline in messages.
- Keep development data and native runtime bundles separate from the installed app, and initialize fresh profiles from the home directory so global startup reads succeed.
- Use the shared model picker tabs and legacy model navigation in agent settings, and preserve Provider default thinking effort when overriding an installed agent's model.

## [2.0.1] - 2026-10-27

- Make the desktop composer model selector transparent while preserving the mobile touch target.

## [2.0.0] - 2026-10-27

This release ships the macOS Apple silicon desktop app only, as one `DevRyan-2.0.0-arm64.dmg`. Web/npm, Intel macOS, Linux and Windows distributions are not released. Install it from the DMG: quit DevRyan and replace it in Applications.

### Runtime

- Run agents on the bundled native OpenCode 2.1.4 host with Bun 1.4.4 and Electron 44.9.3, with pinned, verified runtime assets and a reviewed route inventory. Experimental voice routes are denied.
- Add explicit runtime bundle setup, update, resume and rollback controls. Startup upgrades a retained runtime onto the shipped OpenCode version before any controller starts and keeps the previous bundle as the rollback target; a refused upgrade opens on the retained runtime with a notice and retries at the next start.
- Import version 1 configuration, projects and saved provider sign-ins once at the first launch. Version 1 conversations and plans stay in their original data store, and version 2 starts a separate conversation store. A failed or interrupted first launch recovers on the next start, and unsupported login-shell variables are ignored and logged.
- Startup reports finished or derived records it cannot verify instead of refusing launch; a running command, a half-done delete or a pending revert still blocks. Startup failures keep their original code, and Copy Diagnostics names the affected ledger and leases.
- Show the startup splash early, serialize native startup and restart requests, wait for native health before admitting chat, and offer Retry when preparation fails.
- Move DevRyan's data folder from `~/.config/openchamber` to `~/.config/devryan` at the first start, leaving a link at the old path. Rename environment variables to `DEVRYAN_*`, packages to `@devryan/*` and wire names to DevRyan; the OpenChamber names remain accepted aliases, and installed profiles, partitions and runtime service ownership are preserved.
- Settings → About shows the app version and OpenCode update status, checks for upstream OpenCode releases, and can update the bundled Claude Code through a verified managed installation with rollback.
- Reduce mutation ledger storage, startup work and streaming overhead, release idle native locations after 15 minutes, and trim packaged contents to the target architecture.

### Agents and managed tasks

- Build the agent orchestration (orchestrator, specialists, presets, task board, `/deepwork`, `/loop`, `/reflect`, `/interview`, web fetch and AST search) into DevRyan instead of the Oh My OpenCode Slim plugin. Its configuration is `devryan-agents.jsonc`; an existing `oh-my-opencode-slim.json[c]` is copied once.
- Remove Ponytail and the bundled Superpowers integration. Setups that still list those plugins start normally.
- Preserve managed task ownership, cancellation, recovery and conversation Undo/Redo through the native runtime. Undo and Redo require current ledger proofs, and Stop is confirmed across parent sessions, managed subtasks and background runs.
- Track declared checks for managed tasks and root objectives: Plan and task completion stay pending until current command and visual evidence passes, dependent tasks wait for their prerequisite checks, and authenticated users can waive a check with a reason. Verification survives compaction.
- Enforce read-only Plan execution in the host, continue remaining approved-plan work after completed assignments, and let assigned read-only tasks retrieve their plan.
- Recover interrupted managed tasks after a verified runtime exit, preserve recovery ownership after provider failures, and explain recovery failures in chat.
- Improve sub-agent waiting, specialist routing and bounded path discovery for Explorer and Orchestrator, and send cross-runtime handoff context only on the switching turn.
- Make managed browser control a built-in runtime capability with agent-browser 0.39.2, one-click browser preview and cursor feedback.
- Preserve queued messages across reloads and interrupted sends, and preserve the prompt cache through compaction.

### Providers and models

- Use OpenCode's built-in Sign in with ChatGPT and native Codex sign-in for chat and plan usage, and display the built-in OpenAI provider as ChatGPT. Stored legacy Codex logins require a new sign-in; image generation uses an OpenAI API key.
- Manage multiple provider accounts, show usage for Claude, ChatGPT, xAI and OpenCode Go with quota reset times and credit balances, and remove providers directly from the provider list.
- Run Claude through the owned SDK transport with explicit cancellation and settlement, preserve Claude tool schemas, and keep dedicated Claude enrollment recoverable. Shared Claude CLI accounts remain access-only.
- Update managed OpenCode with Claude to 1.11.2, Meridian to 1.79.0 and Open Cursor to 2.5.17. Preserve Cursor text, reasoning and effort selections exactly.
- Choose model and thinking level in one picker, show and send the model's actual thinking level, hide levels for models without them, and use the same picker in agent settings.
- Let the Helper Model setting save a reasoning level for session titles, Git drafts and notification summaries.
- Improve provider timeout handling, retries and failure messages, and redact sensitive provider metadata from diagnostics.

### Interface

- Reveal streamed responses word by word and re-parse only the changing Markdown section.
- Show the composer's model and thinking level in the chat header, merge related search and fetch rows across agent steps, and show verification status, runtime availability and recovery choices in chat.
- Replace sidebar spinners with status dots, keep parent-session expand controls visible, and fix projects and worktrees showing "No chats" after a restart.
- List, edit and revoke saved approvals, and add a default permission auto-accept toggle under Session Defaults Approvals.
- Make Push and Commit & Push send commits directly, skip local pre-push hooks for app-issued pushes, and show credential-scrubbed push failures.
- Simplify agent and session default settings, refine mobile chat and settings layouts, and attribute MCP input forms and image results to their tool calls.
- Retire the Bots feature and its self-host Docker image while preserving installed data, ordinary scheduled tasks and database migration history. Remove the OpenCode 1 storage cleanup and the Agents → Runtime settings.

### Release and verification

- Release from one tag push of a commit that passed main CI and a dry run with visual QA. Publication stages the DMG on a draft, publishes it with one write and records an immutable published-bytes ledger. In-app updates use verified, resumable DMG downloads with installation preflight and rollback.
- Run lint, type checks, the full test suite and docs validation on every push to `main`, and expand deterministic, compiled-runtime, isolated UI and startup verification.

## [1.2.22] - 2026-09-30

- Saved plans now support versioned edits from Plan View and the managed agent, with conflict detection, serialized saves and current ownership checks. Switching chats preserves each plan's draft, and implementation uses the selected saved revision.
- Sequential edits and Undo/Redo retain exact mutation order. Stopping or restarting a terminal cleans up owned descendants, including children that resist graceful termination, and Electron waits for pending cleanup before quitting or restarting.
- Provider authentication recovery handles long-lived OAuth refresh responses and keeps bounded diagnostics. New successful turns clear superseded failure notifications while retaining current failures through reload.
- Agent guidance clarifies saved-plan access, verification and supervised server cleanup. Status animation retains its appearance with one accessible label.

## [1.2.21] - 2026-09-30

- Local execution deadlines now account for host event-loop stalls while retaining wall-clock caps. Finished tools return after durable publication without waiting for private-view cleanup, and diagnostics distinguish tool execution, publication, cleanup and host stalls.
- Confined macOS commands can stop the detached child process groups they started. An idle-process watchdog cleans up stuck commands, and cancelled executions record that their private edits were discarded.
- Managed tasks that stop between tool steps now settle with recoverable output instead of waiting for their full deadline. Finished task history defaults to 14 days, with uncollected results retained while their conversation still has active or recent work.
- Enable automatic provider recovery and managed continuation on the verified OpenCode 1.18.33 companion. Advisory recovery hooks tolerate temporary host transport failures while preserving host rejections and guarded sessions, and unchanged recovery records poll less often.
- Desktop startup registers a missing background runtime service before waiting for it. Hidden and minimized windows pause animations and visibility-dependent work, and database maintenance resolves the active companion or standard OpenCode database.
- Agent language servers default to off unless explicitly enabled, avoiding repeated cold starts for confined edits. A live, idle OpenCode process must fail three consecutive health probes before it is restarted.
- Managed task cards place pending dispatches in their expected wave and show model details for model recovery rather than ordinary same-model deadline resumes. Plan implementation prompts allow independent phases to run together with bounded specialist assignments.

## [1.2.20] - 2026-09-29

- Orchestrator no longer sees Oh My OpenCode Slim's background-job tools (`task_status`, `task_reply` and the rest). They work only for Slim's own jobs, which DevRyan never creates, so it now delegates and follows up only through DevRyan's managed tasks.
- Orchestrator starts Librarian beside Explorer whenever a task depends on current external or version-specific facts, including single-area tasks, and answers stable, general programming questions without a web lookup.
- Agent routing evaluations now allow at most one same-owner review follow-up and require every implementing specialist to complete its own edit, so a retry after a child worked in the wrong project no longer passes. New cases cover a direct typo fix (no specialist) and real Plan mode followed by "implement plan" (Fixer keeps ownership), and the documentation case checks the documented default value. Routing docs now describe the narrower direct-edit rule.
- `read`, `glob`, `grep` and `skill` no longer wait behind other sessions in the same project. Each call's result was held until three bookkeeping steps finished one after another, all queued behind every session's work in that project; with about seven sessions on one project these tools took a median of 21–35 seconds. A read-only call now waits only for the one ledger commit that protects Revert and cancellation (`DEVRYAN_DIRECT_LEDGER_ONLY=0` restores the previous bookkeeping). The diagnostic journal now records a `direct_finish` timing summary for slow calls, which separates tool run time, queue waiting and commits.

## [1.2.19] - 2026-09-29

- Orchestrator delegates implementation to specialists again. After Explorer discovery, every bug fix and non-design code change goes to Fixer, every visual change (including fully specified tweaks and approved plans) goes to Designer, and current external documentation goes to Librarian, alongside Explorer when a task depends on it. Orchestrator edits directly only mechanical typo, comment or wording fixes. Plan mode dispatches Explorer and Librarian, and plan approval keeps specialist ownership.
- Update Oh My OpenCode Slim to 2.2.25. It brings a sturdier `apply_patch`, web-fetch security fixes and fewer injected reminders; DevRyan's agent prompts and the disabled foreground fallback are unchanged.
- Agent routing evaluations now expect Fixer and Designer for natural bug-fix and visual requests, add a Librarian documentation case, and accept one Explorer per subsystem for broad discovery and same-owner review remediation for unprompted cases. Orchestrator briefs now name files by absolute workspace path.
- The Git sparkles button (commit message) and PR Generate now use DeepSeek V4.1 Flash on OpenCode Zen at low reasoning effort instead of rotating free Zen models. Those free models kept timing out, so the button waited about 45 seconds and then fell back to a generic local draft. In live checks, commit drafts took 5–8 seconds and a small PR description about 15 seconds. The model is paid, so an OpenCode Zen API key with credit is required. If it fails, commit generation still produces a local draft whose warning names the reason, and PR generation still falls back to the Builder model.
- Claude (`anthropic/*`) requests now run in the requesting session's project. Previously they ran in the project OpenCode was launched from, so concurrent projects shared one Claude transcript store and the model could be told another project's working directory. A request whose session directory cannot be verified is refused instead of running elsewhere.
- Skills called by their folder name (for example `accessibility` or `1health-vitest`) now load the registered skill (`Accessibility`, `1Health Vitest`) on the first try instead of failing and being retried. The skill name matcher never received the skill list, because it expected a newer OpenCode client method than the one plugins get. Unknown skill names now fail with a list that pairs each folder name with its skill name.

## [1.2.18] - 2026-09-28

- Electron recovers a stale background runtime owner after a reboot or PID reuse while preserving live-owner protection.
- Settings groups session defaults and agent runtime controls under Agents, refreshes navigation and field layouts, and improves passkey, retention, behavior, and user management screens.
- Bots show Docker and catalog availability directly instead of waiting indefinitely. Retry refreshes Docker capability state, and the macOS app can open Docker Desktop on request.
- Bot catalog and event handling recover more reliably after disconnects, preserve loaded entries, and present clearer status in the sidebar and gallery.
- Update the managed OpenCode companion to 2.1.2 on OpenCode 1.18.33, with matching SDK and QA pins. Duplicate-output profiles await requalification; automatic provider recovery remains disabled for this unqualified runtime version.
- Refresh Appearance settings and previews, and make Bot catalog import an explicit owner action while Supabase is disconnected.
- Update Agent Browser control and recording support, including the packaged FFmpeg assets and browser inspection checks.

## [1.2.17] - 2026-09-27

- Managed child Stop and handoff now retain recoverable output through transient status or transcript failures, fence cancelled attempts before submission, and avoid aborting a newer user turn after an authentication failure.
- Agent Runtime settings report the desired and applied language-server state separately, preserve pending saves across reloads, and only clear restart notices after managed runtime readiness confirms the setting.
- Bot and agent catalog views recover from connection changes without losing loaded entries. Provider catalog refreshes have bounded, shared reads and reject late results after shutdown.
- Compaction anchors preserve incomplete task scope, and the updated Electron and QA fixtures exercise runtime settings, managed cancellation, and ledger preparation with clearer evidence boundaries.
- Stopping a session now records where the abort came from, settles stopped turns and managed children without automatic continuation, and keeps pending questions available after a turn ends.
- Managed OpenCode crashes now leave diagnostic evidence and reconcile sessions that the restarted runtime reports idle. Session archive and unarchive operations retry temporary restart failures.
- Provider sign-in failures surface promptly. Confined Claude workers receive the current access token while refresh credentials stay with the host.
- Confined execution keeps a session-scoped temporary directory and allows ignored output folders to write through on macOS while preserving read-only dependency inputs.
- Orchestrator starts unfamiliar task discovery with Explorer, with direct handling for scoped work and follow-ups.

## [1.2.16] - 2026-09-27

- Settings now groups usage with each provider, with a separate usage view for accounts that cannot manage providers. MCP, plugin, skill, and provider settings share clearer navigation and empty states.
- Electron waits through cold runtime-service startup before falling back, while still surfacing other connection failures promptly.
- OpenCode routes and managed settings handle provider, session, and request failures more consistently; Git commit text and Free Zen generation received related fixes.

- Bot management now retries temporary catalog startup and connection failures, keeps loaded Bots visible during refresh failures, and reports failed catalog reads in the diagnostic journal. Hosted Bot discovery shows its progress and failures without blocking local Bots.

- Bots, their history and their encrypted files now live in a local Bot catalog on this computer (PostgreSQL plus a loopback-only REST view, shipped as two new signed runtime images). The workstation owner keeps Bot access while Supabase is off, unreachable or revoked; shared users still need current Supabase authorization. Bot storage is backed up daily and before every update, restore or import, and Bot Settings adds Restore, Start Empty, Resume Bots and a one-time, owner-confirmed import of hosted Bots that keeps the Bots already on this computer.

- Managed Remote works with Supabase Off through a private, expiring owner link. The link grants the authenticated local owner access on the managed tunnel, can be renewed from tunnel settings, and is revoked with its session when the tunnel or owner state changes. Bot-only sharing continues to require its existing authorization.
- Managed plugins: upgrade Oh My OpenCode Slim from 2.2.18 to 2.2.24. Slim's `apply_patch` pre-check no longer rejects patches whose context lines differ from the file only by leading indentation ("apply_patch verification failed: Failed to find expected lines"). OpenCode already accepted these patches, and agents no longer need to re-read and retry. Genuinely missing context is still rejected. The real-package upgrade checker covers both cases.
- DevRyan-managed OpenCode runtimes now disable Oh My OpenCode Slim's foreground model fallback in the generated runtime config. When a model chain was configured, that fallback could move a parent session's task waiter to the background and abort the child outside DevRyan's orchestration. Your own Slim config file is unchanged.
- Confined macOS executions can host their own short-lived Unix sockets for browser automation while keeping host sockets denied. Project dependency caches use a writable execution overlay, and stale private socket directories are cleaned after crashes.
- Plan and turn completion wait for active managed children. Open todos defer completion only for agents that the runtime automatically continues, so other agents can finish with blocked items.
- The bundled browser skill guides agents to an already running local preview and stores screenshots inside the workspace.

## [1.2.15] - 2026-09-26

- Fixed "DevRyan could not connect to OpenCode" at launch for profiles where open-cursor's installer had symlinked `plugin/cursor-acp.js`, which is its default. The legacy-plugin migration now retires that symlink without touching the installed package. A copy it cannot retire safely no longer blocks OpenCode: DevRyan starts, warns, and offers **Retire Plugin**, which keeps a backup.
- When OpenCode cannot start, the startup screen names the server's reason, and **Retry** also reruns workspace sync, so a recovered runtime no longer stays behind a stale error. Deterministic profile-provisioning failures are no longer retried.

- Managed Cursor profiles retire the known legacy standalone `cursor-acp.js` plugin at startup, preserving verified backups and reporting conflicts for modified or unsafe files. The maintained Cursor adapter remains available.
- Orchestrator handles bounded implementation and visual changes directly when specialist work adds no clear value. Explorer uses a focused navigation brief and stops after two unsuccessful search rounds; specialist requests and Plan restrictions remain authoritative.
- Execution diagnostics record bounded tool origin, execution tier and fallback reason so native reads and confined calls can be distinguished without changing admission decisions.
- Chat message headers and comparison rendering preserve the intended presentation during thinking and result transitions.
- Expanded deterministic and packaged verification for profile migration, native tool routing, agent evaluation and mounted chat behavior. The simple-task latency pilot was inconclusive because specialist providers rejected some runs; no speedup claim is made.
- Updated package and desktop metadata to 1.2.15. The release workflow verifies hosted migration history and the Production Bots schema marker before publication.

## [1.2.14] - 2026-09-25

- Fixed the launch freeze and first-tool-call stalls in projects with large gitignored folders: gitignored directories without tracked files are now read-only dependency inputs and are never copied into the confined execution ledger, which also became much faster on large projects.
- Added companion 2.1.0 (direct receipts for built-in read, glob and grep, owning-plugin-only tool workers, shared TypeScript language server, 404 for unknown OpenCode routes) and qualified duplicate outputs for four xAI/OpenAI routes (about 26-29% less primary-request input).
- Fixed session-change receipt conflicts, hidden-model reset after about 20 models, agent-name validation for managed delegation, and the bundled Open Cursor plugin replacing OpenCode's own tools; the model picker now groups models by provider.

## [1.2.12] - 2026-09-24

- Added companion 2.0.0, versioned on its own: built-in read, glob and grep run natively, tool workers start lighter, and DevRyan falls back to plain OpenCode instead of blocking prompts when the companion is unavailable (Revert can adopt such conversations).
- Claude via Meridian runs from the real project directory, confined processes resolve host names again, duplicate outputs were requalified for the OpenAI route, and QA profiles isolate HOME, Meridian and Claude state.

## [1.2.11] - 2026-09-24

- Managed runtime: remove the bundled Context Mode integration and its worker stack, simplify prompt tool routing, and update agent guidance and QA fixtures for native tools.
- Orchestration and recovery: improve specialist review and prompt budgets, provider tool discovery, session admission, reconnect reconciliation, and tool activity reporting.
- Desktop and Bots: add an administrator control for the background runtime service, strengthen service startup and ownership recovery, and update the OpenCode companion to `1.18.31-devryan.13`.
- Security and diagnostics: scan raw configuration layers for credential exposure, tighten tool input and document reading, and improve diagnostic sanitization and journal coverage.
- Quality: expand deterministic coverage across runtime, server, UI, Electron, and agent evaluation paths; update all package and desktop metadata to 1.2.11.
- Database: apply pending repository migrations and verify the Production Bots schema marker before release publication.

## [1.2.10] - 2026-09-23

- Recovery and orchestration: improve provider failure handling, collection of completed sub-agent results, runtime restart reconciliation, and execution admission diagnostics.
- Chat and context: anchor native compaction summaries to the active objective, render compaction turns clearly, and preserve authoritative activity across reconnects.
- Concurrent Revert and runtime durability: store immutable captured objects safely, recover interrupted mutations, strengthen host ownership, and update the bundled OpenCode companion to `1.18.31-devryan.12`, and build the macOS spawn adapter for arm64e system tools.
- Web and desktop: bound event-stream work, improve Git and worktree discovery, refine Supabase connection and Bot-schema reporting, and harden packaged runtime lifecycle checks.
- Quality and release: expand deterministic coverage across these paths and update DevRyan package and desktop metadata to 1.2.10.
- macOS releases now ship Apple silicon (arm64) only. Intel Macs no longer receive desktop builds or updates, and the npm package no longer bundles the Intel native runtime.
- Faster releases: reuse the verified OpenCode companion build, compress handoff archives with zstd, and skip duplicate install-time web builds.
- OpenCode Zen usage tracking now connects through OpenCode Console sign-in, refreshes credentials automatically, and guides existing cookie-based connections to reconnect.

## [1.2.9] - 2026-09-21

- Sessions and runtime: add configurable automatic cleanup, improve long-session efficiency, preserve execution ownership through recovery and revert flows, and make failure states actionable across web and Electron.
- Desktop and terminal: ship the in-tree Ghostty terminal adapter, strengthen managed SSH reuse and shutdown cleanup, and keep packaged runtime behavior aligned across supported macOS architectures.
- Git and worktrees: serialize repository mutations, validate hunk operations, preserve managed branch ancestry, and harden status, push, and concurrent revert behavior.
- Settings and integrations: improve provider connection state, retention controls, MCP navigation, mobile/PWA web-package updates, and secure local session handling.
- Quality: expand deterministic coverage for execution admission, recovery, skill presentation, session lists, file editing, terminal rendering, storage policy, packaged artifacts, and runtime parity.
- Database: verify all repository migrations and the required Production Bots schema marker before release publication.
- Release: update all DevRyan package and desktop metadata to 1.2.9 and publish branded web and macOS artifacts.

## [1.2.8] - 2026-09-21

- Runtime efficiency: bound SSE and WebSocket queues by count and bytes, batch contiguous streaming deltas, enforce a protected renderer history budget, compress journal rotations asynchronously, and replace offset-based vector scans with keyset retrieval and bounded top-k ranking.
- Harness context: deduplicate repeated skill and tool payloads without changing canonical messages, persist source-aware fingerprints and execution admission, and add deterministic and optional native comparison tooling while keeping experimental policies disabled by default.
- Reliability and recovery: preserve execution ownership through lifecycle and persistence races, surface actionable session failures, strengthen primary-model recovery classification, and retain conflict-safe Concurrent Revert behavior across delayed or interrupted mutations.
- Desktop and settings: park inactive manual browser tabs with background throttling while preserving agent surfaces, make OpenCode and tunnel status failures authoritative, and tighten revocable tunnel access around supported Bot routes and local ownership.
- Quality: expand event-stream overload, history-budget, batching, browser-parking, duplicate-output, failure-notice, orchestration, QA, and performance regression coverage with retained audit evidence.
- Database: deploy and verify all repository migrations and the required Production Bots schema marker before release publication.
- Release: update all DevRyan package and desktop metadata to 1.2.8.

## [1.2.7] - 2026-09-20

- Concurrent Revert: isolate captured executions in verified private views, preserve unrelated session and file contributions through Revert/Redo, durably recover interrupted mutations, and ship the pinned companion and native supervisor artifacts for both macOS release architectures.
- Session ownership: add immutable execution ledgers, ancestry-aware publication, conflict-safe projection for text, binary, rename, permission, and descendant changes, plus deterministic runtime, route, UI, and artifact-integrity coverage.
- Settings: render navigation, Home, Back, and compact content loading states synchronously while lazily loading feature sections and managed/full data boundaries across web and Electron.
- Supabase connection and tunnels: preserve authoritative connection failures in Settings, support secure local-owner enrollment, and add revocable, expiring Bot-only tunnel grants that fail closed around host capabilities and non-Bot routes.
- Cache efficiency: add provenance-aware usage observation and retained-journal reporting, bounded final-wire QA and serializer fixtures, and default-off experiment scaffolding without changing inference policy.
- Production Bot readiness: validate the existing Bot schema, RLS, SQL suites, repository consumers, encrypted files, private access, backup/restore, and ARM64 container path against disposable PostgreSQL/PostgREST and Supabase environments; retain local backend rollout as a separate future change.
- Release: build, verify, and stage architecture-specific Revert runtimes for both Electron and the published web package, and update all DevRyan package and desktop metadata to 1.2.7.

## [1.2.6] - 2026-09-19

- Managed orchestration: accept finite implementation-deadline renewals without treating them as task identity changes, preserve the latest deadline across stale events and snapshots, and allow renewed Designer and Fixer attempts to settle without remounting.
- Provider recovery: classify Grok personal-team spending-limit failures as usage exhaustion so managed backup recovery can proceed.
- Recovery bridge: retry one failed read-only scope transport or body read while keeping host rejections and mutating requests single-attempt and fail-closed.
- Chat: identify primary-recovery bridge transport failures as retryable local runtime errors instead of attributing them to the model provider.
- Parent recovery: collect a completed, user-recovered child after a proven parent transport failure, with durable admission fencing and an explicit manual fallback when automatic collection is unsafe.
- Session changes: single-flight summary reconciliation through bounded read pools, suppress unchanged invalid-history loops, and cancel abandoned reads without weakening mutation or revision guarantees.
- Runtime reliability: add bounded Electron memory/work diagnostics and crash-memory verification while keeping runtime-service startup ownership explicit.
- Desktop recovery: automatically reload an unexpectedly exited renderer once, bound repeated recovery attempts behind a native prompt, and keep View → Reload Window available without renderer IPC.
- Production Bot memory: include the versioned automatic-recovery migration for compatible failed and legacy extraction jobs.
- Quality: add deterministic orchestration-store, mounted UI, retry-policy, scheduler, and packaged recovery-plugin coverage for the renewed recovery paths.
- Database: deploy and verify all repository migrations and the required Production Bots schema marker before release publication.
- Release: update all DevRyan package and desktop metadata to 1.2.6.

## [1.2.5] - 2026-09-14

- OpenCode: update the managed host runtime, SDK, packaged plugin, provider-recovery compatibility, and QA target to 1.18.31 while retaining the independently pinned Production Bot runtime image.
- Managed orchestration: revalidate backup model configuration before recovery, bound unknown availability deferrals, and preserve deterministic retry and cancellation ownership.
- Cursor SDK: settle nested and unfinished tool projections conservatively, preserve partial output, and prevent late task events from reopening terminal tool states.
- Agent evaluation: accept consistent native exit metadata and runner-owned fixture directory prefixes while continuing to fail closed on missing or conflicting evidence.
- Quality: retain deterministic and isolated live coverage across OpenAI, xAI, Composer, and Fable Builder and Orchestrator paths, including recovery races and cleanup evidence.
- Database: verify all repository migrations and the required Production Bots schema marker before release publication.
- Release: update all DevRyan package and desktop metadata to 1.2.5.

## [1.2.4] - 2026-09-14

- Managed orchestration: surface first-attempt provider authentication failures as actionable Model Recovery, including failures restored from snapshots or reloads.
- Recovery safety: preserve terminal authentication failures and recovery controls when stale startup activity arrives afterward.
- Managed continuations: preserve the complete delegated assignment across recovery, model switches, turn-budget prompts, and retained project-history retrieval.
- Task reliability: renew active Fixer and Designer deadlines only from durable transcript progress, while fencing stale timers, shutdown, and persistence races.
- Question handling: remove confirmed replies immediately and prevent delayed bootstrap or reconnect snapshots from resurrecting answered questions.
- Cursor SDK: include a non-reversible credential identity in Agent cache keys so credential changes cannot reuse stale authenticated agents.
- Context retrieval: label shared search results as project-index context and explicitly prevent treating retrieved history as the current assignment.
- Quality: add deterministic store and mounted UI coverage for authentication recovery and retry acknowledgment.
- Release: update all DevRyan package and desktop metadata to 1.2.4.

## [1.2.3] - 2026-09-12

- Supabase connection: parse reconnect requests at the system route boundary, preserve the accepted connection state across overlapping status polls, and surface actionable server errors in Settings.
- Claude runtime: upgrade the managed Claude Code candidate to `2.1.251` for Claude Fable 5.1 compatibility while preserving the historical control tuple and explicit user overrides.
- Quality: add deterministic reconnect authorization, managed-runtime upgrade, stale-install repair, and compatibility-selection coverage.
- Database: deploy and verify all repository migrations and the required Production Bots schema marker before release publication.
- Release: update all DevRyan package and desktop metadata to 1.2.3.

## [1.2.2] - 2026-09-11

- Supabase connection: add a host-scoped administrator control for secure disconnect and reconnect, preserve local projects and preferences while offline, coordinate idle Electron/runtime restarts, expose bounded local traffic estimates, and reduce idle Telegram, principal, session, and Bot polling traffic.
- Harness configuration: replace stale project copies of standard roles with the maintained packaged definitions, preserve project-owned overrides and model choices, and record resolved runtime, role, catalog, and plugin-load fingerprints for diagnosis.
- Managed orchestration: add durable root-scoped wait-any collection, bounded dispatch briefs, compact result headers, authoritative required-check observation, and task/project context checkpoints with explicit retrieval and recovery contracts.
- Continuation safety: retain real-user objective identity, monotonic progress and recovery accounting, require current native TODO evidence for Builder continuation, and bound repeated deterministic input failures without replaying uncertain writes.
- Provider recovery and UI: strengthen shared failure classification, scheduled-recovery state, retry ownership, and managed-task presentation while keeping unresolved or ambiguous outcomes manual.
- Diagnostics and evaluation: add bounded sanitized trace export, retention and timing metadata, a deterministic 30-case golden catalog, paired evaluation support, and stricter admission/reporting for inconclusive measurements.
- Quality: expand orchestration, harness, web, UI, evaluation, performance-protocol, and responsive QA coverage; optional retrieval, wait-any, compact-result, and context-projection policies remain disabled pending complete native promotion gates.
- Database: deploy and verify all repository migrations and the required Production Bots schema marker before release publication.
- Release: update all DevRyan package and desktop metadata to 1.2.2.

## [1.2.1] - 2026-09-10

- Session changes: reconcile delayed and interrupted capture evidence, retain stronger exact receipts and native Cursor task diffs, and keep incomplete or conflicting changes unavailable for Undo while recoverable states remain retryable.
- Internal groundwork: add an unexported concurrent-revert mutation engine and disposable tests. Production Revert, Undo, and Redo retain their existing contracts; private execution isolation and conversation rollback integration are not enabled.
- Provider recovery: recognize verified OpenAI and Anthropic upstream-timeout envelopes, reconcile finalized assistant errors that arrive without a session error, keep unresolved tool outcomes manual, and extend isolated runtime conformance to OpenCode 1.18.30. Automatic Claude recovery remains disabled pending production transport and tool conformance.
- Context Mode: preserve indexed failure output, separate command crashes from indexing failures, isolate explicit Node heap limits, and add deterministic recovery coverage for execute, execute-file, and batch paths.
- Orchestration: hold parent autoresume while delegated children are active, deduplicate streamed subtask dispatches, and reset resume budgets only at real work-cycle boundaries.
- Managed orchestration: preserve write-once child progress across delayed snapshots and reconcile latest and recoverable child attempts deterministically without replacing unaffected state.
- Chat: suppress duplicate assistant headers for empty managed-task rows, promote the header to the first visible assistant row, and refine session-change recovery and provider-error presentation.
- Settings and tools: keep agent catalog and override responses scoped to their originating project, preserve unchanged catalog references, and hide generic Context Mode sandbox descriptions that do not explain the active operation.
- Quality: add focused package, runtime, native Cursor, web, Electron, and visual evidence for recovery, concurrent revert, assistant-row, and context-worker behavior.
- Database: deploy and verify all repository migrations and the required Production Bots schema marker before release publication.
- Release: update all DevRyan package and desktop metadata to 1.2.1.

## [1.2.0] - 2026-09-09

- Session changes: attribute files to exact execution receipts and verified descendants, exclude independent and external writes, preserve recorded edit segments, and keep conflict-safe Undo and Redo available only when evidence is complete.
- Production Bot memory: add versioned extraction diagnostics, automatic recovery for compatible failed and legacy jobs, conversation-aware deferral, manager-facing recovery detail, and a schema-gated migration with service-role-only control functions.
- Managed plugins: upgrade Oh My OpenCode Slim to 2.2.18, Open Cursor to 2.5.8, and GPT Image Generation to 0.1.12 while preserving user-owned models, prompts, permissions, MCP choices, and rollback compatibility.
- Image generation: default managed host and Bot image requests to GPT-6 Astra with medium reasoning through an exact-source, atomic compatibility patch.
- Runtime reliability: harden Context Mode worker liveness, timeouts, diagnostics, and recovery; retain reviewed Meridian compatibility; and improve tool-state placeholders, Bot questions, notifications, summarization, and Git-generated text handling.
- Quality: expand deterministic package, migration, receipt-attribution, plugin-upgrade, Context Mode, and responsive web/Electron visual coverage with retained audit evidence.
- Database: deploy and verify migration `20260908182901` and the matching Production Bots schema marker before release publication.
- Release: update all DevRyan package and desktop metadata to 1.2.0.

## [1.1.16] - 2026-09-08

- Production Bots: simplify the catalog and conversation surfaces, add cached and validated custom avatars, consolidate computer status and controls, and keep catalog visibility and navigation authoritative across roles and lifecycle states.
- Bot runtime: harden admission, event replay, channel delivery, provider errors, and warm-runtime lease recovery while preserving scoped state and explicit terminal outcomes.
- Plans: stream actionable plan content progressively across Grok and Meridian, preserve plan identity through partial output, cancellation, reload, and continuation, and keep implementation controls tied to complete revisions.
- Session changes: split Git capture, snapshots, and durable storage into focused modules; preserve turn-scoped change summaries and diffs; and bound work for large repositories and histories.
- Provider QA: add deterministic Claude quota and cancellation fixtures, Meridian prefix and continuity coverage, native pointer verification, and expanded responsive Production Bot visual evidence.
- Database: deploy and verify all repository migrations and the required Production Bots schema marker before release publication.
- Release: update all DevRyan package and desktop metadata to 1.1.16.

## [1.1.15] - 2026-09-07

- Chat: preserve Markdown when copying messages, keep question context visible, narrow prompt-history subscriptions, and bound large tool-diff rendering with downloadable full patches.
- Session changes: keep incomplete, failed, loading, and undone summaries actionable after a session tree becomes idle, including a scoped Retry path for failed reads.
- Desktop and server: extract Electron settings, menus, notifications, harness-skill discovery, and HTTP compression into focused modules while preserving web/Electron contracts.
- Release pipeline: compile web assets once, overlap architecture-specific native preparation with Bot image builds, verify commit-bound artifact handoffs, and package installable web releases with their private runtime closure.
- Repository quality: strengthen scoped validation, documentation reference checks, release workflow tests, runtime/performance guidance, and retained visual/audit evidence.
- Dependencies and CI: align workspace dependency ownership and compatible package versions, keep established pins intact, and move applicable pull-request and macOS jobs to the supported Node runtime.
- Database: deploy and verify all repository migrations and the required Production Bots schema marker before release publication.
- Release: update all DevRyan package and desktop metadata to 1.1.15.

## [1.1.14] - 2026-09-07

- Managed orchestration: resolve dispatch cards to the latest same-child recovery attempt after earlier attempts are pruned, keeping current status, model, navigation, and retry controls authoritative across reloads; refine packaged guidance for small reversible frontend corrections discovered during verification.
- Plans: fold provider-recovery wakes into the originating human Plan revision so recovered plans persist as one complete actionable card without borrowing intent across later implementation or ordinary user turns.
- Session titles: summarize exact generated Explorer and Designer child placeholders from their task briefs, persist the result only when idle, and protect meaningful or manually renamed titles from late placeholder snapshots.
- Meridian continuity: settle complete passthrough tool boundaries through the reviewed SDK handoff path, with exact persisted-checkpoint verification for narrowly classified interrupt and max-turn exits and unchanged rejection behavior for incomplete, cancelled, or ambiguous runs.
- Model controls: replace the effort menu with one native-level thinking slider, support damped pointer detents and keyboard selection, keep Fast independent, and preserve explicit, default, queued, recovered, and historical thinking choices across provider hydration.
- Git safety: expose authoritative branch/detached/unborn and merge/rebase state, block remote actions from unsafe states, keep conflict and empty-commit decisions explicit, and make rebase continuation non-interactive without silently skipping work.
- Quality tooling: add deterministic web and Electron recovery-card acceptance, narrow-layout evidence, child-title coverage, thinking-control interaction and visual verification, Git rebase fixtures, and an isolated live Meridian continuity comparison.
- Database: deploy and verify all repository migrations and the required Production Bots schema marker before release publication.
- Release: update all DevRyan package and desktop metadata to 1.1.14.

## [1.1.13] - 2026-09-06

- Plans and drafts: restore authoritative Plan mode across delayed history, reloads, session switches, draft promotion, queued sends, and native compaction without letting maintenance turns or later approvals rewrite earlier execution policy.
- Managed orchestration: carry complete Plan instructions into automatic continuations, validate the actual parent authority with bounded history retrieval, preserve saved revisions, and keep maintenance output from creating actionable Plan cards or notifications.
- Model controls: preserve explicit agent, model, and effort choices through catalog hydration, delayed canonical parts, optimistic messages, failures, and session round trips; add an explicit Default effort choice on desktop and mobile.
- Chat presentation: persist reasoning disclosure choices, keep active empty reasoning visible without blank completed sections, improve mobile controls and session-row interactions, and preserve history anchors during pagination.
- Runtime compatibility: update the managed OpenCode runtime, SDK, packaged plugin, and provider recovery to 1.18.29; add scoped Meridian cancellation compatibility, managed Slim descriptor support, and Spark reasoning-summary compatibility.
- Performance: remove avoidable streaming-reducer and assistant-image scans, move automatic package-manager discovery off the event loop, isolate hot UI subscriptions, and keep the measured web startup graph within its existing bundle limits.
- Quality tooling: add reproducible web/Electron QA, performance protocols, source and package evidence checks, responsive visual coverage, and a reusable cleanup audit procedure.
- Database: deploy and verify all repository migrations and the required Production Bots schema marker before release publication.
- Release: update all DevRyan package and desktop metadata to 1.1.13.

## [1.1.12] - 2026-09-04

- Sessions: replace the changes footer with a full changed-files card, tree-scoped Undo controls, durable change summaries, and reliable queued send-now interruption.
- Plans and drafts: keep plan mode scoped to each draft, render implementation-plan turns without treating them as future plan sources, and preserve actionable plan revisions.
- Managed orchestration: group parallel dispatches into one card per wave, remove the sub-agent launch cap and memory-pressure hold, and clarify packaged agent deviation guidance.
- OpenCode storage: add database maintenance and Storage settings with process-liveness protection, strict path validation, and a quiet fallback when the SQLite driver is unavailable.
- Performance and diagnostics: strip diff patch bodies from live SSE traffic and add a session-pipeline profiler for tool, skill, and token usage across a session tree.
- Database: deploy and verify all repository migrations and the required Production Bots schema marker before release publication.
- Release: update all DevRyan package and desktop metadata to 1.1.12.

## [1.1.11] - 2026-09-04

- Sessions: add tree-scoped revert and redo with durable change summaries, an Undo footer, and consistent recovery across web and Electron.
- Managed orchestration: persist automatic resume plans for provider limits, add per-agent backup models, bound concurrent subagents under memory pressure, and improve continuation, task-status, and plan-deviation guidance.
- Processes and settings: add the Processes view with opt-in session attribution, automatic cleanup controls, and heavy-check slots; add a language-server switch for managed agent sessions.
- OpenCode: update the managed host runtime, SDK, packaged plugin, and verified provider-recovery compatibility to 1.18.27 while retaining the independently pinned Production Bot runtime image.
- Production Bots: refuse cross-installation runtime mutations, reduce idle sweep work, cache status reads, and lower managed OpenCode serve noise.
- Git and sessions: make generated pull-request titles and descriptions reliable, prefer derived session titles before one model upgrade, and remove automatic free-Zen rotation.
- Reliability: resolve branch previews before browser lease acquisition, interpret legacy short shell timeouts correctly, and keep the full lint/type-check contract green.
- Database: deploy and verify all repository migrations and the required Production Bots schema marker before release publication.
- Release: update all DevRyan package and desktop metadata to 1.1.11.

## [1.1.10] - 2026-09-02

- Bot startup: reuse warm runtimes between turns, bound concurrent cold starts, safely retry failures before execution, and distinguish runtime startup failures from provider errors.
- Bot memory: extract on the completed run's active runtime when available, defer to interactive conversations, repair malformed classifier responses, and report precise extraction failure reasons.
- Bot computer: preserve shared browser sessions across recovery, prevent agent-driven browser closure, and improve managed session restoration and timeout handling.
- Runtime diagnostics: show Docker memory warnings, preserve startup failure stages in Bot Audit, and support provider recovery on the pinned OpenCode 1.18.26 runtime.
- Database: add terminal failure-stage auditing and service-role-only inline memory extraction claims, advancing the required Bot schema marker to `20260903110000`; add a standalone migration workflow.
- Release: update all DevRyan package and desktop metadata to 1.1.10.

## [1.1.9] - 2026-09-02

- Production Bots: repair strict OpenCode structured memory/routine requests, expose terminal extraction diagnostics, and let Managers re-run all failed extractions sequentially.
- Bot computer: replace origin-only sign-in heuristics with privacy-masked navigation trails, sticky/decaying loop detection, handled dialogs, and a bounded popup target stack followed by screen viewing and input.
- Bot audit: aggregate successful human input once per control lease, omit heartbeat noise, log rejected gateway requests safely, align 30-day review controls, and display generalized resolution evidence.
- Retry safety: settle startup-race Stop requests as cancelled and preserve same-run retry after only settled, known-outcome read actions; add migration `20260902120000` for the matching transactional retry and audit-resolution rules.

- OpenCode: update the managed runtime, bundled SDK, packaged plugin, and Production Bots image to 1.18.26.
- Production Bots chat: add Bot-authored quick-reply questions, split tool acknowledgments from final answers, keep member drafts intact, and expose typing or “Needs you” status across channels.
- Bot reliability: recover lost pre-output reasoning sessions once, preserve queued-run wakeups, retry transient claims and terminal persistence, and periodically repair aged queues and expired leases.
- Attachments and computer: add bounded parallel uploads with HEIC conversion and image downscaling, fail blocked Shared copies visibly, simplify screen-first controls, and expose scoped Shared, workspace, or administrator container file views.
- Memory: select pinned people facts plus request-relevant context, retry optimistic extraction conflicts, isolate undecryptable rows, and let Managers re-run terminal extraction jobs.
- Retry safety: allow same-run retry only when durable evidence confirms no visible output, tool activity, or governed action, clearing stale execution identity before replay.
- Database: add service-role-only memory extraction requeue and evidence-based retry contracts, advancing the required Production Bots schema marker to `20260901230000`.
- Release: bump the DevRyan workspace, Electron, web, runtime packages, and legacy desktop metadata to 1.1.9.

## [1.1.8] - 2026-08-31

- Production Bots gained optional Telegram pairing and transport, speech settings, inline computer controls with human-control leases, editable Soul/Standing Role/Objectives, and branch previews with host-vaulted Cloudflare Access credentials.
- Reliability work covered cancellable session creation, OpenAI OAuth refresh coordination between host and Bots, provider recovery, Bot startup retries and recovery, a background runtime registered through an in-process `SMAppService` bridge, and the matching database migrations.

## [1.1.7] - 2026-08-26

- OpenCode: update the managed runtime, bundled SDK, packaged plugin, and Production Bots image to 1.18.25.
- Production Bots: give global administrators a restricted read-only computer-root browser while keeping other Managers scoped to the Bot workspace.
- Production Bots: add write-only Bot environment secrets backed by a host-encrypted vault and materialized only for newly admitted reasoning runs.
- Production Bots: add OAuth-only ChatGPT image generation with verified automatic encrypted-object publication and inline chat attachments independent of the Shared-folder copy.
- Production Bots: add a private, policy-gated Bot workspace with durable channels, queued runs, approvals, scoped browser actions, management views, and a focused Test Lab.
- Bot runtime: ship confined Docker services for scoped OpenCode execution, model-only egress, persistent reviewed-command Chromium, and disposable local retrieval with host-managed encryption and credentials.
- Bot knowledge and automation: add layered automatic memory, curated Library sources, private artifacts, structured local routines, continuous-channel access controls, and durable scheduling and recovery contracts.
- Recovery: add encrypted recovery exports, granular resumable cleanup, and full retired-Bot purge flows that preserve required audit history and shared-memory provenance.
- Database: add the service-role-only Supabase Production Bots control plane, forced RLS, immutable revision and audit protections, atomic queue and routine RPCs, and migration-gated runtime startup.
- Authentication: align managed-account password validation and hosted Auth policy synchronization with Supabase's supported six-character minimum.
- Release: publish signed multi-architecture Bot runtime images with SBOM/provenance attestations and a DevRyan-branded immutable manifest consumed by Electron release builds.
- Reliability: consolidate startup and session-state transitions, remove transient loading flashes, stabilize session titles and sidebar age updates, and strengthen Bot API failure reporting.
- Bot profiles and publishing: separate durable names, titles, summaries, and encrypted avatars from immutable revisions; add race-safe Save Draft and Publish Draft flows with structured readiness gates.
- Bot management: add live provider/model/thinking choices, ordered fallbacks, profile-first Details editing, clearer lifecycle boundaries, and shared Skills/MCP capability navigation across desktop and mobile.
- Database: migrate Bot profiles, private profile-image objects, schema readiness, and exact-version publish RPCs with optimistic concurrency and compatibility-safe activation behavior.
- Sessions: project generated titles immediately across web and Electron, persist them at provider-safe lifecycle points, and prevent delayed placeholder snapshots from erasing meaningful titles.
- Release: bump the DevRyan application and signed Production Bot runtime image set, workspace, Electron, web, runtime packages, and legacy desktop metadata to 1.1.7.

## [1.1.6] - 2026-08-20

- Chat: render completed assistant PNG, JPEG, GIF, and WebP references in one lazy responsive gallery, with secure message-scoped local-file authorization, bounded generated-file grants, and matching web/Electron parsing rules.
- Scheduling: claim due occurrences under a cross-process lock before execution, advance one-time and recurring schedules atomically, and retry terminal-state persistence to prevent duplicate runs across server processes and restarts.
- Sessions: preserve canonical message ordering through out-of-order updates, improve missing-directory recovery and project naming, and keep live completion, queued input, and window-title state aligned without broad render fanout.
- Providers: share OpenCode Go quota normalization across web, verify duplicate xAI tool aliases by matching catalog schemas before disabling them, and preserve JSONC configuration comments during runtime updates.
- OpenCode: update the bundled SDK dependency and managed runtime target to 1.18.21 and the packaged Claude Code runtime to 2.1.215.
- UI: refine overlay scrollbar behavior, image and activity presentation, project selectors, provider credentials, sidebar status, and the Grok waiting state with focused regression coverage.
- Runtime parity: harden filesystem, Git, proxy keepalive, configuration, quota, and image-asset contracts across web and Electron.
- Sessions: never name a session after the prompt that started it — titles are now persisted only from a real model-generated summary, title summarization retries transient provider failures and falls back to a second free model before giving up, and the UI treats placeholder or generated titles as untitled until that summary exists.
- Startup: bound OpenCode user-plugin installs with a timeout and degrade a failed install to a warning instead of aborting boot, and surface bootstrap progress on the Electron startup splash instead of a bare logo.
- Providers: warm the xAI tool-catalog dedupe overrides on a cold start under a dedicated timeout so the first Grok prompt no longer ships the duplicated MCP tool catalog, and render provisional parts for buffered streaming deltas using durable part-type hints.
- Chat: keep the provider waiting state from overriding the normal status ladder once a turn has streamed any activity, and detect plan-card sentinels that models emit with backticks or internal spaces so structured plans still render as plan cards.
- Release: bump DevRyan workspace, Electron, web, shared runtimes, and legacy desktop metadata to 1.1.6.

## [1.1.5] - 2026-08-19

- Sessions: add adaptive first-page history loading, stale-while-revalidate snapshots, bounded intent prefetch, focused session subscriptions, and opt-in first-visible performance metrics across web and Electron.
- Chat: throttle only visible streaming Markdown projections, preserve canonical transcript state, pause presentation animations while hidden or reduced-motion, and reduce status, skeleton, and sidebar render work.
- Orchestration: classify structured provider usage limits, coalesce matching status reads, and expose paged references for large managed-task results with scoped, parity-tested web contracts.
- Desktop: warn on quit only for active tunnels, running work, or future pending schedules; fail closed when background risk cannot be verified; and keep Electron and legacy Tauri behavior aligned.
- Performance: add a deterministic Electron resource benchmark with loopback streaming fixtures, Chromium traces, memory sampling, and baseline acceptance gates.
- Release: bump DevRyan workspace, Electron, web, runtime packages, and legacy desktop metadata to 1.1.5.

## [1.1.4] - 2026-08-18

- Harness: enforce four-minute shell defaults with a one-hour ceiling, persist privacy-bounded exact-call deadlines, and reconcile overdue commands safely across web and Electron without replaying them.
- Orchestration: resolve managed-dispatch assistant and parent messages directly by ID so Oracle and Fixer launches remain reliable in long turns while preserving fail-closed policy checks.
- Bug reports: classify confirmed browser-target, web-fetch 404, and discovery-buffer outcomes as expected, with a forensic-preserving Supabase backfill.

- OpenCode: update the bundled SDK dependency and managed runtime target to 1.18.18 across web, UI, and the workspace lockfile.
- UI: remove the Work status control and its live-operations context panel.
- Orchestration: add bounded same-child recovery for terminal provider transport failures, preserve resumable timed-out work, and expose explicit recovery actions consistently across web and Electron.
- Configuration: add a shared, revisioned apply coordinator for agents, providers, commands, skills, MCP, behavior, and runtime settings, with authoritative idle checks, retryable failures, administrator-authorized force apply, and web parity.
- Quota: unify z.ai, Kimi, Codex, xAI, and DeepSeek adapters across web; add xAI OAuth refresh and DeepSeek balance reporting; and improve value-only usage presentation.
- Worktrees: run effective Git `post-checkout` hooks during new worktree bootstrap with bounded output, durable receipts, explicit retry behavior, and cross-runtime Git support.
- Skills: harden ClawdHub archive installation with bounded streaming, metadata preflight, staged extraction, transactional replacement, stable rejection codes, and shared web enforcement.
- Chat: add selection-to-composer Markdown handling, stabilize tool-output scrolling and terminal transcript rendering, and improve duration/status timing without broad render fanout.
- UI: add a focused Work panel and status control, refine settings and provider navigation, and preserve configuration-apply state through managed runtime transitions.
- Runtime: introduce `@openchamber/shared-runtime`, update `adm-zip` to 0.6.0, and keep web and Electron contracts aligned.
- Release: bump DevRyan workspace, Electron, web, shared runtime, and legacy desktop metadata to 1.1.4.

## [1.1.3] - 2026-08-11

- Bug reports: add managed-user submissions, administrator review and status controls, sanitized error-log views, service-only Supabase storage, and database policy coverage.
- Shared hosting: project content-free session, tool, and managed-task failures into the administrator activity feed with bounded context and diagnostic sanitization.
- Analytics: retain bounded, sanitized copied text for administrator-only user analytics with preview and on-demand detail views.
- Diagnostics: harden journal export and sanitization behavior across web and Electron runtimes; classify managed runtime failures by impact and failure class; correlate recovery outcomes; and retain administrator clear controls.
- Managed Remote: use direct Supabase-backed account login instead of tunnel bootstrap tokens, and expose clearer readiness and account-configuration states.
- Sessions: preserve exact JSON request bodies through the OpenCode proxy, mark transient session creation and prompt transport failures as retryable, restore submitted attachments safely after failures, and present pending questions directly in the composer.
- Settings: add Bug Reports navigation and permissions, refine managed settings access, improve authentication recovery and tunnel status presentation, and add searchable hierarchical Skills navigation.
- Agents: refine packaged designer, fixer, and orchestrator guidance, including deterministic design-task routing and tool-recovery coverage.
- OpenCode: update the bundled SDK dependency and managed runtime target through 1.18.16 across web, UI, and the workspace lockfile.
- Release: bump DevRyan workspace, Electron, web, and legacy desktop metadata to 1.1.3.

## [1.1.2] - 2026-08-05

- Shared hosting: allow capability-gated Browser runtime mutations for authenticated users while keeping host Browser configuration restricted to administrators.
- Analytics: show the newest activity day first in the scrollable ribbon while preserving chronological chart ordering.
- OpenCode: update the bundled SDK dependency and managed runtime target to 1.18.14 across web, UI, and the workspace lockfile.
- Release: bump DevRyan workspace, Electron, web, and legacy desktop metadata to 1.1.2.

## [1.1.1] - 2026-08-05

- OpenCode: update the bundled SDK dependency and managed runtime target to 1.18.13 across web, UI, and the workspace lockfile.
- OpenCode: update the bundled SDK dependency and managed runtime target to 1.18.12 across web, UI, and the workspace lockfile.
- Shared hosting: let administrators reassign managed GitHub accounts safely, with database migration coverage and authenticated runtime enforcement.
- Shared hosting: add a Supabase-backed multi-user control plane with opaque app sessions, role and user policies, managed project and branch assignments, session ownership, live revocation, and administrator user management.
- Security: enforce CSRF protection, host-path opacity, owner-filtered HTTP/SSE/WebSocket/terminal access, encrypted token storage, scoped notifications and previews, and content-safe actor audit records across managed hosts.
- Desktop browser: move Electron browsing into native managed surfaces that preserve one live page between inline, pop-out, and parked states, with navigation, DevTools, element inspection, and agent cursor support.
- Git and GitHub: scope credentials, accounts, repositories, remotes, branches, worktrees, and mutations to the active managed assignment while preserving unrestricted local-admin behavior.
- UI and reliability: harden browser storage access, authentication bootstrap, settings navigation, lazy view loading, session chrome, and streamed reasoning presentation across web and Electron.
- OpenCode: update the bundled SDK dependency and managed runtime target to 1.18.11 across web, UI, and the workspace lockfile.

## [1.1.0] - 2026-07-29

- Harness: add durable worktree operation receipts, diagnostic journals, lifecycle correlation, and optional turn-evidence capture across web and Electron.
- Worktrees: make creation resumable and idempotent, expose bootstrap progress and failure recovery, and support source-repository selection with safer cross-runtime Git behavior.
- Agents: bundle DevRyan-managed Superpowers integration, tighten managed plugin policy, and preserve agent and skill behavior across packaged runtimes.
- Reliability: classify transient provider transport failures for bounded recovery while keeping authentication, model, certificate, cancellation, and user-action failures explicit.
- UI: add turn-evidence controls and transcript access, improve plugin and settings presentation, and surface updater repository diagnostics.
- Release: point Electron updates at `1H-Team/DevRyan`, include the harness runtime in validation and packaging, and require DevRyan-branded public assets.

## [1.0.12] - 2026-07-26

- Orchestration: recover provider-limited managed subtasks even when the original parent tool wait detaches, using durable retry lineage and a restart-safe one-shot parent continuation.
- Orchestration: continue a managed subtask once in the same child after a terminal model timeout, with idempotent cross-runtime delivery and restart-safe bounded recovery.
- Chat: keep recovered child activity, model recovery controls, and primary-session state synchronized through retry-in-place completion without duplicate wakes or stale working indicators.
- Runtime parity: expose provider-recovery continuations across web/Electron bridges, with packaged-agent guidance and focused scheduler, plugin, store, sync, and sidebar regression coverage.

## [1.0.11] - 2026-07-20

- Sessions: add mobile swipe actions for pinning and archiving, and stabilize sidebar indicator and row layout.
- Context usage: show every related subagent session and use title-cased section headings in the token details window.
- Orchestration: require manual model recovery for provider usage, session, quota, and rate-limit failures, while preserving canonical child sessions and explicit retry-in-place selections across web.
- Reliability: keep managed tasks active through transient runtime port transitions and retry restart reconciliation under the original lease and deadline.
- Sessions: align managed-task, plan, and sidebar lifecycle indicators so user-recoverable failures remain visible and settled plans clear consistently.
- OpenCode: update the bundled SDK dependency and managed runtime target to 1.18.4 across web, UI, and the workspace lockfile.

## [1.0.10] - 2026-07-15

- Sessions: harden deletion cleanup, reconnect recovery, sidebar hydration, optimistic reconciliation, and queued-message delivery across web runtimes.
- Orchestration: strengthen managed task launch ownership, lease recovery, pending-start cleanup, and result payload projection.
- OpenCode: deduplicate managed runtime plugin registration, preserve legacy plugin discovery, and bound stalled OpenAI response-header retries.

## [1.0.9] - 2026-07-13

- Sessions: show the active session's net diff summary in the header.
- OpenCode: update the bundled SDK dependency and managed runtime target to 1.17.19 across web, UI, and the workspace lockfile.

## [1.0.8] - 2026-07-11

- Sync: stop deterministic unavailable-model retry loops after the first provider model-resolution failure, surface the error once, and keep transient provider retries such as rate limits on the normal OpenCode path.
- Docs: add reliability audit and stabilization planning notes for the next DevRyan hardening pass.
- Release: keep managed orchestration runtime metadata covered by version bumping and release-tag verification.
- Release: run hosted asset packaging on Node.js 22 to keep native dependency installation compatible with current GitHub runners.

## [1.0.7] - 2026-07-10

- Release: bump DevRyan workspace, Electron, web, and legacy desktop metadata to 1.0.7.
- OpenCode: update the bundled SDK dependency to 1.17.18 across web, UI, and the workspace lockfile.
- Desktop: hide desktop edge chrome action clusters while settings are open, preserving the draggable titlebar filler.

## [1.0.6] - 2026-07-07

- OpenCode: update the bundled SDK and managed runtime target to 1.17.14, launch managed servers in pure mode, and filter ambient plugins/MCP servers from the managed runtime surface.
- Quota: add OpenCode Go usage reporting, surface Codex reset credits, and keep web quota providers aligned.
- Git: add a finish-current-branch flow that can stash local changes, merge into `main`, delete the source branch, and restore the stash.
- UI: extract the header usage panel into focused components, preserve exact user prompt text rendering, refine settings/back navigation, and smooth empty sidebar group states.
- Sessions: tighten live working-state detection when a prior assistant/tool turn is still streaming behind a trailing assistant shell.

## [1.0.5] - 2026-07-05

- Providers: add GitHub Copilot as a normalized provider option, including `copilot` alias handling, auth/config lookup parity, and removal cleanup across provider storage locations.
- Git: generate commit messages directly into the commit input, preserving selected-file safety checks and optional user guidance without starting a separate chat session.
- Sessions: tighten live working-state detection around tool-call finishes, in-flight tool parts, settled plan turns, and sidebar ordering so completed sessions stop appearing active.
- UI: skip hidden models when cycling favorites, add archived-session quick delete, remove the PWA install prompt surface, and allow builder agents to ask structured questions when blocked.

## [1.0.4] - 2026-07-02

- Release: bump DevRyan workspace, Electron, web, and legacy desktop metadata to 1.0.4.
- OpenCode: update the bundled SDK dependency to 1.17.13 across web, UI, and the workspace lockfile.

## [1.0.3] - 2026-07-02

- Event stream: add a replayable global SSE endpoint and route synthetic UI events through the global hub so reconnecting clients can recover missed message updates.
- OpenCode: ignore synthetic global events in the watcher path to prevent locally published updates from triggering duplicate upstream handling.
- Chat: keep assistant status and streaming indicators attached to the latest assistant turn with renderable context instead of empty trailing assistant shells.
- Sessions: smooth sidebar collapse and archive animations with grid-track row transitions and rotating disclosure chevrons.

## [1.0.2] - 2026-07-01

- OpenCode: update the bundled SDK dependency to 1.17.12 across web, UI, and the workspace lockfile.
- Desktop: keep Electron directory and file permission requests on the OpenCode approval path while preserving native picker behavior for legacy Tauri installs.
- Chat: prevent stale completion indicators from appearing after a session starts working again, and settle stale busy/retry status only after terminal assistant turns.
- Permissions: improve auto-accept and external-directory permission handling for child sessions and resync flows with focused regression coverage.

## [1.0.1] - 2026-06-27

- OpenCode Slim: add Slim install/config helpers, managed plugin defaults, and runtime lifecycle integration so Slim-managed agents and overlays are available consistently.
- Agents: improve runtime agent overlay generation, harness preflight checks, and settings helper coverage for managed OpenCode configurations.
- Plugins: expand plugin settings state, persistence, and UI controls for installed plugin handling.
- Chat: refine retry visibility, assistant status handling, and plan lifecycle behavior with focused regression coverage.
- Model settings: strengthen model preference autosave, synchronization, hidden-model persistence, and queued-send behavior across UI state stores.

## [1.0.0] - 2026-06-27

- Release baseline: reset DevRyan versioning and release history so the current repository state is published as the new v1.0.0 starting point.
