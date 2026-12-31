# Git Module Documentation

## Purpose
This module provides Git repository operations for the web server runtime, including repository management, branch/worktree operations, status/diff queries, commit handling, direct commit-message generation, and merge/rebase workflows.

Managed callers are additionally constrained by the multi-user layer: worktree creation and commit reintegration must target a logical assigned branch, while durable chat/schedule targets use the shared branch-target resolver to reuse or create the correct checkout without switching the repository root. User-triggered worktree creation and retries require `createWorktrees`; direct branch creation and new-branch worktrees additionally require `createBranches`. Automatic assigned-branch target preparation remains available.

## Entrypoints and structure
- `packages/web/server/lib/git/`: Git module directory containing all Git-related functionality.
  - `index.js`: Public API entry point imported by `packages/web/server/index.js`.
  - `routes.js`: Express route registration for `/api/git/*` endpoints.
  - `arguments.js`: The rule for values that reach a Git command line (see [Values on a Git command line](#values-on-a-git-command-line)).
  - `project-path.js`: The rule for a path that a request names (see [Paths from a request](#paths-from-a-request)), and which part of a repository belongs to a project.
  - `project-repository.js`: The rule for the repository that Git finds in a folder of somebody with limited access.
  - `partial-clone.js`: The answer for a view whose objects a partial clone lacks.
  - `operation-state.js`: Shared per-worktree Git operation and HEAD state reader, plus remote-operation preconditions.
  - `service.js`: Core Git operations (repository, branch, worktree, commit, merge/rebase, status/diff, log).
  - `@devryan/harness-runtime/lib/git-post-checkout-hook.js`: Shared bounded post-checkout hook execution used by web/Electron.
  - `integrate.js`: Server-owned commit reintegration, temporary worktree lifecycle, conflict continuation, and the `isIntegrateTempPath` predicate that keeps those worktrees out of managed-project registration.
  - `commit-message.js`: Session-free commit-subject prompt, normalization, validation, and direct Zen utility-model generation.
  - `commit-message-context.js`: Bounded host-side status, history, and selected-file diff collection for commit-message drafts.
  - `credentials.js`: Git credentials management.
  - `identity-storage.js`: Git identity storage under `DEVRYAN_DATA_DIR` with mode-`0600` atomic writes.
  - `ssh-command.js`: `sshCommandKeyPath`, which reads the key path back out of a `core.sshCommand` value (see [Local identity profiles](#local-identity-profiles)).

## Public API

The following functions are exported and used by the web server:

### Repository Operations
- `isGitRepository(directory)`: Check if a directory is a Git repository.
- `getGlobalIdentity()`: Get global Git user.name, user.email, and core.sshCommand.
- `getCurrentIdentity(directory)`: Get local Git identity (fallback to global if not set locally).
- `hasLocalIdentity(directory)`: Check if local Git identity is configured.
- `setLocalIdentity(directory, profile)`: Set local Git identity (userName, userEmail, authType, sshKey/host); see [Local identity profiles](#local-identity-profiles).
- `getRemoteUrl(directory, remoteName)`: Get URL for a specific remote.

### Status and Diff Operations
- `getStatus(directory)`: Get comprehensive Git status including current branch, tracking, ahead/behind, file changes, diff stats, merge/rebase state.
- Status reads set `GIT_OPTIONAL_LOCKS=0`, preventing Git's optional index refresh from racing worktree population or other index writers.
- `getDiff(directory, { path, staged, contextLines })`: Get diff output for files or entire working tree.
- `getRangeDiff(directory, { base, head, path, contextLines })`: Get diff between two refs.
- `getFileDiff(directory, { path, staged })`: Get original and modified file contents for a single file (handles images as data URLs).
- `revertFile(directory, filePath)`: Revert a file to HEAD state.
- `stageFile(directory, filePath)`: Stage a file into the Git index.
- `unstageFile(directory, filePath)`: Remove a file from the Git index while preserving working tree changes.

### Branch Operations
- `getBranches(directory, { remote = 'local' })`: List local and remote-tracking branches as `{ all, current, branches }`; `remotes/<remote>/HEAD` is always excluded from `all`, and non-Git directories return an empty branch response without logging stack traces.
  - `local` (default, every routine listing) reads refs on disk only: no credentials, no askpass helper, no `ls-remote`, so it performs no network operation.
  - `live` loads Git credentials and drops remote-tracking refs that `ls-remote --heads` no longer reports, keeping known refs for any remote that cannot be probed. It never fetches.
  - `GET /api/git/branches?directory=…&remote=live` selects live mode only for exactly `remote=live`; any other or missing value is local. In the UI only the New Worktree dialog's "Fetch Branches" action requests live (`GitAPI.getGitBranches(directory, { remote: 'live' })`, `useGitStore.fetchBranches(directory, git, { remote: 'live' })`). The store applies results only from the newest request per directory, and routine reads made during a live listing join it.
- `createBranch(directory, branchName, options)`: Create and checkout a new branch.
- `checkoutBranch(directory, branchName)`: Checkout an existing branch.
- `deleteBranch(directory, branch, options)`: Delete a branch (supports force flag).
- `renameBranch(directory, oldName, newName)`: Rename a branch and preserve upstream tracking.
- `getRemotes(directory)`: Get list of configured remotes.

### Worktree Operations
- `getWorktrees(directory)`: List all git worktrees for a repository.
- `getPrimaryWorktreeRoot(directory)`: Resolve the primary worktree root for a repository or linked worktree without going through generic command execution.
- `validateWorktreeCreate(directory, input)`: Validate worktree creation parameters (mode, branchName, startRef, upstream config).
- `createWorktree(directory, input)`: Create a new worktree through the shared
  durable receipt state machine. The caller may provide `idempotencyKey`; the
  response preserves the legacy fields and adds `operationId` plus `bootstrap`.
  The resolved directory is a second single-flight key, so equivalent requests
  join one operation and conflicting requests return
  `409 WORKTREE_DIRECTORY_BUSY`.
- `getWorktreeBootstrapStatus(directory)`: Resolve the latest receipt by
  directory. A receipt-less existing workspace directory (including a legacy
  Git worktree or non-Git project) returns `not_applicable`; a missing directory
  returns 404 rather than claiming readiness.
- `getWorktreeBootstrapOperation(operationId)`,
  `listActiveWorktreeBootstrapOperations()`, and
  `retryWorktreeBootstrapOperation(operationId)`: durable reconnect/retry
  operations.
- `removeWorktree(directory, input)`: Remove a worktree (optionally delete local branch). Removal reserves the directory and fails with `409 WORKTREE_DIRECTORY_BUSY` while setup or another maintenance operation is active.
- `isLinkedWorktree(directory)`: Check if directory is a linked worktree (not primary).

### Commit and Remote Operations
- `commit(directory, message, options)`: Create a commit (supports addAll, specific files, amend, or staged-only commits).
- `pull(directory, options)`: Pull changes from remote.
- `push(directory, options)`: Push directly to the remote (auto-sets upstream if needed) with `--porcelain --no-verify`. All app-issued pushes, including managed pushes, upstream retries and remote-branch deletion, skip local pre-push hooks per command; repository/global Git configuration and terminal Git behavior are unchanged. Porcelain `!` rows are collected into `rejected[]` (stdout is kept even when Git exits non-zero); any rejected ref throws HTTP 409 `GIT_PUSH_REJECTED` with `rejected` and `pushed`, while accepted refs of a multi-ref push still land. Non-ref failures use HTTP 500 `GIT_PUSH_FAILED` with bounded, credential-scrubbed message and `details` (last ~60 lines). Generic Git failures are never inferred to be local hook failures. Remote-resolution config lookups run concurrently. Server-side hooks and branch policies remain enforced.
- Shared UI **Push** and **Commit & Push** call the direct push API without fetching, pulling/rebasing or reading synchronization status first. **Sync** and **Commit & Sync** retain fetch → pull/rebase when needed → push. Behind-branch rejections direct the user to Sync and resolve conflicts before retrying; no automatic force-push or rejected-push retry occurs. Status/history refresh after attempts, and a failed Commit & Push keeps the local commit for retry.
- `fetch(directory, options)`: Fetch changes from remote.

Managed multi-user requests take their author identity and exact GitHub token
from the authoritative request principal. Managed directories may be the real
repository root or any path inside that repository's shared OpenCode worktree
container. Pull and push use the worktree's actual checked-out branch. Fetch
uses that branch by default and may fetch another exact `origin` branch for an
Update-tab merge/rebase when the branch is assigned to the same managed project;
managed administrators may fetch any valid `origin` branch. Managed remote
operations reject alternate remotes and never fall back to the host's current
GitHub account. Branch listings and ordinary merge/rebase sources remain
presentation-filtered; cross-branch reintegration is separately target-grant
authorized before Git runs. The identity reaches Git as `GIT_AUTHOR_*` and
`GIT_COMMITTER_*`. Remote commands authenticate only with the principal's token,
which DevRyan's askpass helper gives only to `https://github.com`. The host's
credential helpers and askpass programs are switched off, so a managed user
without a connected GitHub account cannot authenticate to an HTTPS remote. Git
refuses SSH remotes for managed users, because they would authenticate with the
host's SSH agent and keys (see [Git child environment](#git-child-environment)).

### Commit Reintegration

- `POST /api/git/integrate/plan` computes the patch-unique ordered commits for a source/target pair.
- `POST /api/git/integrate/start` recomputes the plan authoritatively and cherry-picks through a server-owned temporary worktree.
- `POST /api/git/integrate/in-progress`, `/conflict-details`, `/continue`, and `/abort` resume only server-registered operations and re-check the target branch grant on every request.
- Conflict registrations are count- and TTL-bounded; a server restart safely invalidates stale browser state.

### Commit Message Generation
- `POST /api/git/commit-message/draft`: Accept `{ selectedFiles, stagedOnly, guidance?, sessionID? }`, collect authoritative Git context in the host, and return the shared workflow result `{ status, commits, message?, warnings? }`. Status and six recent subjects are loaded concurrently; history failure is disclosed without discarding readable changes. Up to 200 unique validated paths use batched tracked diffs and individual untracked-file diffs, with at most two concurrent Git reads and a 16,000-character combined patch budget. Untracked content is included only for unstaged scope, without staging files.
- `POST /api/git/commit-message`: Compatibility route that accepts bounded, pre-collected worktree context plus optional wording guidance and returns `{ message: { subject, highlights } }`.
- Both routes use `helperModelSelection` from Settings → Agents → Session Defaults (the Helper Model). The default is `opencode/deepseek-v4.1-flash` with Default reasoning (no native variant); a saved reasoning `variant` is forwarded. `zen-text.js` passes the resolved selection object to `generateTextWithSessionModel({ selection })`, which maps the exact tuple, variant and revision into native helper admission with the existing commit/PR purpose; it resolves/rechecks the effective setting within the owned scope. Tools remain empty and input/output bounded. The selected chat model is unchanged. The same Helper Model also drives always-on notification summaries through the hidden `devryan-notify` role (see `lib/notifications/DOCUMENTATION.md`).
- The compact JSON response contains a Conventional Commit subject and two to four details. Native OpenCode owns provider-specific inference options; the retained injectable standalone transport uses 220 Chat Completions / 256 Responses output-token caps for compatibility tests.
- Shared runtime policy repairs otherwise-valid overlong subjects at a word boundary. Production disables local factual fallback. After a settled configured-helper failure, only the authorized canonical active session identified by `sessionID` may supply a fallback, with that session's own reasoning variant. Builder configuration and request model hints cannot select it. Missing active selection produces an actionable error directing the user to Session Defaults or an accessible chat; revoked access retains its authorization refusal. An unsettled helper stops rotation. A changed configured revision returns `HELPER_SELECTION_CHANGED` with refresh guidance and does not authorize fallback. Missing capture/recheck authority refuses admission; unavailable settings retain a 503 classification.
- A failed helper draft attempt logs `[git] Helper draft attempt failed:` with only its agent, reason, HTTP status and bounded `native_*` refusal code.
- Both routes are read-only for managed mutation-lock purposes, while authentication, CSRF, workspace containment, and Git policy checks still apply. Sanitized phase timings and per-model attempts (model, sequence, duration, HTTP status, and failure category) are written to the diagnostic journal, and web responses expose context/model/provider/parsing durations through `Server-Timing`.
- Route registration accepts an injected direct generator for deterministic contract tests; production defaults to `generateCommitMessageDirect`.
- Subjects must match the repository Conventional Commit types, remain at or below 72 characters, and omit trailing punctuation. Highlights are inserted as commit-body bullets. The route does not stage, commit, or otherwise mutate Git state.

### Worktree Branch Name Generation
- `POST /api/git/branch-name?directory=…` accepts `{ prompt }` (a new chat's first message, capped at 4 000 characters) and returns `{ slug, source: 'helper_model', model }`. `branch-name.js` owns the prompt and `normalizeBranchSlug`, which reduces model output to a two-to-five-word lowercase kebab-case slug of at most 40 characters, or null.
- Only the configured helper model is used, through the hidden no-tools `devryan-branch` agent with a 6-second bound; a draft has no active session to fall back to. Any failure returns 502 `HELPER_MODEL_FAILED` (authorization refusals keep their status), and the UI then names the branch `DevRyan/<adjective-noun>`. The route does not touch Git state.
- The shared UI calls it when a new chat is sent with the composer's Worktree box ticked (`createWorktreeDraftForPrompt` in `packages/ui/src/lib/worktreeSessionCreator.ts`), then creates the worktree on branch `DevRyan/<slug>` in directory `<slug>`.

### Pull Request Description Generation
- `POST /api/git/pr-description` accepts the already-rendered Generate PR instructions plus base/head metadata and returns `{ title, body, source, selectionMode, model, attempts }`. The HTTP client preserves these fields; both commit endpoints also return `source`, `selectionMode` and the provider/model tuple. Configured selections use `source: helper_model`; active-model fallbacks use `source: session_model` and surface their model in a draft toast.
- The route adds bounded base/head diff context to the rendered prompt and tries the shared configured helper in a 45-second attempt. It accepts normalized title/body JSON or a usable plain-text draft.
- After actual settlement, the authorized canonical active model may use the existing isolated `devryan-pr` purpose and 60-second bound with that session's own reasoning variant. The UI sends only the active session ID; the server resolves the model and current grants. Missing active selection returns `HELPER_ACTIVE_MODEL_REQUIRED`; revoked access retains its authorization refusal; an unusable authorized fallback returns `SESSION_MODEL_FAILED`. Sanitized model attempt evidence remains available. Generation does not publish a PR.
- `removeRemote(directory, options)`: Remove a configured remote (except `origin`).
- `deleteRemoteBranch(directory, options)`: Delete a remote branch.

### Log Operations
- `getLog(directory, options)`: Get commit history with stats (supports maxCount, from, to, file filters). The default current-branch log includes both local `HEAD` and the tracked upstream tip when upstream exists, so behind/ahead histories can show both positions.
- `getCommitFiles(directory, commitHash)`: Get file changes for a specific commit.

### Merge and Rebase Operations
- `rebase(directory, options)`: Start a rebase onto a target branch.
- `abortRebase(directory)`: Abort an in-progress rebase.
- `continueRebase(directory)`: Continue a rebase after conflict resolution.
- `merge(directory, options)`: Merge a branch into current branch.
- `abortMerge(directory)`: Abort an in-progress merge.
- `continueMerge(directory)`: Continue a merge after conflict resolution.
- `getConflictDetails(directory)`: Get detailed conflict information including operation type, unmerged files, and diff.

### Stash Operations
- `listStashes(directory)`: List stash entries with ref, message, relative time, and hash.
- `countStashFiles(directory, refs)`: Batch-count changed files for stash refs with bounded concurrency.
- `stashPush(directory, options)`: Stash changes, always including untracked files, with optional message.
- `stashApply(directory, options)`: Apply a stash by ref without removing it.
- `stashPop(directory, options)`: Apply a stash by ref and drop it only after a successful apply.
- `stashDrop(directory, options)`: Drop a stash by ref.

## Internal Helpers

The following functions are internal helpers used by exported functions:
- `buildSshCommand(sshKeyPath)`: Build SSH command string for git config.
- `buildGitEnv()`: Build the Git child environment (see [Git child environment](#git-child-environment)).
- `createGit(directory)`: Create a simple-git instance whose Git children receive that environment.
- `createGlobalConfigGit()`: Create the dedicated global-config client from a
  stable existing directory; repository clients always require a non-empty
  project directory.
- `normalizeDirectoryPath(value)`: Normalize directory paths (supports ~ expansion).
- `cleanBranchName(branch)`: Remove refs/heads/ or refs/ prefixes.
- `parseWorktreeList(raw)`: Parse `git worktree list --porcelain -z` output. `listWorktreeEntries(directory)` is the one place that runs it.
- `resolveWorktreeProjectContext(directory)`: Resolve project context (projectID, primaryWorktree, worktreeRoot).
- `resolveCandidateDirectory(...)`: Generate unique worktree directory candidates.
- `resolveBranchForExistingMode(...)`: Resolve branch for existing-mode worktree creation.
- `applyUpstreamConfiguration(...)`: Set upstream tracking for new branches.
- And various other internal helpers for Git command execution and parsing.

## Response Contracts

### Status Response
- `current`: Current branch name.
- `tracking`: Upstream branch (e.g., 'origin/main').
- `ahead`: Number of commits ahead of upstream.
- `behind`: Number of commits behind upstream.
- `files`: Array of file objects with `path`, `index`, `working_dir` status codes.
- `isClean`: Boolean indicating if working tree is clean.
- `diffStats`: Object mapping file paths to `{ insertions, deletions }`.
- `mergeInProgress`: Object with `{ head, message }` if merge in progress.
- `rebaseInProgress`: Object with `{ headName, onto }` if rebase in progress.

### Worktree Create/Remove Response
- `head`: HEAD commit SHA.
- `name`: Worktree name.
- `branch`: Local branch name.
- `path`: Absolute path to worktree directory.
- `operationId`: Opaque durable bootstrap operation ID.
- `bootstrap`: Current receipt with per-stage status/timestamps/errors,
  warnings, attempt number, and tombstone state.

Synchronous stages are `prepare_remote`, `create_worktree`, and
`sync_project_metadata`. Population, post-checkout hook execution, upstream
configuration, project setup, and requested setup continue asynchronously.
Metadata/upstream failures can settle as `ready_with_warnings`; known setup
failures are `failed`; setup interrupted by process exit becomes
`needs_attention` and is rerun only after explicit Retry.

Immediately after successful population, the shared runner resolves the
effective Git hooks path. A configured global `core.hooksPath` intentionally
shadows repository-local hooks, matching Git. Missing hooks are skipped. An
existing hook requires Git 2.36+ and runs exactly once through
`git hook run --ignore-missing post-checkout -- 0000000000000000000000000000000000000000 <HEAD> 1`
with the worktree as `cwd`. Execution is time-bounded; nonzero, timeout, or
interruption failures do not let setup continue. Captured failure output is
bounded and sanitized before entering the durable version 3 receipt. Legacy
terminal receipts migrate with the new stage skipped, so upgrades never run a
historical hook retroactively.

The `populate_worktree` stage performs one bounded recovery when Git reports an
`index.lock` collision or cannot finalize a new index file. It resolves the
worktree-specific lock through Git, waits briefly, and removes the lock only
when its filesystem identity remains unchanged. A replacement lock is
preserved. When Git reports only the generic index-finalization failure and the
lock is already gone, the stage still retries once because the competing writer
may have just completed. Before replaying population, the stage checks `HEAD`,
status, and the Git index: populated worktrees are preserved rather than reset
destructively, while a fresh `--no-checkout` worktree with an empty index still
receives its initial checkout. Web/Electron use the same policy.

Terminal bootstrap receipts replay only when the idempotency key and request
fingerprint still match. Reusing that key for a changed request supersedes the
old terminal receipt and starts a fresh operation; queued or running receipts
remain conflict-protected.

Pull, merge, rebase, stash, and commit classify Git's unmerged-index and
conflict responses into stable HTTP 409 results with conflict files where Git
can provide them. Filesystem writes and deletes share the same per-directory
mutation lock as Git operations so API-driven edits cannot race a merge.

### Primary Worktree Root Response
- Route: `GET /api/git/worktree-root?directory=<path>`
- Response: `{ "root": "<absolute primary worktree path>" }`

### Log Response
- `all`: Array of commit objects with hash, date, message, author info, stats, and sync metadata when available. For the default current-branch log with an upstream, this includes commits reachable from either local `HEAD` or the upstream tip.
- `latest`: Latest commit object or null.
- `total`: Total number of commits.
- `hasUpstream`: Whether the default log was computed against a tracked upstream.
- Commit sync metadata on default branch logs:
  - `syncStatus`: Whether the commit is present on the tracked upstream (`remote`) or only local (`local`).
  - `isHead`: Whether the commit is local `HEAD`.
  - `isRemoteHead`: Whether the commit is the tracked upstream tip.
  - `isSyncPoint`: Whether the commit is the merge-base between local `HEAD` and the tracked upstream.

## Notes for Contributors

### Adding a New Git Operation
1. Add the function to `packages/web/server/lib/git/service.js`.
2. Export the function if it's part of the public API.
3. Use `createGit(directory)` to get a simple-git instance with the correct environment.
4. Use `runGitCommand(cwd, args)` for direct git command execution with better error handling.
5. Use `runGitCommandOrThrow(cwd, args, fallbackMessage)` for commands that must succeed.
6. Return consistent error messages; use `parseGitErrorText(error)` to extract meaningful git errors.
7. Pass every value that comes from outside through `arguments.js`, and every path through `project-path.js` (see below).
8. Update this file with the new function in the appropriate API section.

### Values on a Git command line

A revision, branch, remote, tag, stash or remote URL from a request, the
repository's configuration or a stored record goes through
`assertGitValue(value, label)` before Git starts. It refuses, with HTTP 400 and
`GIT_INVALID_ARGUMENT`, a value that is not text, holds a control character or
starts with `-`, also behind `refs/`, `heads/`, `remotes/` or `tags/`. The rule
applies to every caller. Commands that know `--end-of-options` get it before the
revision, and a path always stands after `--`. A branch, upstream or remote name
that Git read from the repository counts as a value from outside too: a received
project can hold names Git itself would not create.

`pull`, `fetch` and `push` take extra flags in `options.options`. `gitFlags`
accepts only the listed flags, none with a value. A stored `git worktree add`
command is checked again before it runs (`assertWorktreeAddArgs`).

`routes.arguments.test.js` reads the registered `/api/git/*` routes and the
parameter names they use, and fails when a value reaches Git as an option.

### Paths from a request

`resolveProjectPath(directory, filePath)` is the one place that decides whether a
path a request names belongs to the project. The path must lie inside the
project's folder by real path, also when the project is a folder of a larger
repository, and may not enter `.git`; anything else is HTTP 400 with
`GIT_INVALID_ARGUMENT`, for the owner too. The project's folder itself may not be
or lie below a folder called `.git`, anywhere up its real path. A deleted file works, also when its
folders are gone. The last part may be a symbolic link: Git handles the link
itself, and `getFileDiff` shows the path it names, as Git stores it.

Use what it returns: `pathspec` for Git's arguments, `relative` for its name,
`absolute` for the disk. Read a file's content only from `real`,
with `openRealFile` or `readRealFile` (`../fs/real-file.js`). `pathspec` starts with `:(literal)`,
so a name never works as a pattern. `GIT_LITERAL_PATHSPECS` is not set, because
hooks inherit it and may use patterns of their own.

Git never opens a file that it does not track yet by its name: `getDiff` reads it
from `real` and gives Git the content, through the file's own filters and
attributes, in an index and object store of that one diff.

For somebody with limited access every Git command starts in the project's folder
through `withRealFolder`, so a link that takes the folder's name after the check is
not followed. The repository's own data is checked before the command and opened by
Git itself afterwards: a change to `.git` between the two is not ruled out.

### The part of a repository that a project covers

A project may be a folder of a larger repository. Somebody with limited access
(every managed role but the administrator's) then sees that folder only:

- Every diff and status takes `diffPathspecs(directory, selected)` after `--`: the
  selected paths, or the project's folder, without `.env` and `.env.*` for the roles
  that must not see them. The log and the files of a commit take
  `projectPathspecs(directory)`. Both are empty for the owner and administrators,
  and the second also when the project is the whole repository, so nobody's history
  is simplified. Do the same for every new command that can cover more than one
  named file, with the folder of the request and not the repository's top; for the
  top they name the projects inside it. The pathspecs start at the repository's top,
  so they also hold in the temporary worktree of an integration.
- `repositoryFolder` decides what a repository is as Git does: a `.git` file, or a
  `.git` folder with a valid `HEAD`, `objects` and `refs`. Signing in writes the
  project's id to `.git/opencode`, also in a project that is a plain folder.
- `buildGitEnv` refuses a folder whose repository is not the project's own
  (`GIT_REPOSITORY_OUTSIDE_PROJECT`, HTTP 403): its work tree has to be the folder
  that holds `.git`, and its data has to lie inside the project or name that folder
  itself, as the data of a linked worktree or a submodule does. Everything a view
  reads there has to stay inside too: no link (except in `hooks`), no
  `objects/info/alternates` or `http-alternates`, also of a further store, and no
  included configuration file may lead out. A clone made with `--shared` or
  `--reference`, or with `--separate-git-dir`, is therefore refused for them.
  A link to a folder may end only outside the Git folder and not above it, so no
  folder of Git's data stands in for another.
- Names of folders may contain line breaks. Where access depends on what Git
  answers, ask for one value, use `-z` or `--null`, or refuse an answer that does not
  have the expected number of lines; remove only the final line break, never `trim()`.
- A commit's name is only that: `assertCommitName` refuses `<commit>:<path>`.
- Worktree operations are listed, shown and tried again only for assigned projects;
  any other is answered as one that does not exist (404). Trying again needs what
  starting it needs: the policy, the assigned branch, and no remote or command that
  only an administrator may give.

`service.project-repository.test.js` runs these for every role.

`revertFile` refuses the project's folder itself and leaves deleting to
`git clean`, which keeps a repository inside the project. `routes.paths.test.js`
runs every route that takes a path.

### Remote addresses in answers

A web address can carry a user part (`https://<user>:<password>@host/`), and that
part can be a token. `remote-address.js` removes it for everyone, administrators
included: `registerGitRoutes` applies it to every answer under `/api/git`, that is
fields, error texts and operation records. Only the successful answers of the
routes in `FILE_CONTENT_ROUTES` are left as they are, because they carry file
contents; add a new route that returns file contents there. `getRemotes`, the
errors of `runGitCommandOrThrow`, the operation functions of the service and
`POST /api/fs/clone` use the same module. `git@host:` and `ssh://git@host/` name
an account and stay. `getRemoteUrl` returns the full address and is for the
server's own use. The stored address never changes.

### Remotes of a worktree request

`checkWorktreeRemote` decides on `ensureRemoteName` and `ensureRemoteUrl` before
anything changes. A remote that exists keeps its address; a different one is
refused and the message names the remote. Addresses that differ only in their user
part are the same, and the remote is then asked by its name, with what is stored. Managed users other than
administrators work with the project's own remote (`origin`) only, so they cannot
create a worktree from a fork. The receipt records which rule applies
(`metadata.projectRemoteOnly`); a managed user's receipt without the field is
restricted.

Preview and a refused request create no folder. They may write
`.git/opencode`, the project ID that names the worktree folder and that OpenCode
uses for the same project.

### Git child environment

For the owner, `buildGitEnv(directory, options)` copies the server's
`process.env`. For a managed request principal, and for any call that attaches a
token, it starts from `managedGitProcessEnv` (`../managed-process-env.js`): the
list managed terminals use, plus `XDG_*`, proxy variables, the certificate paths
of Git, curl, Node.js and pip, `TZ`,
`DEVELOPER_DIR`, and the `GIT_*` settings for configuration files, inherited
`-c` settings, allowed transports and the exec path. Any other variable of the
server, `SSH_AUTH_SOCK`, `GNUPGHOME`, editors and `GIT_CONFIG_COUNT` pairs other
than `safe.directory` included, does not reach managed Git or the hooks, filters and setup commands it starts. A
variable that managed Git needs is added to that list. Managed commits therefore
cannot sign through the host's agent or a custom GnuPG home. The list decides what a
program is handed; managed programs still run as the server's own
operating-system user.

A worktree operation records in its receipt (`metadata.managedOwner`) whether a
managed principal began it. If so, it uses the same list when it runs without
that user's request, such as a retry. The receipt's `ownerId` does not decide
this: a local owner can have any id. Receipts without the field count as the
owner's. Modules that start Git
themselves (the FS module's `check-ignore`) take
`buildGitEnv(directory, { read: true })`.

On top of that, `buildGitEnv` drops any inherited `DEVRYAN_GIT_ASKPASS_TOKEN`
and changes only these variables:

- With `read: true`, the settings of [Commands that only read](#commands-that-only-read).
- `GIT_AUTHOR_NAME`, `GIT_AUTHOR_EMAIL`, `GIT_COMMITTER_NAME` and
  `GIT_COMMITTER_EMAIL` for a managed request principal: its GitHub account's
  name and email, otherwise the principal's own.
- Credential isolation, for a managed request principal and for any call that
  attaches a token: inherited `GIT_ASKPASS` and `SSH_ASKPASS` are dropped,
  `GIT_TERMINAL_PROMPT=0` is set,
  `'credential.helper=' 'core.askPass=' 'protocol.ssh.allow=never'` is appended
  to `GIT_CONFIG_PARAMETERS` after any inherited entries, and `ssh` is removed
  from an inherited `GIT_ALLOW_PROTOCOL`.
- `GIT_ASKPASS` (DevRyan's helper) and `DEVRYAN_GIT_ASKPASS_TOKEN` with
  `includeCredentials`, when the managed principal's GitHub account (or an
  explicit `githubAccountId` for durable provisioning retries) has a token.
  The helper gives the token only to `https://github.com` (see below). A
  command that carries the token starts no program the repository names (see
  [Commands that carry the token](#commands-that-carry-the-token)).
  Unmanaged requests never receive a token and keep the host's credential
  helpers and inherited askpass programs.
- `SSH_AUTH_SOCK` from the gpg-agent SSH socket when the server has none, for
  the owner's Git only.

Git asks every configured credential helper before any askpass program, then
passes the credential that worked to each helper's `store` (a rejected one to
`erase`). `GIT_CONFIG_PARAMETERS` is how Git passes `git -c` settings to its own
children, such as `git-remote-https`. The empty `credential.helper` clears every
configured helper (system, global, URL-scoped and repository), and the empty
`core.askPass` stops Git falling back to `SSH_ASKPASS`. So a managed HTTPS
operation authenticates only with the principal's token: the host's keychain,
`gh` or Git Credential Manager never answers for it or receives its token, and a
managed user without a connected account cannot authenticate. The commands that
request credentials are push, pull, fetch, live branch listings, worktree
provisioning fetches, worktree validation's `ls-remote` checks, reintegration's
target fetch, `POST /api/fs/clone` ([clone
credentials](../fs/DOCUMENTATION.md#clone-credentials)) and a managed
principal's skills catalog scans and installs ([managed
principals](../skills-catalog/DOCUMENTATION.md#managed-principals)). Worktree setup commands
and the post-checkout hook get the same environment, so Git that they start for
a managed user is isolated too, without a token.

DevRyan's askpass helper (`runtime/git-askpass` in the data root,
`git-askpass.cmd` on Windows) contains no token; it reads
`DEVRYAN_GIT_ASKPASS_TOKEN`. It answers only Git's username and password prompts
for `https://github.com`, with `x-access-token` and the token. Git's prompt names
the URL the credential is for, after `url.*.insteadOf` rewrites and redirects,
and the helper fails every prompt for another host, a port, plain HTTP, a proxy
or a client certificate. Git then sends no credential and fails with
`error: unable to read askpass response` and
`could not read Username for '<url>'`. So a remote, submodule or clone URL
outside GitHub never receives a managed user's token. The host may be written in
any letter case. With `credential.useHttpPath` the prompt also names the path.
The helper refuses a username or path that contains `@`: Git versions that print
the username undecoded would otherwise let one such as
`x-access-token@github.com/x` pass for github.com. On Windows the helper answers
only `Username for 'https://github.com': ` and
`Password for 'https://x-access-token@github.com': `.

`protocol.ssh.allow=never` makes Git refuse the SSH transport with
`fatal: transport 'ssh' not allowed`. Git checks it after `url.*.insteadOf` and
`pushInsteadOf` rewrites and before it starts ssh, so no managed operation
reaches the host's `~/.ssh` keys and configuration, or the key in a `core.sshCommand`.
`GIT_CONFIG_PARAMETERS` is read after `GIT_CONFIG_COUNT`, so it also overrides
inherited pairs. An inherited `GIT_ALLOW_PROTOCOL` would replace every
`protocol.*.allow` setting, so it loses `ssh` and keeps the rest. A managed
project whose origin is an SSH URL therefore needs an HTTPS `remoteUrl`; project
registration stores `git@github.com:` and `ssh://git@github.com/` origins as
their `https://github.com/` URL. Without one, its push, pull and fetch fail, and
live listings keep the remote-tracking refs they could not verify. The same
applies to a host `insteadOf` that rewrites HTTPS to SSH, a managed clone of an
SSH URL, and SSH remotes that setup commands fetch from, such as `git+ssh`
dependencies. Unmanaged Git keeps the SSH transport.

Not covered: credentials embedded in a remote URL or sent by `http.extraHeader`;
commit signing, which uses the host's signing key and agent when the host's
configuration enables it; ssh started by programs other than Git, such as Git
LFS for an SSH remote or a setup command; and `ext::` and other remote-helper
transports (such as `codecommit::`), which run host programs with the host's own
credentials (`ext::` only when the host's configuration allows it).

`runGitCommand` passes the environment to `execFile`. `createGit` passes it with
simple-git's `.env()`: simple-git ignores an `env` constructor option, and
`.env()` replaces the child's environment, so the complete set is passed; add a
variable to one instance with `git.env(name, value)`. simple-git refuses editor,
pager, askpass, SSH-command and config-path variables unless the matching
`unsafe` option is set, and every `GIT_*` variable that `allowEnvironment` does
not name. `createGit` names the complete set it passes, and each screened one
present, inherited or DevRyan's, enables only its own option
(`SCREENED_GIT_ENV_OPTIONS`), so Git keeps seeing the server environment it
inherits; a new variable that simple-git screens needs an entry there.
Inherited `GIT_CONFIG_COUNT` pairs that set a key simple-git screens, such as
`core.sshCommand`, are still refused. simple-git also refuses `-c` arguments and
`GIT_CONFIG_COUNT` pairs that name `credential.helper` or `protocol.*.allow`
unless `allowUnsafeCredentialHelper` or `allowUnsafeProtocolOverride` is set,
which would allow that key in every argument of the instance. Credential
isolation is in `GIT_CONFIG_PARAMETERS`, which simple-git allows or refuses as a
whole (`allowUnsafeConfigEnvCount`) without reading it, and `GIT_ALLOW_PROTOCOL`,
which it does not screen; `service.git-credentials.test.js` and
`service.git-ssh.test.js` fail when either stops reaching Git. `createGit`
sets `allowAbbreviatedOptions`, so the user's hooks and the programs they start
may shorten Git options as they do outside DevRyan. simple-git still puts
`GIT_TEST_DISALLOW_ABBREVIATED_OPTIONS=false`, Git's default, in every child's
environment, and still refuses unsafe options by their full name; request values
cannot become options at all (`arguments.js`).
simple-git's debug output (`DEBUG=simple-git*`) shows the environment as
variable names, never values.

Regression tests: `service.managed-env.test.js` checks which of the server's
variables repository programs, setup commands and hooks can see, for a managed
user and for the owner. `service.git-env.test.js` records each Git child's environment
through a `git` wrapper first on `PATH`. `service.git-askpass.test.js` runs the
askpass helper with Git's prompts, directly and through `git credential fill`.
`service.git-credentials.test.js` serves a repository through
`git http-backend` at `https://github.com` and at `https://git.example.test`,
adds fake host credential helpers and askpass programs, and checks which
credential authenticates each managed and unmanaged operation;
`../fs/routes.clone-credentials.test.js` does the same for `POST /api/fs/clone`,
and `../skills-catalog/git.managed-credentials.test.js` for the skills catalog's
scan, install and catalog source routes at `https://github.com`.
They reach the hosts through `test-https-hosts.js`, a CONNECT proxy on
127.0.0.1 that terminates TLS with a throwaway certificate (made with the
`openssl` command-line tool), so Git formats its prompts for the real host names
and nothing leaves the machine. `service.git-ssh.test.js` puts a fake `ssh`
first on `PATH`. It records the agent socket and key Git hands it and serves a
local bare repository. The test checks that managed operations never start
ssh, whatever the host's agent, identity profile, URL rewrite or
`GIT_ALLOW_PROTOCOL`, and that unmanaged operations keep the host's agent.

### Commands that only read

A function that shows a repository (status, diffs, log, commit files, stashes,
conflict details, ignore checks) starts no program that the repository names. It
passes `read: true` to `createGit`, `runGitCommand` or `buildGitEnv`, which apply
`gitReadEnv` of `@devryan/harness-runtime` (`lib/git-read-rule.js`):

- `core.fsmonitor=false`, `log.showSignature=false`, and `diff.submodule=short`,
  because other forms run a full diff under the submodule's own configuration.
- `core.hooksPath=/dev/null` and the switches of the two hooks a read can fire,
  by event and by the name of each hook defined in configuration.
- `GIT_OPTIONAL_LOCKS=0`: `git status` does not rewrite the index. `git diff` may
  still do so; no hook runs then.
- `GIT_NO_LAZY_FETCH=1`: in a partial clone, Git does not load a missing object
  from the remote. The view answers HTTP 409 with `GIT_PARTIAL_CLONE` and says
  that opening the commit or file in a terminal loads it. `routes.reading.test.js`
  names every route as reading or changing, runs the reading ones and fails for a
  Git command without this variable. Commands that change
  something, the worktrees they create and the skills catalog's own clones still
  load what they need. Git knows the variable from 2.45; an older Git ignores it
  and loads the object as before.

There is no setting for external diffs and text conversions, so every `diff`,
`show` and `log` of these functions also passes `GIT_READ_DIFF_FLAGS`. Turn
evidence and the environment of `devryan-ledger` follow the same rule.

Clean filters still run when Git compares file contents: Git LFS needs them. A
file system monitor that the user configured is not used for these commands
either. Commands that change a repository run its hooks and filters as usual.

`service.read-programs.test.js` runs each reading function, for the owner and for
a managed user, on a repository that names a program for each setting.

### Commands that carry the token

Git passes its environment to every program it starts, so the token goes only
to commands that talk to a remote: `fetch`, `push`, `ls-remote` and `clone`.
Pass `includeCredentials` with the `remote` (a name or URL, `''` for the current
branch's own) for exactly that command, and run everything after it (merge,
rebase, checkout, `update-ref`) in an environment without it, where the
repository's hooks, filters and merge drivers run as usual.

`buildGitEnv` asks Git for the remote's URL after `insteadOf` rewrites. For one
that is not `https://github.com/`, it attaches no token, because the askpass
helper would answer for no other host; `GIT_ASKPASS` stays set and refuses every
prompt. When it attaches the token, it also sets:

- `GIT_ALLOW_PROTOCOL=https`, which replaces every `protocol.*.allow` setting.
  Git then starts no local `upload-pack` or `receive-pack` (nor the receiving
  repository's hooks), `ext::` command, other remote helper (`remote.*.vcs`),
  `core.gitProxy` or ssh, whatever a URL is rewritten to.
- `core.hooksPath=/dev/null`, `hook.<event>.enabled=false` for the events such a
  command can fire, and `hook.<name>.enabled=false` for each hook defined in
  configuration.
- `core.fsmonitor=false`, `core.alternateRefsCommand=:`, `push.gpgSign=false`,
  `maintenance.auto=false` and `gc.auto=0`. The next command without the token
  runs automatic maintenance.

Submodule fetches inherit the same settings.

The token is withheld with `GIT_CREDENTIAL_WITHHELD` (409) when the repository's
own configuration (local or worktree scope, includes too) sets `http.sslVerify`,
`http.sslCAInfo`, `http.sslCAPath` or `http.curloptResolve`, for every URL or a
specific one: these can put another server behind the name github.com. The same
settings at host level, and proxies at any level, keep working. The check needs
Git 2.26 or later; an older one is refused the token. The askpass
helper repeats the check when Git asks for the credential, which also covers a
submodule's own configuration; the Windows helper does not, so commands with the
token do not recurse into submodules there. If the host itself turns
verification off, a repository's proxy is enough to receive the token.

A clone's filters are the ones the
host itself configured (a fresh clone has no configuration of its own), so they
keep the token; Git LFS needs it. After a managed clone `POST /api/fs/clone` runs
the host's `post-checkout` hook without the token. In a
managed pull, a Git LFS smudge filter has no credential, as in every other
managed checkout. Before the merge or rebase, the pull runs the incoming files
of `required` filters through them; if one fails, the pull stops with
`GIT_FILTER_CONTENT_UNAVAILABLE` (409) and changes no file, index or branch
(only the remote-tracking ref moved). `git lfs fetch` on the host makes the
objects available. Git before 2.41 checks with the checked-out attributes and
skips the check in a sparse checkout.

`service.git-token.test.js` gives a repository a recording program for each of
these settings and checks that none is started with the token.

### Local identity profiles

`setLocalIdentity(directory, profile)` builds the profile's SSH command before
any write, so a key path that `escapeSshKeyPath` refuses changes nothing. It
writes `user.name` and `user.email` to the repository's local config, then the
profile's authentication:

- `authType: 'ssh'` with `sshKey`: sets `core.sshCommand` to
  `buildSshCommand(sshKey)` and unsets `credential.helper`.
- `authType: 'token'` with `host`: sets `credential.helper` to `store` and unsets
  `core.sshCommand`.

simple-git refuses to set or unset either key, `--unset` included, unless the
instance enables `allowUnsafeSshCommand` and `allowUnsafeCredentialHelper`.
Only the `setLocalIdentity` instance enables them
(`createGit(directory, { authConfigWrites: true })`); its values are fixed or
validated by `escapeSshKeyPath`. An unset of a key that is not set is ignored.

`POST /api/git/set-identity` with `profileId: 'global'` builds the profile from
the global `user.name`, `user.email` and `core.sshCommand`. Its `sshKey` is
`sshCommandKeyPath(sshCommand)`: the command is read as the shell reads it, and
only `ssh -i <key>`, alone or with `-o IdentitiesOnly=yes` and in any quoting,
gives the exact key path, with a leading `~/` expanded under HOME as ssh does.
Any other command (another program or option, a shell expansion, another
user's `~`) gives no key, so the repository's local authentication config is
left as it was, and without a local `core.sshCommand` the global command keeps
applying. A key path that `escapeSshKeyPath` refuses stays the profile's key,
so applying it fails and writes nothing. `POST /api/fs/clone` with
`gitIdentityId: 'global'` builds the same profile (`resolveCloneGitIdentity` in
`lib/fs/routes.js`, see the [FS module](../fs/DOCUMENTATION.md#clone-with-a-git-identity)).

Regression tests: `service.local-identity.test.js` applies both profile types to
a real repository and reads its local config back. `routes.global-identity.test.js`
applies the global profile for each global command form to a real repository
with a stub HOME, and `ssh-command.test.js` lists the forms `sshCommandKeyPath`
reads and refuses.

### SSH Key Handling
- SSH keys are escaped and validated via `escapeSshKeyPath` to prevent command injection.
- `sshCommandKeyPath` reads a key path back out of a `core.sshCommand` without validating it; the path still goes through `escapeSshKeyPath` before a profile writes it, and through `escapeCloneSshKeyPath` (`lib/fs/routes.js`) before a clone uses it.
- On Windows, paths are converted to MSYS format (`C:/path` → `/c/path`).
- SSH_AUTH_SOCK is automatically resolved via `resolveSshAuthSock` (checks GPG agent, gpgconf). Managed Git is never given it: Git refuses SSH remotes for managed users (see [Git child environment](#git-child-environment)).

### Worktree Naming
- Worktree names are slugified via `slugWorktreeName`.
- Random names use adjectives/nouns from `OPENCODE_ADJECTIVES` and `OPENCODE_NOUNS` lists.
- Branches created for new worktrees use `devryan/<worktree-name>`; existing `openchamber/*` branches remain valid.

### Cross-Platform Considerations
- Use `normalizeDirectoryPath` for all directory inputs to handle `~` and path separators.
- Use `canonicalPath` for path comparisons to handle case-insensitive filesystems (Windows).
- Windows Git commands use MSYS/MinGW paths; avoid direct Windows paths in git commands.

### Error Handling
- All exported functions should throw errors with descriptive messages.
- Use `console.error` for logging Git operation failures.
- Missing-directory errors during status collection remain rejections but are
  not logged because project deletion is an expected race.
- Repository checks and status collection require the requested project
  directory itself to be the Git worktree root. A nested non-repository project
  never inherits Git state from an ancestor repository.
- Return structured objects for operations that need partial success reporting (e.g., merge/rebase conflicts).

### Testing
- Run `bun run type-check`, `bun run lint`, and `bun run build` before finalizing changes.
- Consider edge cases: non-Git directories, missing remotes, conflict states, concurrent worktree operations.

### Rebase recovery and remote preconditions

Status, conflict details, and worktree attention use Git's `--absolute-git-dir`
to read per-worktree metadata, including linked worktrees whose `.git` is a file.
Both `rebase-merge` and `rebase-apply` count as active even when optional branch
or target metadata is absent. Status adds `headState` (`branch`, `detached`, or
`unborn`) without replacing `current`, `mergeInProgress`, or `rebaseInProgress`.

`POST /api/git/push` still strips an optional body `progressID` so older clients
keep working; it is never passed to Git and no longer broadcasts progress events.
The route sets no deadline of its own; Git owns the transport operation. `sendGitError` forwards `details` the same way it forwards `rejected`.

Push and pull reject an active rebase with HTTP 409 `GIT_REBASE_IN_PROGRESS`,
and a detached HEAD without a rebase with HTTP 409 `GIT_DETACHED_HEAD`, before
remote commands. Managed credential and branch restrictions remain in place.
Rebase and merge continuation add only the fixed noninteractive editor
(`GIT_EDITOR=true`) to the normal Git environment. Rebase continuation
propagates failed commands, never implicitly skips an empty patch, and checks
that rebase metadata is gone before returning completion. The UI invalidates cached status
after operation attempts and guards push synchronization before fetch and after
pull, including a pull conflict paired with a stale status response.

Regression tests: `operation-state.test.js` (real Git and routes), UI
`gitApi.test.ts`, and the `tests/visual-git-rebase/` presentation fixture.
