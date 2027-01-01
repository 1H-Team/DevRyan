import { AsyncLocalStorage } from 'node:async_hooks';
import { existsSync } from 'node:fs';
import { resolveOpenCodeGeneration } from '../opencode/opencode-generation.js';
import { projectLeftOutError } from '../opencode/runtime-host/startup-notices.js';
import { DateTime } from 'luxon';
import parser from 'cron-parser';

const DEFAULT_GLOBAL_CONCURRENCY = 4;
const DEFAULT_PROJECT_CONCURRENCY = 2;
const DEFAULT_MAX_RUN_MS = 30 * 60 * 1000;
const JITTER_MAX_MS = 2_000;
const TASK_TITLE_MAX_LENGTH = 120;
const TASK_DUE_SLACK_MS = 5_000;
const MAX_TIMER_DELAY_MS = 2_147_483_647;
const WAITING_RETRY_MS = 60_000;

// A refusal that does not change by itself ends the occurrence; every other reason not to start leaves it due.
const REFUSALS = new Map([
  ['scheduled_task_owner_missing', 'This task does not belong to anybody, so it cannot run while DevRyan uses accounts. An administrator can create it again.'],
  ['scheduled_task_access_revoked', 'The person this task belongs to no longer has access to its project or branch, so it did not run.'],
  ['scheduled_task_accounts_off', 'This task belongs to an account, and DevRyan is not using accounts now, so it did not run.'],
  ['scheduled_task_worktree_unavailable', 'The branch of this task is checked out in a separate worktree. With accounts, tasks run only in the project folder: check the branch out there, or choose another branch.'],
  ['scheduled_task_branch_unavailable', null],
]);
const NOT_YET = new Map([
  ['scheduled_task_folder_missing', 'the folder of its project was not found.'],
  ['native_session_directory_mismatch', 'its project is not open in DevRyan. If the project was just added, restart DevRyan.'],
  ['scheduled_task_local_access_inactive', 'DevRyan cannot be used on this computer right now.'],
  ['scheduled_task_accounts_unreachable', 'the accounts service cannot be reached.'],
  ['scheduled_task_accounts_paused', 'accounts are being switched on or off.'],
  ['scheduled_task_branch_pending', 'the worktree of its branch is not ready.'],
]);
// OpenCode or the accounts were out of reach. If nothing was sent yet, the occurrence can be given back.
const UNREACHABLE = new Set(['native_runtime_not_ready', 'native_controller_unavailable', 'native_controller_replacing', 'native_owner_stopped',
  'native_permit_capacity', 'native_permit_revoked', 'opencode_unavailable', 'opencode_runtime_changed', 'scheduled_task_local_access_inactive', 'scheduled_task_accounts_paused', 'native_session_owner_unavailable']);
const isUnreachable = (error) => UNREACHABLE.has(error?.code)
  || error?.name === 'TimeoutError'
  || (error instanceof TypeError && error.message === 'fetch failed')
  || (error?.name === 'SupabaseRequestError' && (error.status === 429 || error.status >= 500));
const givenBack = (error) => Object.assign(new Error(safeErrorMessage(error), { cause: error }), { code: error.code, notStarted: true });

const INTERRUPTED = 'DevRyan ended while this task was running. The run may or may not have begun, so look for its session before you run it again.';

/** A time that is set and that no run has claimed yet. */
const hasOpenOccurrence = (task) => Boolean(task?.enabled) && Number.isFinite(task.state?.nextRunAt)
  && task.state.nextRunAt > 0 && task.state.lastScheduledFor !== task.state.nextRunAt;

const buildTaskKey = (projectID, taskID) => `${projectID}:${taskID}`;

const parseTimeParts = (time) => {
  const match = /^([01]\d|2[0-3]):([0-5]\d)$/.exec(typeof time === 'string' ? time : '');
  if (!match) {
    return null;
  }
  return {
    hour: Number(match[1]),
    minute: Number(match[2]),
  };
};

const applyTimeToDate = (baseDateTime, time) => {
  const parsed = parseTimeParts(time);
  if (!parsed) {
    return null;
  }
  return baseDateTime.set({
    hour: parsed.hour,
    minute: parsed.minute,
    second: 0,
    millisecond: 0,
  });
};

const resolveScheduleTimes = (schedule) => {
  const times = [];
  if (Array.isArray(schedule?.times)) {
    for (const candidate of schedule.times) {
      if (typeof candidate === 'string' && /^([01]\d|2[0-3]):([0-5]\d)$/.test(candidate)) {
        times.push(candidate);
      }
    }
  }
  if (times.length === 0 && typeof schedule?.time === 'string' && /^([01]\d|2[0-3]):([0-5]\d)$/.test(schedule.time)) {
    times.push(schedule.time);
  }
  return Array.from(new Set(times)).sort((a, b) => a.localeCompare(b));
};

const weekdayAsZeroBased = (dateTime) => {
  if (!dateTime || typeof dateTime.weekday !== 'number') {
    return null;
  }
  return dateTime.weekday % 7;
};

const safeErrorMessage = (error, maxLength = 2_000) => {
  const notYet = NOT_YET.get(error?.code);
  const raw = REFUSALS.get(error?.code) ?? (notYet && `The task did not run: ${notYet}`) ?? (error instanceof Error
    ? (error.message || String(error))
    : String(error ?? 'Unknown error'));
  // Runtime errors often carry only their code.
  const trimmed = /^[a-z0-9]+(?:_[a-z0-9]+)+$/.test(raw.trim())
    ? `DevRyan could not run this task (${raw.trim()}).`
    : raw.trim();
  if (!trimmed) {
    return 'Unknown error';
  }
  return trimmed.length > maxLength ? trimmed.slice(0, maxLength) : trimmed;
};

export const parseScheduledCommandPrompt = (prompt) => {
  if (typeof prompt !== 'string') {
    return null;
  }

  const trimmed = prompt.trim();
  if (!trimmed.startsWith('/')) {
    return null;
  }

  const firstLine = trimmed.split(/\r?\n/, 1)[0] || '';
  const [head, ...tail] = firstLine.split(/\s+/);
  const commandName = (head || '').slice(1).trim();
  if (!commandName) {
    return null;
  }

  return {
    command: commandName,
    arguments: tail.join(' ').trim(),
  };
};

/** `/Users/me/notes.md` names a place on this computer, not a command. */
const isAbsolutePath = (command) => command.includes('/') && existsSync(`/${command.split('/', 1)[0]}`);

export const computeNextRunAt = (task, nowMs = Date.now()) => {
  if (!task?.enabled) {
    return null;
  }

  const schedule = task.schedule;
  if (!schedule || typeof schedule !== 'object') {
    return null;
  }

  const zone = typeof schedule.timezone === 'string' && schedule.timezone.trim().length > 0
    ? schedule.timezone.trim()
    : DateTime.local().zoneName;

  const now = DateTime.fromMillis(nowMs, { zone });
  if (!now.isValid) {
    return null;
  }

  if (schedule.kind === 'daily') {
    const times = resolveScheduleTimes(schedule);
    if (times.length === 0) {
      return null;
    }
    const minAllowed = now.plus({ milliseconds: TASK_DUE_SLACK_MS });

    for (const time of times) {
      const candidateToday = applyTimeToDate(now, time);
      if (!candidateToday || !candidateToday.isValid) {
        continue;
      }
      if (candidateToday > minAllowed) {
        return candidateToday.toMillis();
      }
    }

    const tomorrow = now.plus({ days: 1 });
    const firstTomorrow = applyTimeToDate(tomorrow, times[0]);
    return firstTomorrow?.isValid ? firstTomorrow.toMillis() : null;
  }

  if (schedule.kind === 'weekly') {
    if (!Array.isArray(schedule.weekdays) || schedule.weekdays.length === 0) {
      return null;
    }
    const times = resolveScheduleTimes(schedule);
    if (times.length === 0) {
      return null;
    }
    const weekdaysSet = new Set(schedule.weekdays);
    const minAllowed = now.plus({ milliseconds: TASK_DUE_SLACK_MS });

    for (let dayOffset = 0; dayOffset <= 14; dayOffset += 1) {
      const dayCandidate = now.plus({ days: dayOffset });
      const zeroBasedWeekday = weekdayAsZeroBased(dayCandidate);
      if (zeroBasedWeekday === null || !weekdaysSet.has(zeroBasedWeekday)) {
        continue;
      }
      for (const time of times) {
        const withTime = applyTimeToDate(dayCandidate, time);
        if (!withTime || !withTime.isValid) {
          continue;
        }
        if (withTime > minAllowed) {
          return withTime.toMillis();
        }
      }
    }
    return null;
  }

  if (schedule.kind === 'once') {
    if (typeof schedule.date !== 'string' || typeof schedule.time !== 'string') {
      return null;
    }

    const parsed = DateTime.fromFormat(
      `${schedule.date} ${schedule.time}`,
      'yyyy-LL-dd HH:mm',
      { zone },
    );
    if (!parsed.isValid) {
      return null;
    }

    const minAllowed = now.plus({ milliseconds: TASK_DUE_SLACK_MS });
    if (parsed <= minAllowed) {
      return null;
    }

    return parsed.toMillis();
  }

  if (schedule.kind === 'cron') {
    try {
      const iterator = parser.parseExpression(schedule.cron, {
        tz: zone,
        currentDate: new Date(nowMs),
      });
      return iterator.next().getTime();
    } catch {
      return null;
    }
  }

  return null;
};

export const formatScheduledSessionTitle = (task, nowMs = Date.now()) => {
  const timezone = typeof task?.schedule?.timezone === 'string' && task.schedule.timezone.trim().length > 0
    ? task.schedule.timezone.trim()
    : DateTime.local().zoneName;
  const stamp = DateTime.fromMillis(nowMs, { zone: timezone }).toFormat('yyyy-LL-dd HH:mm');
  const taskName = typeof task?.name === 'string' && task.name.trim().length > 0
    ? task.name.trim()
    : 'Scheduled task';
  const suffix = ` ${stamp}`;
  const maxTaskNameLength = Math.max(1, TASK_TITLE_MAX_LENGTH - suffix.length);
  const trimmedName = taskName.length > maxTaskNameLength
    ? taskName.slice(0, maxTaskNameLength)
    : taskName;
  return `${trimmedName}${suffix}`;
};

export const createScheduledTasksRuntime = (deps) => {
  const {
    projectConfigRuntime,
    listProjects,
    listManagedProjectIDs,
    waitForOpenCodeReady,
    emitTaskRunEvent,
    emitProjectMetadataChanged,
    resolveScheduledTaskAccess,
    getProjectState,
    getProjectFault,
    resolveTaskExecutionContext,
    recordTaskSessionOwnership,
    assertTaskAuthority,
    withTaskAuthority,
    logger = console,
    maxGlobalConcurrency = DEFAULT_GLOBAL_CONCURRENCY,
    maxProjectConcurrency = DEFAULT_PROJECT_CONCURRENCY,
    maxRunDurationMs = DEFAULT_MAX_RUN_MS,
    openCodeClient,
  } = deps;
  if (typeof openCodeClient?.generation !== 'function') {
    throw new TypeError('openCodeClient must be an openCodeClient');
  }

  // Timers and runs are made inside web requests too. They must keep nothing of them: not the person, not a permit.
  const outsideRequests = AsyncLocalStorage.snapshot();
  let started = false;
  let checkpointHeld = false, checkpointFailed = false;
  const checkpointWork = new Set();
  const ownCheckpointWork = (operation, recordFailure = false) => {
    checkpointWork.add(operation);
    operation.then(() => checkpointWork.delete(operation), () => {
      if (recordFailure) checkpointFailed = true;
      checkpointWork.delete(operation);
    });
    return operation;
  };
  const admitCheckpointWork = (action) => (...args) => {
    if (checkpointHeld) return Promise.reject(Object.assign(new Error('bundle_scheduled_tasks_held'), { code: 'bundle_scheduled_tasks_held' }));
    return ownCheckpointWork(Promise.resolve().then(() => action(...args)), true);
  };
  const tasksByProject = new Map();
  const projectPathByID = new Map();
  const timersByTaskKey = new Map();
  const queuedTaskKeys = new Set();
  const runningTaskKeys = new Set();
  const manualTaskKeys = new Set();
  const runningCountByProject = new Map();
  let runningGlobalCount = 0;
  let accessVerificationFailed = false;
  const queue = [];
  const taskAccessByKey = new Map();

  const clearTimerForKey = (taskKey) => {
    const timer = timersByTaskKey.get(taskKey);
    if (timer) {
      clearTimeout(timer);
      timersByTaskKey.delete(taskKey);
    }
  };

  const clearProjectTimers = (projectID) => {
    const tasks = tasksByProject.get(projectID);
    if (!tasks) {
      return;
    }
    for (const task of tasks.values()) {
      clearTimerForKey(buildTaskKey(projectID, task.id));
      queuedTaskKeys.delete(buildTaskKey(projectID, task.id));
      taskAccessByKey.delete(buildTaskKey(projectID, task.id));
    }
  };

  const setProjectTasks = (projectID, tasks) => {
    clearProjectTimers(projectID);
    const taskMap = new Map();
    for (const task of tasks) {
      taskMap.set(task.id, task);
    }
    tasksByProject.set(projectID, taskMap);
  };

  const scheduleTask = (projectID, taskID, nextRunAt, minimumDelay = 0) => {
    if (checkpointHeld) return;
    const taskKey = buildTaskKey(projectID, taskID);
    clearTimerForKey(taskKey);

    if (!Number.isFinite(nextRunAt) || nextRunAt <= 0) {
      return;
    }

    const delayBase = Math.max(minimumDelay, Math.round(nextRunAt - Date.now()));
    const jitter = Math.floor(Math.random() * (JITTER_MAX_MS + 1));
    const delay = delayBase + jitter;
    const boundedDelay = Math.min(delay, MAX_TIMER_DELAY_MS);

    const timer = outsideRequests(() => setTimeout(async () => {
      if (delay > MAX_TIMER_DELAY_MS) {
        scheduleTask(projectID, taskID, nextRunAt);
        return;
      }

      clearTimerForKey(taskKey);
      const taskMap = tasksByProject.get(projectID);
      const task = taskMap?.get(taskID);
      if (!task || !task.enabled) {
        return;
      }
      queueTaskRun(projectID, taskID, 'scheduled', nextRunAt);
      pumpQueue();
    }, boundedDelay));

    timersByTaskKey.set(taskKey, timer);
  };

  const updateInMemoryTask = (projectID, nextTask) => {
    if (!nextTask) {
      return;
    }
    const taskMap = tasksByProject.get(projectID);
    if (!taskMap) {
      return;
    }
    taskMap.set(nextTask.id, nextTask);
  };

  const resolveAccessState = async (projectID, task) => {
    if (!task?.ownerUserId || typeof resolveScheduledTaskAccess !== 'function') {
      return 'runnable';
    }
    try {
      const result = await resolveScheduledTaskAccess({
        ownerUserId: task.ownerUserId,
        projectId: projectID,
        branchName: task.target?.branchName,
      });
      if (result?.state === 'runnable' || result?.state === 'dormant' || result?.state === 'revoked') {
        return result.state;
      }
      accessVerificationFailed = true;
      return 'unverified';
    } catch (error) {
      accessVerificationFailed = true;
      logger.warn?.('[ScheduledTasks] task access verification failed', {
        projectID,
        taskID: task.id,
        code: error?.code || 'scheduled_task_access_unverified',
      });
      return 'unverified';
    }
  };

  const deleteRevokedTask = async (projectID, task) => {
    const result = await projectConfigRuntime.deleteScheduledTask(projectID, task.id);
    const taskKey = buildTaskKey(projectID, task.id);
    clearTimerForKey(taskKey);
    queuedTaskKeys.delete(taskKey);
    taskAccessByKey.delete(taskKey);
    tasksByProject.get(projectID)?.delete(task.id);
    if (result.deleted) {
      try {
        emitProjectMetadataChanged?.(projectID);
      } catch {
      }
      logger.info?.('[ScheduledTasks] deleted task after access revocation', {
        projectID,
        taskID: task.id,
      });
    }
    return result;
  };

  const syncTaskSchedule = async (projectID, task) => {
    if (!task) {
      return;
    }
    const nowMs = Date.now();
    // Decided on the stored task: a save may have changed its schedule since it was read.
    const { task: latest } = await projectConfigRuntime.updateScheduledTaskStateConditionally(
      projectID,
      task.id,
      (stored) => !hasOpenOccurrence(stored),
      (stored) => ({ statePatch: { nextRunAt: computeNextRunAt(stored, nowMs) ?? undefined, updatedAt: nowMs } }),
    );
    if (!latest) return;
    updateInMemoryTask(projectID, latest);
    if (hasOpenOccurrence(latest)) scheduleTask(projectID, latest.id, latest.state.nextRunAt);
  };

  const ensureProjectPath = async (projectID) => {
    if (projectPathByID.has(projectID)) {
      return projectPathByID.get(projectID) || null;
    }

    try {
      const projects = await listProjects();
      const project = projects.find((item) => item?.id === projectID && item?.path);
      if (project?.path) {
        projectPathByID.set(projectID, project.path);
        return project.path;
      }
    } catch {
    }

    return null;
  };

  const interruptionsNamed = new Set();
  /** A run still "running" when this process first sees its project ended with an earlier process. It is not run again. */
  const nameInterruptedRuns = async (projectID) => {
    if (interruptionsNamed.has(projectID)) return;
    for (const task of await projectConfigRuntime.listScheduledTasks(projectID)) {
      const own = () => runningTaskKeys.has(buildTaskKey(projectID, task.id));
      if (task.state?.lastStatus !== 'running' || own()) continue;
      await projectConfigRuntime.updateScheduledTaskStateConditionally(projectID, task.id,
        (latest) => latest.state?.lastStatus === 'running' && latest.state.lastRunAt === task.state.lastRunAt && !own(),
        { statePatch: { lastStatus: 'error', lastError: INTERRUPTED, updatedAt: Date.now() } });
    }
    interruptionsNamed.add(projectID);
  };

  const syncProject = async (projectID) => {
    await ensureProjectPath(projectID);
    await nameInterruptedRuns(projectID);

    const persistedTasks = await projectConfigRuntime.listScheduledTasks(projectID);
    const tasks = [];
    const accessStates = new Map();
    for (const task of persistedTasks) {
      const accessState = await resolveAccessState(projectID, task);
      if (accessState === 'revoked') {
        await deleteRevokedTask(projectID, task);
        continue;
      }
      tasks.push(task);
      accessStates.set(task.id, accessState);
    }
    setProjectTasks(projectID, tasks);
    for (const task of tasks) {
      taskAccessByKey.set(buildTaskKey(projectID, task.id), accessStates.get(task.id));
    }

    for (const task of tasks) {
      // Access that could not be checked now is checked again when the task is due.
      if (['runnable', 'unverified'].includes(taskAccessByKey.get(buildTaskKey(projectID, task.id)))) {
        await syncTaskSchedule(projectID, task);
      }
    }

    return tasks;
  };

  let syncRetryTimer = null;
  const retrySyncLater = () => {
    clearTimeout(syncRetryTimer);
    syncRetryTimer = started && !checkpointHeld
      ? outsideRequests(() => setTimeout(() => { if (started) void ownCheckpointWork(syncOrRetry()); }, WAITING_RETRY_MS))
      : null;
  };

  /** Without the accounts service nobody knows which of the stored projects are in use: their due tasks only say why they wait. */
  const nameTasksWaitingForAccounts = async (activeProjectIDs) => {
    for (const projectID of await projectConfigRuntime.listProjectIDs?.() ?? []) {
      if (activeProjectIDs.has(projectID)) continue;
      for (const task of await projectConfigRuntime.listScheduledTasks(projectID)) {
        if (task.ownerUserId && hasOpenOccurrence(task) && task.state.nextRunAt <= Date.now()) {
          await nameWaiting(projectID, task.id, task.state.nextRunAt, { code: 'scheduled_task_accounts_unreachable' });
        }
      }
    }
  };

  /** One project that cannot be read, or accounts out of reach, does not keep the others from their timers. */
  const syncAllProjects = async () => {
    const failures = [];
    const projects = await listProjects();
    const activeProjectIDs = new Set();
    projectPathByID.clear();
    for (const project of projects) {
      if (!project?.id || !project?.path) {
        continue;
      }
      activeProjectIDs.add(project.id);
      projectPathByID.set(project.id, project.path);
    }

    let accountsReached = true;
    if (typeof listManagedProjectIDs === 'function') {
      try {
        const managedProjectIDs = await listManagedProjectIDs();
        for (const projectID of Array.isArray(managedProjectIDs) ? managedProjectIDs : []) {
          if (typeof projectID === 'string' && projectID.trim()) {
            activeProjectIDs.add(projectID.trim());
          }
        }
      } catch (error) {
        accountsReached = false;
        failures.push(error);
      }
    }

    if (accountsReached) {
      for (const existingProjectID of Array.from(tasksByProject.keys())) {
        if (!activeProjectIDs.has(existingProjectID)) {
          clearProjectTimers(existingProjectID);
          tasksByProject.delete(existingProjectID);
        }
      }
    } else {
      await nameTasksWaitingForAccounts(activeProjectIDs).catch((error) => failures.push(error));
    }

    for (const projectID of activeProjectIDs) {
      await syncProject(projectID).catch((error) => failures.push(error));
    }
    if (failures.length > 0) throw failures[0];
  };

  const syncOrRetry = async () => {
    try {
      await syncAllProjects();
    } catch (error) {
      logger.warn?.('[ScheduledTasks] not every task has its time yet; trying again in a minute', {
        code: error?.code || 'scheduled_task_status_unverified', message: error?.message });
      retrySyncLater();
    }
  };

  const queueTaskRun = (projectID, taskID, reason, scheduledFor) => {
    const taskKey = buildTaskKey(projectID, taskID);
    if (queuedTaskKeys.has(taskKey) || runningTaskKeys.has(taskKey)) {
      return;
    }
    queuedTaskKeys.add(taskKey);
    queue.push({ projectID, taskID, reason, scheduledFor });
  };

  const canRunTask = (projectID) => {
    if (runningGlobalCount >= maxGlobalConcurrency) {
      return false;
    }
    const projectRunning = runningCountByProject.get(projectID) || 0;
    return projectRunning < maxProjectConcurrency;
  };

  const buildPromptAsyncPayload = (task) => ({
    model: {
      providerID: task.execution.providerID,
      modelID: task.execution.modelID,
    },
    ...(task.execution.agent ? { agent: task.execution.agent } : {}),
    ...(task.execution.variant ? { variant: task.execution.variant } : {}),
    parts: [
      {
        type: 'text',
        text: task.execution.prompt,
      },
    ],
  });

  const buildCommandPayload = (task, parsed) => ({
    command: parsed.command,
    arguments: parsed.arguments,
    ...(task.execution.agent ? { agent: task.execution.agent } : {}),
    model: `${task.execution.providerID}/${task.execution.modelID}`,
    ...(task.execution.variant ? { variant: task.execution.variant } : {}),
  });

  /**
   * Native session operations through the application client; prompt and
   * command bodies go through its admission owner.
   * @param {{ sessions: { create: Function, remove: Function }, prompts: { prompt: Function, command: Function },
   *   catalog: { commands: Function } }} client
   */
  const createTaskSessionOps = (client) => ({
    async createSession({ projectPath, title }) {
      const session = await client.sessions.create({ directory: projectPath, title }, { directory: projectPath });
      return session?.id;
    },
    async deleteSession({ projectPath, sessionID }) {
      await client.sessions.remove(sessionID, { directory: projectPath, allowNotFound: true });
    },
    async runCommandIfApplicable({ projectPath, sessionID, task }) {
      const parsed = parseScheduledCommandPrompt(task?.execution?.prompt);
      if (!parsed) {
        return false;
      }
      const commands = await client.catalog.commands({ directory: projectPath });
      if (!commands.some((command) => command?.name === parsed.command)) {
        if (isAbsolutePath(parsed.command)) return false;
        throw new Error(`This project has no command "/${parsed.command}", so the task did not run. Add the command again or change the task.`);
      }
      await client.prompts.command(sessionID, buildCommandPayload(task, parsed), { directory: projectPath });
      return true;
    },
    async prompt({ projectPath, sessionID, task }) {
      await client.prompts.prompt(sessionID, buildPromptAsyncPayload(task), { directory: projectPath });
    },
  });

  const taskAuthority = (projectID, task, directory) => ({ projectID, taskID: task.id, directory,
    ownerUserId: task.ownerUserId, branchName: task.target?.branchName });

  /** Everything that can refuse or delay a run while no session exists: where it runs, whether OpenCode is there, its authority. */
  const prepareRun = async (projectID, task) => {
    const executionContext = task.ownerUserId && typeof resolveTaskExecutionContext === 'function'
      ? await resolveTaskExecutionContext({
          ownerUserId: task.ownerUserId,
          projectId: projectID,
          branchName: task.target?.branchName,
          taskId: task.id,
        })
      : null;
    if (task.ownerUserId && !executionContext?.directory) {
      throw Object.assign(new Error('scheduled task owner or branch target is unavailable'), { code: 'scheduled_task_accounts_off' });
    }
    const projectPath = executionContext?.directory || await ensureProjectPath(projectID);
    if (!projectPath) {
      throw new Error('project path is unavailable');
    }
    const projectState = typeof getProjectState === 'function' ? await getProjectState(projectPath) : 'open';
    if (projectState !== 'open') return { projectPath, projectState };

    if (typeof waitForOpenCodeReady === 'function') {
      await waitForOpenCodeReady(10_000, 250);
    }
    await assertTaskAuthority?.(taskAuthority(projectID, task, projectPath));
    return { projectPath, projectState };
  };

  const runPreparedTask = async (projectID, task, reason, projectPath, grant) => {
    const startedAt = Date.now();
    const title = formatScheduledSessionTitle(task, startedAt);

    // Recheck after readiness and target resolution, before any session exists.
    resolveOpenCodeGeneration(openCodeClient);
    const ops = createTaskSessionOps(openCodeClient);

    let sessionID;
    try {
      sessionID = await ops.createSession({ projectPath, title });
    } catch (error) {
      throw isUnreachable(error) ? givenBack(error) : error;
    }
    if (!sessionID) {
      throw new Error('failed to create session');
    }

    if (task.ownerUserId) {
      try {
        if (typeof recordTaskSessionOwnership !== 'function') {
          throw new Error('scheduled task session ownership is unavailable');
        }
        await recordTaskSessionOwnership({
          ownerUserId: task.ownerUserId,
          projectId: projectID,
          branchName: task.target?.branchName,
          sessionId: sessionID,
        });
      } catch (error) {
        await ops.deleteSession({ projectPath, sessionID }).catch(() => {});
        throw isUnreachable(error) ? givenBack(error) : error;
      }
    }

    try {
      emitTaskRunEvent?.({
        projectID,
        taskID: task.id,
        ranAt: startedAt,
        status: 'running',
        sessionID,
        ownerUserId: task.ownerUserId || null,
      });
    } catch {
    }

    try {
      const executedAsCommand = await ops.runCommandIfApplicable({
        projectPath,
        sessionID,
        task,
      });
      if (!executedAsCommand) {
        await ops.prompt({
          projectPath,
          sessionID,
          task,
        });
      }
    } catch (error) {
      // Refused before anything was sent: the empty session goes again.
      if (!grant || grant.mayHaveSent()) throw error;
      await ops.deleteSession({ projectPath, sessionID }).catch(() => {});
      throw isUnreachable(error) ? givenBack(error) : error;
    }

    const finishedAt = Date.now();
    return {
      sessionID,
      durationMs: Math.max(0, finishedAt - startedAt),
      reason,
      startedAt,
      finishedAt,
    };
  };

  const runTaskWithWatchdog = (projectID, task, reason, projectPath) => (typeof withTaskAuthority === 'function'
    ? withTaskAuthority(taskAuthority(projectID, task, projectPath), (grant) => runPreparedTask(projectID, task, reason, projectPath, grant))
    : runPreparedTask(projectID, task, reason, projectPath));

  const releaseRunningSlot = (projectID, taskKey) => {
    runningTaskKeys.delete(taskKey);
    runningGlobalCount = Math.max(0, runningGlobalCount - 1);
    const nextProjectCount = Math.max(0, (runningCountByProject.get(projectID) || 1) - 1);
    if (nextProjectCount === 0) {
      runningCountByProject.delete(projectID);
    } else {
      runningCountByProject.set(projectID, nextProjectCount);
    }
  };

  /** Also a time that came during the run just ended: its timer found the task busy, and nothing has claimed it. */
  const rearmOpenOccurrence = (projectID, task) => {
    if (started && hasOpenOccurrence(task)) scheduleTask(projectID, task.id, task.state.nextRunAt);
  };

  const persistTerminalState = async (projectID, taskID, statePatch) => {
    let lastError;
    for (let attempt = 0; attempt < 2; attempt += 1) {
      try {
        return await projectConfigRuntime.updateScheduledTaskState(projectID, taskID, statePatch);
      } catch (error) {
        lastError = error;
      }
    }
    throw lastError;
  };

  const waitingProjectIDs = new Set();
  /** Says on the task why this occurrence has not started, unless the task was changed since. */
  const nameWaiting = async (projectID, taskID, scheduledFor, error) => {
    const reason = NOT_YET.get(error.code) ?? (isUnreachable(error.cause ?? error) ? 'OpenCode or the accounts service does not answer.' : safeErrorMessage(error));
    const lastError = `This task is waiting: ${reason}`;
    const result = await projectConfigRuntime.updateScheduledTaskStateConditionally(projectID, taskID,
      (latest) => latest.enabled && latest.state?.nextRunAt === scheduledFor && latest.state?.lastError !== lastError,
      { statePatch: { lastError, updatedAt: Date.now() } });
    if (!result.updated) return;
    updateInMemoryTask(projectID, result.task);
    // An open list reads its tasks again.
    emitTaskRunEvent?.({ projectID, taskID, ranAt: Date.now(), status: 'error', ownerUserId: result.task.ownerUserId || null });
  };
  /** The occurrence stays due and unclaimed. The task says why, and the same occurrence is tried again. */
  const waitForAnotherTry = async (projectID, taskID, scheduledFor, error) => {
    try {
      await nameWaiting(projectID, taskID, scheduledFor, error);
    } catch {
      // The reason is only shown; the next try does not depend on it.
    }
    // Changed or removed meanwhile: its own timer is already set.
    const task = tasksByProject.get(projectID)?.get(taskID);
    if (started && task?.enabled && task.state?.nextRunAt === scheduledFor) scheduleTask(projectID, taskID, scheduledFor, WAITING_RETRY_MS);
    return { ok: false, skipped: true };
  };
  const resumeWaitingProjects = async () => {
    if (!started) return;
    for (const projectID of [...waitingProjectIDs]) {
      waitingProjectIDs.delete(projectID);
      await syncProject(projectID);
    }
  };

  const claimScheduledOccurrence = async (projectID, taskID, scheduledFor) => {
    if (!Number.isFinite(scheduledFor) || scheduledFor < 0) {
      return { updated: false, task: null, tasks: [] };
    }

    const claimAt = Date.now();
    let before;
    const claim = await projectConfigRuntime.updateScheduledTaskStateConditionally(
      projectID,
      taskID,
      (latestTask) => (
        latestTask.enabled
        && latestTask.state?.nextRunAt === scheduledFor
        && latestTask.state?.lastScheduledFor !== scheduledFor
        && scheduledFor <= claimAt + TASK_DUE_SLACK_MS
      ),
      (latestTask) => {
        before = latestTask;
        const oneTime = latestTask.schedule?.kind === 'once';
        const nextRunAt = oneTime ? null : computeNextRunAt(latestTask, claimAt);
        return {
          ...(oneTime ? { enabled: false } : {}),
          statePatch: {
            lastScheduledFor: scheduledFor,
            lastRunAt: claimAt,
            lastStatus: 'running',
            lastError: undefined,
            nextRunAt: Number.isFinite(nextRunAt) && nextRunAt > claimAt
              ? nextRunAt
              : undefined,
            updatedAt: claimAt,
          },
        };
      },
    );
    return { ...claim, before };
  };

  /** Gives a claimed occurrence back when nothing was sent for it, unless the task was changed or run since. */
  const releaseClaim = async (projectID, claim) => {
    const { task: claimed, before } = claim;
    const same = (latest, key) => JSON.stringify(latest[key]) === JSON.stringify(claimed[key]);
    const result = await projectConfigRuntime.updateScheduledTaskStateConditionally(projectID, claimed.id,
      (latest) => latest.state?.lastStatus === 'running'
        && ['lastScheduledFor', 'lastRunAt', 'nextRunAt'].every((key) => latest.state[key] === claimed.state[key])
        && ['enabled', 'schedule', 'execution', 'ownerUserId', 'target'].every((key) => same(latest, key)),
      { enabled: before.enabled, statePatch: {
        lastScheduledFor: before.state?.lastScheduledFor, nextRunAt: before.state?.nextRunAt, lastRunAt: before.state?.lastRunAt,
        lastStatus: before.state?.lastStatus, lastError: before.state?.lastError, updatedAt: Date.now(),
      } });
    if (result.updated) updateInMemoryTask(projectID, result.task);
    return result.updated;
  };

  const recordClaimFailure = async (projectID, taskID, scheduledFor, error) => {
    const failedAt = Date.now();
    try {
      const result = await projectConfigRuntime.updateScheduledTaskStateConditionally(
        projectID,
        taskID,
        (latestTask) => (
          latestTask.enabled
          && latestTask.state?.nextRunAt === scheduledFor
          && latestTask.state?.lastScheduledFor !== scheduledFor
        ),
        {
          statePatch: {
            lastRunAt: failedAt,
            lastStatus: 'error',
            lastError: safeErrorMessage(error),
            updatedAt: failedAt,
          },
        },
      );
      if (result.task) {
        updateInMemoryTask(projectID, result.task);
      }
    } catch {
      // The original lock/acquisition error remains the actionable failure.
    }
  };

  const runTask = admitCheckpointWork((...args) => outsideRequests(async (projectID, taskID, reason, scheduledFor) => {
    const taskMap = tasksByProject.get(projectID);
    const initialTask = taskMap?.get(taskID);
    if (!initialTask || !initialTask.enabled) {
      return { ok: false, skipped: true };
    }

    const accessState = await resolveAccessState(projectID, initialTask);
    taskAccessByKey.set(buildTaskKey(projectID, taskID), accessState);
    if (accessState === 'revoked') {
      await deleteRevokedTask(projectID, initialTask);
      return { ok: false, skipped: true, revoked: true };
    }
    if (accessState !== 'runnable') {
      if (reason === 'scheduled' && accessState === 'unverified') await waitForAnotherTry(projectID, taskID, scheduledFor, { code: 'scheduled_task_accounts_unreachable' });
      return { ok: false, skipped: true, accessState };
    }

    // While the project is not open the occurrence stays due and unclaimed; the start that opens it runs it.
    let prepared, refusal;
    try {
      prepared = await prepareRun(projectID, initialTask);
    } catch (error) {
      if (reason === 'scheduled' && !REFUSALS.has(error?.code)) return waitForAnotherTry(projectID, taskID, scheduledFor, error);
      refusal = error;
    }
    const projectState = prepared?.projectState ?? 'open';
    if (reason === 'scheduled' && projectState !== 'open') {
      waitingProjectIDs.add(projectID);
      return { ok: false, skipped: true };
    }
    if (projectState === 'left-out') {
      const { code, message: error } = projectLeftOutError(getProjectFault?.(prepared.projectPath));
      return { ok: false, code, error };
    }

    const taskKey = buildTaskKey(projectID, taskID);
    if (runningTaskKeys.has(taskKey)) {
      return { ok: false, running: true };
    }

    runningTaskKeys.add(taskKey);
    runningGlobalCount += 1;
    runningCountByProject.set(projectID, (runningCountByProject.get(projectID) || 0) + 1);

    try {
      let task = initialTask;
      let claim;
      const runStartedAt = Date.now();

      if (reason === 'scheduled') {
        try {
          claim = await claimScheduledOccurrence(projectID, taskID, scheduledFor);
        } catch (error) {
          await recordClaimFailure(projectID, taskID, scheduledFor, error);
          return {
            ok: false,
            status: 'error',
            error: safeErrorMessage(error),
          };
        }

        if (!claim.updated || !claim.task) {
          if (claim.task) {
            updateInMemoryTask(projectID, claim.task);
            rearmOpenOccurrence(projectID, claim.task);
          }
          return { ok: false, skipped: true, task: claim.task || null };
        }
        task = claim.task;
        updateInMemoryTask(projectID, task);
      } else {
        const runningResult = await projectConfigRuntime.updateScheduledTaskState(projectID, taskID, {
          lastRunAt: runStartedAt,
          lastStatus: 'running',
          lastError: undefined,
          updatedAt: runStartedAt,
        });
        if (!runningResult.task) {
          return { ok: false, skipped: true };
        }
        task = runningResult.task;
        updateInMemoryTask(projectID, task);
      }

      let status = 'success';
      let sessionID;
      let durationMs = 0;
      let errorMessage;

      try {
        // Keep the original operation after a watchdog timeout releases its
        // display/concurrency slot; that timeout does not stop its writes.
        if (refusal) throw refusal;
        const runPromise = ownCheckpointWork(runTaskWithWatchdog(projectID, task, reason, prepared.projectPath));
        let timeoutID;
        const timeoutPromise = new Promise((_, reject) => {
          timeoutID = setTimeout(() => {
            reject(new Error('scheduled task run timed out'));
          }, maxRunDurationMs);
        });

        const result = await Promise.race([runPromise, timeoutPromise]).finally(() => {
          if (timeoutID) {
            clearTimeout(timeoutID);
          }
        });
        sessionID = result.sessionID;
        durationMs = result.durationMs;
        logger.info?.(
          '[ScheduledTasks] run completed',
          { projectID, taskID, status, reason, sessionID, durationMs },
        );
      } catch (error) {
        if (error?.notStarted && claim && await releaseClaim(projectID, claim).catch(() => false)) {
          return await waitForAnotherTry(projectID, taskID, scheduledFor, error);
        }
        status = 'error';
        errorMessage = safeErrorMessage(error);
        logger.warn?.('[ScheduledTasks] run failed', {
          projectID,
          taskID,
          reason,
          status,
          error: errorMessage,
        });
      }

      const finishedAt = Date.now();
      if (!durationMs) {
        durationMs = Math.max(0, finishedAt - runStartedAt);
      }
      const statePatch = {
        lastStatus: status,
        lastDurationMs: durationMs,
        lastError: status === 'error' ? errorMessage : undefined,
        lastSessionId: status === 'success' ? sessionID : undefined,
        updatedAt: finishedAt,
      };

      let stateTask = task;
      let persistError;
      try {
        const stateResult = await persistTerminalState(projectID, taskID, statePatch);
        if (stateResult.task) {
          stateTask = stateResult.task;
          updateInMemoryTask(projectID, stateTask);
        }
      } catch (error) {
        checkpointFailed = true;
        persistError = safeErrorMessage(error);
        logger.warn?.('[ScheduledTasks] terminal state persistence failed', {
          projectID,
          taskID,
          reason,
          persistError,
        });
      }

      rearmOpenOccurrence(projectID, stateTask);

      try {
        emitTaskRunEvent?.({
          projectID,
          taskID,
          ranAt: finishedAt,
          status,
          ...(sessionID ? { sessionID } : {}),
          ownerUserId: task.ownerUserId || null,
        });
      } catch {
      }

      return {
        ok: status === 'success',
        status,
        sessionID,
        task: stateTask || null,
        error: errorMessage,
        ...(persistError ? { persistError } : {}),
      };
    } finally {
      releaseRunningSlot(projectID, taskKey);
    }
  }, ...args));

  const pumpQueue = () => {
    if (!started) {
      return;
    }

    let consumed = false;
    for (let index = 0; index < queue.length; index += 1) {
      const item = queue[index];
      if (!canRunTask(item.projectID)) {
        continue;
      }

      queue.splice(index, 1);
      index -= 1;

      const taskKey = buildTaskKey(item.projectID, item.taskID);
      queuedTaskKeys.delete(taskKey);
      consumed = true;

      void runTask(item.projectID, item.taskID, item.reason, item.scheduledFor).finally(() => {
        pumpQueue();
      });
    }

    if (!consumed && queue.length > 0) {
      return;
    }
  };

  const runNow = async (projectID, taskID) => {
    const taskKey = buildTaskKey(projectID, taskID);
    if (runningTaskKeys.has(taskKey) || manualTaskKeys.has(taskKey)) {
      return {
        ok: false,
        running: true,
        error: 'task is already running',
      };
    }
    if (queuedTaskKeys.has(taskKey)) {
      return {
        ok: false,
        queued: true,
        error: 'task is already queued',
      };
    }

    // From the first moment: the checks before a run can take seconds.
    manualTaskKeys.add(taskKey);
    try { return await runTask(projectID, taskID, 'manual'); } finally { manualTaskKeys.delete(taskKey); }
  };

  const start = async () => {
    if (started) {
      return;
    }
    started = true;
    await syncOrRetry();
  };

  const removeTasksForRevokedAccess = async ({ projectID, ownerUserId, branchNames } = {}) => {
    const projectIDs = typeof projectID === 'string' && projectID.trim()
      ? [projectID.trim()]
      : Array.from(tasksByProject.keys());
    const deletedTaskIds = [];
    for (const currentProjectID of projectIDs) {
      const result = await projectConfigRuntime.deleteScheduledTasksForOwner(
        currentProjectID,
        ownerUserId,
        Array.isArray(branchNames) ? { branchNames } : {},
      );
      deletedTaskIds.push(...result.deletedTaskIds);
      await syncProject(currentProjectID);
      if (result.deletedCount > 0) {
        try {
          emitProjectMetadataChanged?.(currentProjectID);
        } catch {
        }
      }
    }
    return { deletedCount: deletedTaskIds.length, deletedTaskIds };
  };

  const stop = () => {
    if (!started) {
      return;
    }
    started = false;
    for (const timer of timersByTaskKey.values()) {
      clearTimeout(timer);
    }
    timersByTaskKey.clear();
    clearTimeout(syncRetryTimer);
    queuedTaskKeys.clear();
    queue.length = 0;
  };

  const getStatus = () => {
    let enabledCount = 0;
    let pendingCount = 0;
    const nowMs = Date.now();
    for (const [projectID, taskMap] of tasksByProject.entries()) {
      for (const task of taskMap.values()) {
        if (task?.enabled) {
          enabledCount += 1;
          if (
            taskAccessByKey.get(buildTaskKey(projectID, task.id)) === 'runnable'
            && Number.isFinite(computeNextRunAt(task, nowMs))
          ) {
            pendingCount += 1;
          }
        }
      }
    }

    const runningCount = runningTaskKeys.size;
    return {
      hasEnabledScheduledTasks: enabledCount > 0,
      hasPendingScheduledTasks: pendingCount > 0,
      hasRunningScheduledTasks: runningCount > 0,
      enabledScheduledTasksCount: enabledCount,
      pendingScheduledTasksCount: pendingCount,
      runningScheduledTasksCount: runningCount,
      verified: !accessVerificationFailed,
    };
  };

  const refreshStatus = async () => {
    accessVerificationFailed = false;
    try {
      await syncAllProjects();
    } catch (error) {
      accessVerificationFailed = true;
      logger.warn?.('[ScheduledTasks] status refresh failed', {
        code: error?.code || 'scheduled_task_status_unverified',
      });
    }
    return getStatus();
  };

  return {
    start: admitCheckpointWork(start),
    stop,
    syncAllProjects: admitCheckpointWork(syncAllProjects),
    syncProject: admitCheckpointWork(syncProject),
    resumeWaitingProjects: admitCheckpointWork(resumeWaitingProjects),
    removeTasksForRevokedAccess: admitCheckpointWork(removeTasksForRevokedAccess),
    runNow: admitCheckpointWork(runNow),
    getStatus,
    refreshStatus: admitCheckpointWork(refreshStatus),
    holdForCheckpoint() {
      checkpointHeld = true;
      stop();
      if (checkpointWork.size || checkpointFailed) {
        throw Object.assign(new Error('bundle_scheduled_tasks_unsettled'), { code: 'bundle_scheduled_tasks_unsettled' });
      }
    },
  };
};
