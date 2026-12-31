import { describe, expect, it } from 'vitest';
import os from 'os';
import path from 'path';
import fsPromises, { mkdtemp, rm, readFile, writeFile } from 'fs/promises';
import { createProjectConfigRuntime } from './project-config.js';

const createRuntime = async () => {
  const tempRoot = await mkdtemp(path.join(os.tmpdir(), 'oc-scheduled-project-config-'));
  const runtime = createProjectConfigRuntime({
    fsPromises,
    path,
    projectsDirPath: tempRoot,
    createTaskID: () => 'task-fixed-id',
  });
  return {
    runtime,
    tempRoot,
    cleanup: async () => {
      await rm(tempRoot, { recursive: true, force: true });
    },
  };
};

describe('project-config runtime', () => {
  it('creates and persists a scheduled task', async () => {
    const { runtime, cleanup } = await createRuntime();
    try {
      const result = await runtime.upsertScheduledTask('project-test', {
        name: 'Nightly digest',
        enabled: true,
        schedule: {
          kind: 'daily',
          time: '09:30',
          timezone: 'UTC',
        },
        execution: {
          prompt: 'Summarize repository changes',
          providerID: 'openai',
          modelID: 'gpt-4.1',
        },
      });

      expect(result.created).toBe(true);
      expect(result.task.id).toBe('task-fixed-id');
      const reloaded = await runtime.listScheduledTasks('project-test');
      expect(reloaded).toHaveLength(1);
      expect(reloaded[0].name).toBe('Nightly digest');
      expect(reloaded[0].schedule.timezone).toBe('UTC');
      expect(reloaded[0].schedule.times).toEqual(['09:30']);
    } finally {
      await cleanup();
    }
  });

  it('rejects invalid cron expressions', async () => {
    const { runtime, cleanup } = await createRuntime();
    try {
      await expect(runtime.upsertScheduledTask('project-test', {
        name: 'Invalid cron task',
        enabled: true,
        schedule: {
          kind: 'cron',
          cron: 'invalid cron',
          timezone: 'UTC',
        },
        execution: {
          prompt: 'Run checks',
          providerID: 'openai',
          modelID: 'gpt-4.1',
        },
      })).rejects.toThrow('schedule.cron is invalid');
    } finally {
      await cleanup();
    }
  });

  it('preserves unknown project config keys when writing scheduled tasks', async () => {
    const { runtime, cleanup } = await createRuntime();
    try {
      const projectID = 'path_preserve';
      const filePath = path.join(runtime.resolveProjectConfigPath(projectID));
      await writeFile(
        filePath,
        JSON.stringify({
          projectNotes: 'hello notes',
          projectTodos: [{ id: 't1', text: 'buy milk', completed: false, createdAt: 1 }],
          projectActions: [{ id: 'a1', name: 'Run', command: 'bun run dev' }],
          projectActionsPrimaryId: 'a1',
          'setup-worktree': ['bun install'],
          projectPlanFiles: [{ id: 'p1', path: '/tmp/plans/p1.md', createdAt: 2 }],
          projectPath: '/tmp/demo',
        }, null, 2),
        'utf8',
      );

      await runtime.upsertScheduledTask(projectID, {
        name: 'nightly',
        enabled: true,
        schedule: { kind: 'daily', time: '09:00', timezone: 'UTC' },
        execution: { prompt: 'run', providerID: 'openai', modelID: 'gpt-4.1' },
      });

      const raw = JSON.parse(await readFile(filePath, 'utf8'));
      expect(raw.projectNotes).toBe('hello notes');
      expect(raw.projectTodos).toEqual([{ id: 't1', text: 'buy milk', completed: false, createdAt: 1 }]);
      expect(raw.projectActions).toHaveLength(1);
      expect(raw.projectActionsPrimaryId).toBe('a1');
      expect(raw['setup-worktree']).toEqual(['bun install']);
      expect(raw.projectPlanFiles).toEqual([{ id: 'p1', path: '/tmp/plans/p1.md', createdAt: 2 }]);
      expect(raw.projectPath).toBe('/tmp/demo');
      expect(raw.scheduledTasks).toHaveLength(1);
      expect(raw.version).toBe(2);
    } finally {
      await cleanup();
    }
  });

  it('atomically deletes only the requested owner and branches', async () => {
    const { runtime, cleanup } = await createRuntime();
    try {
      const projectID = 'project-owner-cleanup';
      const filePath = runtime.resolveProjectConfigPath(projectID);
      await writeFile(filePath, JSON.stringify({
        futureKey: { preserve: true },
        scheduledTasks: [
          {
            id: 'owner-main', name: 'Main', enabled: true,
            schedule: { kind: 'daily', time: '09:00', timezone: 'UTC' },
            execution: { prompt: 'run', providerID: 'openai', modelID: 'gpt-4.1' },
            ownerUserId: 'owner-1', target: { branchName: 'main' }, state: {},
          },
          {
            id: 'owner-release', name: 'Release', enabled: true,
            schedule: { kind: 'daily', time: '10:00', timezone: 'UTC' },
            execution: { prompt: 'run', providerID: 'openai', modelID: 'gpt-4.1' },
            ownerUserId: 'owner-1', target: { branchName: 'release' }, state: {},
          },
          {
            id: 'other-main', name: 'Other', enabled: true,
            schedule: { kind: 'daily', time: '11:00', timezone: 'UTC' },
            execution: { prompt: 'run', providerID: 'openai', modelID: 'gpt-4.1' },
            ownerUserId: 'owner-2', target: { branchName: 'main' }, state: {},
          },
        ],
      }), 'utf8');

      const result = await runtime.deleteScheduledTasksForOwner(
        projectID,
        'owner-1',
        { branchNames: ['main'] },
      );

      expect(result.deletedCount).toBe(1);
      expect(result.deletedTaskIds).toEqual(['owner-main']);
      expect(result.tasks.map((task) => task.id)).toEqual(['owner-release', 'other-main']);
      const raw = JSON.parse(await readFile(filePath, 'utf8'));
      expect(raw.futureKey).toEqual({ preserve: true });
      expect(raw.scheduledTasks.map((task) => task.id)).toEqual(['owner-release', 'other-main']);
    } finally {
      await cleanup();
    }
  });

  it('persists server-controlled task ownership and branch targets compatibly', async () => {
    const { runtime, cleanup } = await createRuntime();
    try {
      const created = await runtime.upsertScheduledTask('project-test', {
        name: 'Developer digest',
        schedule: { kind: 'daily', time: '09:00', timezone: 'UTC' },
        execution: { prompt: 'summarize', providerID: 'openai', modelID: 'gpt-4.1' },
        ownerUserId: 'client-spoof',
        target: { branchName: 'client-spoof' },
      }, { ownerUserId: 'user-1', targetBranchName: 'dev' });

      expect(created.task).toMatchObject({ ownerUserId: 'user-1', target: { branchName: 'dev' } });
      const updated = await runtime.upsertScheduledTask('project-test', {
        ...created.task,
        name: 'Updated digest',
      });
      expect(updated.task).toMatchObject({ ownerUserId: 'user-1', target: { branchName: 'dev' } });
    } finally {
      await cleanup();
    }
  });

  it('accepts one-time schedule with date and time', async () => {
    const { runtime, cleanup } = await createRuntime();
    try {
      const result = await runtime.upsertScheduledTask('project-test', {
        name: 'One-time review',
        enabled: true,
        schedule: {
          kind: 'once',
          date: '2026-04-20',
          time: '13:45',
          timezone: 'Europe/Kyiv',
        },
        execution: {
          prompt: 'Create a release summary',
          providerID: 'openai',
          modelID: 'gpt-4.1',
        },
      });

      expect(result.task.schedule.kind).toBe('once');
      expect(result.task.schedule.date).toBe('2026-04-20');
      expect(result.task.schedule.time).toBe('13:45');
      expect(result.task.schedule.timezone).toBe('Europe/Kyiv');
    } finally {
      await cleanup();
    }
  });

  it('keeps evidence checkpoints default-off and preserves unrelated project config', async () => {
    const { runtime, cleanup } = await createRuntime();
    try {
      const projectID = 'project-evidence';
      const filePath = runtime.resolveProjectConfigPath(projectID);
      await writeFile(filePath, JSON.stringify({
        projectNotes: 'keep me',
        customFutureField: { enabled: true },
      }), 'utf8');

      expect(await runtime.getEvidenceCheckpoints(projectID)).toEqual({ enabled: false });
      expect(await runtime.setEvidenceCheckpoints(projectID, { enabled: true })).toEqual({ enabled: true });
      expect(await runtime.getEvidenceCheckpoints(projectID)).toEqual({ enabled: true });

      const saved = JSON.parse(await readFile(filePath, 'utf8'));
      expect(saved.evidenceCheckpoints).toEqual({ enabled: true });
      expect(saved.projectNotes).toBe('keep me');
      expect(saved.customFutureField).toEqual({ enabled: true });
    } finally {
      await cleanup();
    }
  });

  it('normalizes lastScheduledFor without changing the version-2 format', async () => {
    const { runtime, cleanup } = await createRuntime();
    try {
      const result = await runtime.upsertScheduledTask('project-test', {
        name: 'Claimed task',
        enabled: true,
        schedule: { kind: 'daily', time: '09:00', timezone: 'UTC' },
        execution: { prompt: 'run', providerID: 'openai', modelID: 'gpt-4.1' },
      });
      const claimed = await runtime.updateScheduledTaskState('project-test', result.task.id, { lastScheduledFor: 123.6 });

      expect(claimed.task.state.lastScheduledFor).toBe(124);
      const saved = JSON.parse(await readFile(runtime.resolveProjectConfigPath('project-test'), 'utf8'));
      expect(saved.version).toBe(2);
      expect(saved.scheduledTasks[0].state.lastScheduledFor).toBe(124);
    } finally {
      await cleanup();
    }
  });

  it('keeps what the runs wrote when a person saves, and drops the next time when the schedule changes', async () => {
    const { runtime, cleanup } = await createRuntime();
    try {
      const save = (task) => runtime.upsertScheduledTask('project-test', { name: 'Task', enabled: true,
        schedule: { kind: 'daily', time: '09:00', timezone: 'UTC' },
        execution: { prompt: 'run', providerID: 'openai', modelID: 'gpt-4.1' }, ...task }).then((result) => result.task);
      const { id, state: fresh } = await save({ state: { nextRunAt: 5, lastScheduledFor: 6, lastStatus: 'success' } });
      expect([fresh.nextRunAt, fresh.lastScheduledFor, fresh.lastStatus]).toEqual([undefined, undefined, 'idle']);

      const runs = { nextRunAt: 500, lastScheduledFor: 400, lastStatus: 'success', lastSessionId: 'ses_1', lastError: 'waiting' };
      await runtime.updateScheduledTaskState('project-test', id, runs);
      expect((await save({ id, name: 'Other', state: { nextRunAt: 400, lastStatus: 'idle' } })).state).toMatchObject(runs);

      const moved = (await save({ id, schedule: { kind: 'daily', time: '10:00', timezone: 'UTC' }, state: runs })).state;
      expect(moved).toMatchObject({ lastScheduledFor: 400, lastStatus: 'success', lastSessionId: 'ses_1' });
      expect([moved.nextRunAt, moved.lastError]).toEqual([undefined, undefined]);
      expect(await runtime.listProjectIDs()).toEqual(['project-test']);
    } finally {
      await cleanup();
    }
  });

  it('serializes independent runtime mutations without losing task or evidence state', async () => {
    const { runtime: firstRuntime, tempRoot, cleanup } = await createRuntime();
    const secondRuntime = createProjectConfigRuntime({
      fsPromises,
      path,
      projectsDirPath: tempRoot,
      createTaskID: () => 'second-task-id',
    });
    try {
      await Promise.all([
        firstRuntime.upsertScheduledTask('shared-project', {
          id: 'first-task',
          name: 'First task',
          enabled: true,
          schedule: { kind: 'daily', time: '09:00', timezone: 'UTC' },
          execution: { prompt: 'first', providerID: 'openai', modelID: 'gpt-4.1' },
        }),
        secondRuntime.upsertScheduledTask('shared-project', {
          id: 'second-task',
          name: 'Second task',
          enabled: true,
          schedule: { kind: 'weekly', times: ['10:00'], weekdays: [1], timezone: 'UTC' },
          execution: { prompt: 'second', providerID: 'openai', modelID: 'gpt-4.1' },
        }),
        secondRuntime.setEvidenceCheckpoints('shared-project', { enabled: true }),
      ]);

      const tasks = await firstRuntime.listScheduledTasks('shared-project');
      expect(tasks.map((task) => task.id).sort()).toEqual(['first-task', 'second-task']);
      expect(await firstRuntime.getEvidenceCheckpoints('shared-project')).toEqual({ enabled: true });
    } finally {
      await cleanup();
    }
  });

  it('allows only one conditional occurrence claim across independent runtimes', async () => {
    const { runtime: firstRuntime, tempRoot, cleanup } = await createRuntime();
    const secondRuntime = createProjectConfigRuntime({
      fsPromises,
      path,
      projectsDirPath: tempRoot,
      createTaskID: () => 'unused',
    });
    try {
      await firstRuntime.upsertScheduledTask('shared-project', {
        id: 'task-to-claim',
        name: 'Claim once',
        enabled: true,
        schedule: { kind: 'daily', time: '09:00', timezone: 'UTC' },
        execution: { prompt: 'run', providerID: 'openai', modelID: 'gpt-4.1' },
      });
      await firstRuntime.updateScheduledTaskState('shared-project', 'task-to-claim', { nextRunAt: 500 });

      const claim = (runtime) => runtime.updateScheduledTaskStateConditionally(
        'shared-project',
        'task-to-claim',
        (task) => task.state.nextRunAt === 500 && task.state.lastScheduledFor !== 500,
        { statePatch: { lastScheduledFor: 500, lastStatus: 'running' } },
      );
      const results = await Promise.all([claim(firstRuntime), claim(secondRuntime)]);

      expect(results.filter((result) => result.updated)).toHaveLength(1);
      expect((await firstRuntime.listScheduledTasks('shared-project'))[0].state.lastScheduledFor).toBe(500);
    } finally {
      await cleanup();
    }
  });

  it('releases the in-process chain after a cross-process lock timeout', async () => {
    const { tempRoot, cleanup } = await createRuntime();
    let currentTime = 0;
    const runtime = createProjectConfigRuntime({
      fsPromises,
      path,
      projectsDirPath: tempRoot,
      projectLockOptions: {
        timeoutMs: 2,
        retryMs: 1,
        now: () => currentTime,
        wait: async (milliseconds) => { currentTime += milliseconds; },
        isProcessAlive: () => true,
      },
    });
    const lockPath = `${runtime.resolveProjectConfigPath('locked-project')}.lock`;
    try {
      await writeFile(lockPath, JSON.stringify({
        ownerToken: 'live-owner',
        pid: process.pid,
        createdAt: 0,
      }));

      await expect(runtime.setEvidenceCheckpoints('locked-project', { enabled: true }))
        .rejects.toMatchObject({ code: 'LOCK_TIMEOUT' });
      await rm(lockPath, { force: true });
      await expect(runtime.setEvidenceCheckpoints('locked-project', { enabled: true }))
        .resolves.toEqual({ enabled: true });
    } finally {
      await cleanup();
    }
  });
});
