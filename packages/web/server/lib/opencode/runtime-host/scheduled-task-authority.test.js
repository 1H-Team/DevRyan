import { afterEach, expect, test, vi } from 'vitest';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { createNativeAuthorization } from './native-authorization.js';
import { createNativeAdmissionOwner } from './native-admission-owner.js';
import { createOpenCodeClient } from '../opencode-client/index.js';
import { createOpenCodeAdmission } from '../v2/admission.js';
import { createProjectConfigRuntime } from '../../projects/project-config.js';
import { createScheduledTasksRuntime } from '../../scheduled-tasks/runtime.js';
import { getRequestPrincipal, runWithRequestPrincipal } from '../../multi-user/request-context.js';

// The real scheduler, task store, client, admission and authorization; only OpenCode's HTTP answers are made up.
const manifest = { inputs: { nativeRegistrations: [], reviewedPlugins: [] } };
const NOW = Date.UTC(2030, 0, 1, 11, 59, 0);
const MINUTE = 60_000;
const cleanups = [];
const realTimeout = setTimeout;
const realPause = ms => new Promise(resolve => { realTimeout(resolve, ms); });
afterEach(async () => {
  vi.useRealTimers();
  for (const cleanup of cleanups.splice(0).reverse()) await cleanup();
});

const localMode = (state = { active: true }) => ({ enabled: false, connection: { configured: false, isLocalAccessActive: () => state.active } });

const world = async ({ multiUser = localMode(), access, execution, record } = {}) => {
  const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-task-authority-')));
  cleanups.push(() => fs.rm(root, { recursive: true, force: true }));
  vi.useFakeTimers({ now: NOW, toFake: ['setTimeout', 'clearTimeout', 'Date'] });
  const directory = path.join(root, 'project'), other = path.join(root, 'other');
  await fs.mkdir(directory); await fs.mkdir(other);
  const projects = [{ id: 'project-1', path: directory }];
  const store = createProjectConfigRuntime({ fsPromises: fs, path, projectsDirPath: path.join(root, 'config') });
  const sessions = new Map(), calls = [], hooks = {};
  const authorization = createNativeAuthorization({ locations: [{ directory }, { directory: other }], manifest, getRequestPrincipal,
    getMultiUserRuntime: () => multiUser, captureLocalAuthorization: () => () => true });
  const runtimeOf = () => ({ generation: 2, baseUrl: 'http://fixture.invalid', epoch: 1 });
  const view = row => ({ id: row.id, title: row.title, location: { directory: row.directory }, agent: row.agent, model: row.model, time: { created: 1, updated: 1 } });
  const deps = { getRuntime: runtimeOf, getAuthHeaders: () => owner.requestHeaders(),
    withNativeWebOperation: (spec, action) => owner.withWebOperation(spec, action),
    removeNativeSession: async id => { calls.push(['remove', id]); return sessions.delete(id); },
    fetchImpl: async (url, options) => {
      const { pathname } = new URL(url), body = options.body && JSON.parse(options.body);
      const [, id, action] = /^\/api\/session\/(ses[^/]+)(?:\/(.+))?$/.exec(pathname) ?? [];
      if (options.method === 'POST' && pathname === '/api/session') {
        hooks.create?.();
        calls.push(['create', body.location.directory]);
        sessions.set(body.id, { id: body.id, title: body.title, directory: body.location.directory });
        return Response.json({ data: view(sessions.get(body.id)) });
      }
      if (options.method === 'POST' && action === 'prompt') { calls.push(['prompt', id]); hooks.prompt?.(); return Response.json({ data: { ...body, sessionID: id, type: 'user' } }); }
      if (options.method === 'POST' && action === 'command') { calls.push(['command', id, body.name]); return new Response(null, { status: 204 }); }
      if (options.method === 'POST' && action === 'agent') { sessions.get(id).agent = body.agent; return new Response(null, { status: 204 }); }
      if (options.method === 'POST' && action === 'model') { sessions.get(id).model = body.model; return new Response(null, { status: 204 }); }
      if (options.method === 'GET' && action === 'inbox') return Response.json({ data: [] });
      if (options.method === 'GET' && action?.startsWith('message/')) return Response.json({ _tag: 'MessageNotFoundError' }, { status: 404 });
      if (options.method === 'GET' && pathname === '/api/session/active') return Response.json({ data: {} });
      if (options.method === 'GET' && pathname === '/api/command') return Response.json({ data: [{ name: 'wake', template: 'x' }] });
      if (options.method === 'GET' && id && !action) return Response.json({ data: view(sessions.get(id)) });
      return Response.json({ data: pathname === '/api/config' ? {} : [] });
    } };
  const client = createOpenCodeClient({ ...deps, getAdmission: () => admission });
  const owner = createNativeAdmissionOwner({ directory, ownerID: 'fixture', getSession: id => client.sessions.get(id),
    runtime: { registerNativeSession: async () => {}, nativeAdmissionState: async () => ({ held: false, revision: 0 }), nativeRemovals: async () => [] },
    verifyQueuedPrimaryIdle: async () => {}, ...authorization });
  cleanups.push(() => owner.dispose());
  const admission = createOpenCodeAdmission(deps, { client, nativeOwner: owner });
  const started = [];
  const start = async () => {
    const tasks = createScheduledTasksRuntime({ openCodeClient: client, projectConfigRuntime: store, listProjects: async () => projects,
      waitForOpenCodeReady: async () => hooks.ready?.(), getProjectState: () => 'open',
      resolveScheduledTaskAccess: access, resolveTaskExecutionContext: execution, recordTaskSessionOwnership: record ?? (async () => {}),
      assertTaskAuthority: task => authorization.assertScheduledTask(task),
      withTaskAuthority: (task, action) => authorization.withScheduledTask(task, async grant => { await hooks.inside?.({ task, client, authorization }); return action(grant); }),
      logger: { info() {}, warn() {} } });
    started.push(tasks); await tasks.start(); return tasks;
  };
  cleanups.push(() => started.forEach(tasks => tasks.stop()));
  const save = (task = {}, options = {}) => store.upsertScheduledTask('project-1', { name: 'Task', enabled: true,
    schedule: { kind: 'once', date: '2030-01-01', time: '12:00', timezone: 'UTC' },
    execution: { prompt: 'hello', providerID: 'fixture', modelID: 'model', agent: 'builder', variant: 'high' }, ...task }, options);
  const task = async () => (await store.listScheduledTasks('project-1'))[0];
  // The file work of a run takes real time, its timers do not: go on once nothing has changed for a while.
  const pass = async ms => {
    await vi.advanceTimersByTimeAsync(ms);
    for (let quiet = 0, last; quiet < 15;) {
      await realPause(10); await vi.advanceTimersByTimeAsync(0);
      const now = await task(), next = JSON.stringify([now, calls]);
      quiet = next === last && now?.state.lastStatus !== 'running' ? quiet + 1 : 0; last = next;
    }
  };
  const count = kind => calls.filter(([name]) => name === kind).length;
  return { directory, other, store, sessions, calls, hooks, client, authorization, start, save, task, pass, count };
};
const recurring = { schedule: { kind: 'cron', cron: '* * * * *', timezone: 'UTC' } };

test('a timer set by a start runs a one-time task once, with no web request anywhere', async () => {
  const w = await world();
  await w.save(); await w.start(); await w.pass(MINUTE + 3_000);
  expect(await w.task()).toMatchObject({ enabled: false, state: { lastStatus: 'success', lastSessionId: [...w.sessions.keys()][0] } });
  expect(w.calls.map(([name]) => name)).toEqual(['create', 'prompt']);
  await w.start(); await w.pass(5 * MINUTE);
  expect(w.count('prompt')).toBe(1);
});

test('a recurring task and a command run after a start, once for each time', async () => {
  const w = await world();
  await w.save({ ...recurring, execution: { prompt: '/wake up', providerID: 'fixture', modelID: 'model', variant: 'high' } });
  await w.start(); await w.pass(MINUTE + 3_000); await w.pass(MINUTE);
  expect(await w.task()).toMatchObject({ enabled: true, state: { lastStatus: 'success' } });
  expect(w.calls.map(([name]) => name)).toEqual(['create', 'command', 'create', 'command']);
});

test('a run starts outside every web request', async () => {
  const w = await world();
  const tasks = await w.start(), seen = [];
  w.hooks.inside = () => { seen.push(getRequestPrincipal()); };
  const administrator = { id: 'admin', role: 'admin', scope: 'managed', appSessionId: 'app' };
  await runWithRequestPrincipal(administrator, async () => {
    await w.save(); await tasks.syncProject('project-1');
    await tasks.runNow('project-1', (await w.task()).id);
  });
  await w.pass(MINUTE + 3_000);
  expect(seen).toEqual([null, null]);
  expect(w.count('prompt')).toBe(2);
});

test('without access to this computer the task waits, says so, and runs once when access is back', async () => {
  const state = { active: false }, w = await world({ multiUser: localMode(state) });
  await w.save(); await w.start(); await w.pass(MINUTE + 3_000);
  expect(await w.task()).toMatchObject({ enabled: true, state: { nextRunAt: NOW + MINUTE, lastError: expect.stringContaining('is waiting') } });
  expect(w.calls).toEqual([]);
  state.active = true; await w.pass(MINUTE + 3_000); await w.pass(5 * MINUTE);
  const task = await w.task();
  expect(task).toMatchObject({ enabled: false, state: { lastStatus: 'success' } });
  expect(task.state.lastError).toBeUndefined();
  expect(w.count('prompt')).toBe(1);
});

test('OpenCode going away before the session exists gives the time back; once the prompt went out it never does', async () => {
  const w = await world();
  w.hooks.create = () => { w.hooks.create = null; throw new TypeError('fetch failed'); };
  w.hooks.prompt = () => { throw new TypeError('fetch failed'); };
  await w.save(); await w.start(); await w.pass(MINUTE + 3_000);
  expect(await w.task()).toMatchObject({ enabled: true, state: { nextRunAt: NOW + MINUTE, lastError: expect.stringContaining('is waiting') } });
  await w.pass(MINUTE + 3_000); await w.pass(5 * MINUTE);
  expect(await w.task()).toMatchObject({ enabled: false, state: { lastStatus: 'error' } });
  expect(w.calls.map(([name]) => name)).toEqual(['create', 'prompt']);
});

test('access withdrawn between the claim and the session gives the time back', async () => {
  const state = { active: true }, w = await world({ multiUser: localMode(state) });
  w.hooks.inside = () => { state.active = false; w.hooks.inside = null; };
  await w.save(); await w.start(); await w.pass(MINUTE + 3_000);
  expect(await w.task()).toMatchObject({ enabled: true, state: { nextRunAt: NOW + MINUTE } });
  expect((await w.task()).state.lastScheduledFor).toBeUndefined();
  expect(w.calls).toEqual([]);
  state.active = true; await w.pass(MINUTE + 3_000);
  expect(await w.task()).toMatchObject({ enabled: false, state: { lastStatus: 'success' } });
  expect(w.count('prompt')).toBe(1);
});

test('a task moved while its run is being prepared keeps its new time', async () => {
  const w = await world(), later = { kind: 'once', date: '2030-01-01', time: '12:05', timezone: 'UTC' };
  await w.save(); const tasks = await w.start();
  w.hooks.ready = async () => {
    w.hooks.ready = null;
    await w.save({ id: (await w.task()).id, schedule: later, state: {} }); await tasks.syncProject('project-1');
    throw new Error('OpenCode is not ready');
  };
  await w.pass(MINUTE + 3_000);
  expect(await w.task()).toMatchObject({ enabled: true, state: { nextRunAt: NOW + 6 * MINUTE } });
  expect((await w.task()).state.lastError).toBeUndefined();
  await w.pass(5 * MINUTE);
  expect(w.count('prompt')).toBe(1);
});

test('pressing run twice while OpenCode is getting ready runs the task once', async () => {
  const w = await world(); let release;
  await w.save(); const tasks = await w.start(), { id } = await w.task();
  w.hooks.ready = () => new Promise(resolve => { release = resolve; });
  const first = tasks.runNow('project-1', id);
  await vi.waitFor(async () => { await realPause(5); expect(release).toBeTypeOf('function'); });
  expect(await tasks.runNow('project-1', id)).toMatchObject({ ok: false, running: true });
  release(); expect(await first).toMatchObject({ ok: true });
  expect(w.count('prompt')).toBe(1);
});

const accounts = (directoryOf, owners = { member: true }) => {
  const multiUser = { enabled: true, asked: [],
    resolveScheduledTaskAuthority: async input => { multiUser.asked.push(input); return owners[input.ownerUserId] ? { directory: directoryOf() } : null; } };
  return { multiUser, owners };
};
const managed = async (owners, options = {}) => {
  const { multiUser } = accounts(() => w.directory, owners);
  const w = await world({ multiUser, access: async () => ({ state: 'runnable' }), execution: async () => ({ directory: w.directory }), ...options });
  return { w, multiUser };
};

test('with accounts the task runs for its owner, whose rights are asked again before the prompt', async () => {
  const owners = { member: true }, { w, multiUser } = await managed(owners);
  await w.save({}, { ownerUserId: 'member', targetBranchName: 'main' });
  await w.start(); await w.pass(MINUTE + 3_000);
  expect(await w.task()).toMatchObject({ enabled: false, state: { lastStatus: 'success' } });
  expect(multiUser.asked.every(input => input.ownerUserId === 'member' && input.projectId === 'project-1' && input.branchName === 'main')).toBe(true);
  expect(multiUser.asked.at(-1).sessionID).toBe([...w.sessions.keys()][0]);
});

test('while the accounts service is away the task waits, says so, and runs once when it is back', async () => {
  const service = { up: false };
  const { w } = await managed({ member: true }, { access: async () => { if (!service.up) throw new Error('down'); return { state: 'runnable' }; } });
  await w.save({}, { ownerUserId: 'member', targetBranchName: 'main' });
  await w.start(); await w.pass(MINUTE + 3_000);
  expect(await w.task()).toMatchObject({ enabled: true, state: { nextRunAt: NOW + MINUTE, lastError: 'This task is waiting: the accounts service cannot be reached.' } });
  service.up = true; await w.pass(MINUTE + 3_000); await w.pass(5 * MINUTE);
  expect(await w.task()).toMatchObject({ enabled: false, state: { lastStatus: 'success' } });
  expect(w.count('prompt')).toBe(1);
});

test('access withdrawn after the session was made sends nothing and leaves no session', async () => {
  const owners = { member: true };
  const { w } = await managed(owners, { record: async () => { owners.member = false; } });
  await w.save({}, { ownerUserId: 'member', targetBranchName: 'main' });
  await w.start(); await w.pass(MINUTE + 3_000);
  expect(await w.task()).toMatchObject({ enabled: false, state: { lastStatus: 'error', lastError: expect.stringContaining('no longer has access') } });
  expect(w.calls.map(([name]) => name)).toEqual(['create', 'remove']);
  expect(w.sessions.size).toBe(0);
});

test('with accounts a task without an owner never runs', async () => {
  const { w, multiUser } = await managed({ member: true });
  const tasks = await w.start();
  await runWithRequestPrincipal({ id: 'admin', role: 'admin', scope: 'managed', appSessionId: 'app' }, async () => {
    await w.save(); await tasks.syncProject('project-1');
  });
  await w.pass(MINUTE + 3_000);
  expect(await w.task()).toMatchObject({ enabled: false, state: { lastStatus: 'error', lastError: expect.stringContaining('does not belong to anybody') } });
  expect(multiUser.asked).toEqual([]);
  expect(w.calls).toEqual([]);
});

const taskOf = w => ({ projectID: 'project-1', taskID: 'task', directory: w.directory });
const prompt = { agent: 'builder', model: { providerID: 'fixture', modelID: 'model' }, variant: 'high', parts: [{ type: 'text', text: 'x' }] };
const denied = { code: 'scheduled_task_scope_denied' };

test('the grant covers one session in its project and one prompt there', async () => {
  const w = await world();
  const foreign = await runWithRequestPrincipal({ id: 'local-admin', scope: 'local-admin' }, () => w.client.sessions.create({ directory: w.directory }, { directory: w.directory }));
  let late;
  await w.authorization.withScheduledTask(taskOf(w), async grant => {
    const at = { directory: w.directory };
    await expect(w.client.sessions.create({ directory: w.other }, { directory: w.other })).rejects.toMatchObject(denied);
    await expect(w.client.prompts.prompt(foreign.id, prompt, at)).rejects.toMatchObject(denied);
    await expect(w.client.sessions.remove(foreign.id, at)).rejects.toMatchObject(denied);
    const session = await w.client.sessions.create({ directory: w.directory }, at);
    await expect(w.client.sessions.create({ directory: w.directory }, at)).rejects.toMatchObject(denied);
    await expect(w.client.sessions.update(session.id, { title: 'x' }, at)).rejects.toMatchObject(denied);
    await expect(w.client.sessions.abort(session.id, at)).rejects.toMatchObject(denied);
    await expect(w.authorization.captureHelperSelection({ directory: w.directory, agent: 'devryan-commit' })).rejects.toThrow();
    expect(grant.mayHaveSent()).toBe(false);
    await w.client.prompts.prompt(session.id, prompt, at);
    expect(grant.mayHaveSent()).toBe(true);
    await expect(w.client.prompts.prompt(session.id, prompt, at)).rejects.toMatchObject(denied);
    await expect(w.client.prompts.command(session.id, { command: 'wake' }, at)).rejects.toMatchObject(denied);
    await expect(w.client.sessions.remove(session.id, at)).rejects.toMatchObject(denied);
    late = () => new Promise(resolve => { setImmediate(resolve); }).then(() => w.client.prompts.prompt(session.id, prompt, at));
    late = late();
    late.catch(() => {});
  });
  await expect(late).rejects.toMatchObject({ code: 'native_web_principal_required' });
  expect(w.count('prompt')).toBe(1);
  expect(w.count('create')).toBe(2);
});

test('a request beside a running task gets nothing of its grant', async () => {
  const w = await world();
  let release, entered; const inside = new Promise(resolve => { entered = resolve; });
  const run = w.authorization.withScheduledTask(taskOf(w), async () => { entered(); await new Promise(resolve => { release = resolve; }); });
  await inside;
  await expect(w.client.sessions.create({ directory: w.directory }, { directory: w.directory })).rejects.toMatchObject({ code: 'native_web_principal_required' });
  expect(w.authorization.scheduledTaskFor({ sessionID: 'ses_any', directory: w.directory })).toBeNull();
  release(); await run;
  expect(w.calls).toEqual([]);
});
