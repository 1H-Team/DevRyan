# Scheduled Tasks module

Server-owned scheduled task runtime and routes for DevRyan-only automation.

`holdForCheckpoint()` closes new timer, run and mutation admission. Its pending
set retains the original run promise after a watchdog timeout; timeout of the
caller is not settlement. Pending work or uncertain persistence refuses a bundle
checkpoint until the owner has actually settled, with the hold kept in place.

## Scope

- Per-project scheduled task persistence is owned by `packages/web/server/lib/projects/project-config.js`.
- Version 2 task records optionally contain server-controlled `ownerUserId` and `target.branchName`. Ownerless tasks (version 1 records, and tasks made without accounts) are managed by administrators and run only while accounts are off.
- Runtime orchestration and execution is owned by this module.
- This module is DevRyan feature logic; it is intentionally separate from OpenCode proxy/runtime internals.
- Owner-scoped tasks resolve their execution directory from the owner's live managed project/branch assignment. Ownerless legacy tasks continue to resolve their project path from local settings.
- Startup synchronization combines local settings projects with active managed project IDs so persisted managed timers survive web/Electron restarts without treating a cached path as authorization.

- A save changes only what a person can edit. `upsertScheduledTask` ignores a `state` in the request. Another schedule, or switching the task on, drops the stored next time, and `syncProject` computes it from the stored schedule.

## Files

- `packages/web/server/lib/scheduled-tasks/runtime.js`
  - Next-run computation (daily/weekly/cron compatibility)
  - Timer scheduling and queueing
  - Atomic per-occurrence claims across server processes before any session or prompt side effect
  - Concurrency controls
  - Session create + prompt_async execution
  - Live owner/grant reload, branch-target preparation, and pre-prompt session ownership registration
  - Active managed-project discovery for restart-safe timer restoration
  - Emits DevRyan task-run events
  - Persists terminal state with a bounded retry and exposes `persistError` when the durable final write still fails

- `packages/web/server/lib/scheduled-tasks/routes.js`
  - Scheduled task CRUD endpoints
  - Manual run endpoint
  - DevRyan events SSE stream endpoint
  - Per-principal task/status/event filtering and assignment enforcement
  - Assignment snapshot registration used to scope project-metadata invalidations

## Public exports (runtime.js)

- `createScheduledTasksRuntime(dependencies)`
- Returned API:
  - `start()`
  - `stop()`
  - `syncAllProjects()`
  - `syncProject(projectId)`
  - `runNow(projectId, taskId)`
  - `getStatus()` returns total enabled records separately from pending schedules
    that have a future execution; desktop quit protection uses the pending and
    running counts, so expired one-time records do not block quitting.
  - `refreshStatus()` re-reads projects and authoritatively reconciles each
    owner-scoped task before returning counts. Active owners with a matching
    branch are runnable, suspended owners are retained but dormant, and tasks
    with definitively revoked owner/project/branch access are deleted. Control
    plane failures retain data, suppress dispatch, and return `verified: false`.
  - `removeTasksForRevokedAccess()` applies successful access mutations
    immediately through the project-config lock; startup and status refresh
    recover missed notifications and older orphan records.

Scheduled occurrences carry their exact `scheduledFor` timestamp. Under the
project-config cross-process lock, a claim writes `lastScheduledFor` and either
advances a recurring schedule or consumes a one-time schedule before execution.
Losing processes create no session, emit no run event, and schedule no past-due
timer. Restart after a successful claim therefore preserves at-most-once
semantics for daily, weekly, cron, and once schedules. Manual runs do not claim
or advance scheduled occurrences. An occurrence that comes due while its task runs
is dispatched when that run ends.

An occurrence whose project OpenCode does not have open (`getProjectState`: the runtime is
starting, or the project was left out) is not claimed: the task stays as it is, no timer
runs, and `resumeWaitingProjects()` runs it once a start has opened the project. A run by
hand in a left-out project answers `native_project_left_out` (409).

### Authority of a run

A run has the authority of its task, never that of a web request. The runtime takes an
`AsyncLocalStorage` snapshot at construction and starts every timer and run in it, so a timer
set by a request keeps neither the person nor a permit of that request, and a run is the same
before and after a restart. The host passes two functions of `native-authorization.js`:
`assertTaskAuthority` answers before the claim whether the task may run now, and
`withTaskAuthority` runs one execution with a grant for that task (see
`../opencode/runtime-host/DOCUMENTATION.md`). A run by hand uses the same grant; the route decides
who may press run.

- Without accounts a task runs while local access is active.
- With accounts it runs for its `ownerUserId`, with the project and branch assignments and the
  account status of that moment. They are asked again before the session and before the prompt.
- With accounts a task without an owner does not run. Nobody's rights are assumed.

### Waiting and refusals

Everything that can refuse a run is asked before the claim: account access, directory, project
state, OpenCode readiness and authority. There are two results:

- Listed refusals (`REFUSALS` in `runtime.js`) do not change by themselves. The occurrence is
  claimed and ends with an error in words.
- Every other reason leaves the occurrence due and unclaimed. The task stays switched on, its
  `lastError` says what it waits for, and the same occurrence is tried again every minute. (A
  project that is starting or was left out has no timer and no text; see the paragraph above.) A
  recurring task that waited runs once, not once for each missed time.

If OpenCode or the accounts service goes away after the claim and before the prompt was allowed,
the empty session is removed and the claim is given back, provided that the task did not change
in between. A request that got no answer in time counts as out of reach. Once the prompt was allowed
the claim always stays: a run may be lost, never doubled. The same holds when the process is killed
between claim and prompt: the next start names a run that is still "running" as interrupted, and it
does not run again.

If the accounts service or one project cannot be read at the start, the other projects still get
their timers and the whole synchronization is repeated every minute. Until then nobody knows which
managed projects are in use, so their due tasks only say that they wait for the accounts service.

A prompt that begins with `/name` is a command. If the project has no such command, or its commands
cannot be listed, nothing is sent and the task says so. A path of this computer (`/Users/...`) is text.

## Public exports (routes.js)

- `registerScheduledTaskRoutes(app, dependencies)`
- Registers:
  - `GET /api/projects/:projectId/scheduled-tasks`
  - `PUT /api/projects/:projectId/scheduled-tasks`
  - `DELETE /api/projects/:projectId/scheduled-tasks/:taskId`
  - `POST /api/projects/:projectId/scheduled-tasks/:taskId/run`
  - `GET /api/devryan/scheduled-tasks/status`
  - `GET /api/devryan/events`

The status response preserves `hasEnabledScheduledTasks` and
`enabledScheduledTasksCount` for management compatibility. Quit-risk consumers
must use `hasPendingScheduledTasks` / `pendingScheduledTasksCount` together with
the running-task fields and honor `verified` rather than trusting stale counts.

Managed non-admin users can list, create, edit, delete, and run only their own tasks. Administrators can manage all personal and legacy ownerless tasks. All mutations require the standard CSRF header.
Managed administrators may reach a project through a local-settings alias; the
route resolves that alias by repository path and persists owner-scoped tasks
under the authoritative managed project UUID. Unmatched local projects remain
ownerless local schedules.

The shared DevRyan event stream (`/api/devryan/events`) also carries `openchamber:project-metadata-changed` (`devryan:*` for an opted-in client)
with only a project ID. Administrators receive all such invalidations; managed
non-admin clients receive them only for project IDs present in their assignment snapshot.
