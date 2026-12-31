import { afterEach, expect, test, vi } from 'vitest';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { createNativeAuthorization } from './native-authorization.js';
import { createNativeAdmissionOwner } from './native-admission-owner.js';
import { createNativeCursorOwner } from './native-cursor-owner.js';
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

const world = async ({ multiUser = localMode(), access, execution, record, managedProjects } = {}) => {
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
      if (options.method === 'GET' && pathname === '/api/command') { hooks.commands?.(); return Response.json({ data: [{ name: 'wake', template: 'x' }] }); }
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
    const tasks = createScheduledTasksRuntime({ openCodeClient: client, projectConfigRuntime: store, listProjects: async () => projects, listManagedProjectIDs: managedProjects,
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
  // An open file request is a disk that takes longer, not a run that has ended.
  const pass = async ms => {
    await vi.advanceTimersByTimeAsync(ms);
    for (let quiet = 0, last; quiet < 15;) {
      await realPause(10); await vi.advanceTimersByTimeAsync(0);
      const now = await task(), next = JSON.stringify([now, calls]);
      const waiting = process.getActiveResourcesInfo().some(name => name.startsWith('FSReq'));
      quiet = !waiting && next === last && now?.state.lastStatus !== 'running' ? quiet + 1 : 0; last = next;
    }
  };
  const count = kind => calls.filter(([name]) => name === kind).length;
  return { owner, projects, directory, other, store, sessions, calls, hooks, client, authorization, start, save, task, pass, count };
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
    await w.save({ id: (await w.task()).id, schedule: later }); await tasks.syncProject('project-1');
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

const away = () => { throw new DOMException('The operation was aborted due to timeout', 'TimeoutError'); };

test('an answer that comes too late before anything was sent gives the time back', async () => {
  const w = await world();
  w.hooks.commands = () => { w.hooks.commands = null; away(); };
  await w.save({ execution: { prompt: '/wake', providerID: 'fixture', modelID: 'model' } });
  await w.start(); await w.pass(MINUTE + 3_000);
  expect(await w.task()).toMatchObject({ enabled: true, state: { nextRunAt: NOW + MINUTE, lastError: 'This task is waiting: OpenCode or the accounts service does not answer.' } });
  expect(w.sessions.size).toBe(0);
  await w.pass(MINUTE + 3_000); await w.pass(5 * MINUTE);
  expect(await w.task()).toMatchObject({ enabled: false, state: { lastStatus: 'success' } });
  expect(w.count('command')).toBe(1);
});

test('a prompt whose answer comes too late is never sent again', async () => {
  const w = await world(); w.hooks.prompt = away;
  await w.save(); await w.start(); await w.pass(MINUTE + 3_000); await w.pass(5 * MINUTE);
  expect(await w.task()).toMatchObject({ enabled: false, state: { lastStatus: 'error' } });
  expect(w.count('prompt')).toBe(1);
});

test('accounts out of reach at the start: local tasks run, the others say why they wait and run once later', async () => {
  const service = { up: false }, { w } = await managed({ member: true }, { managedProjects: async () => {
    if (!service.up) throw new TypeError('fetch failed'); return ['project-1']; } });
  w.projects.length = 0;
  await w.save({}, { ownerUserId: 'member', targetBranchName: 'main' });
  await w.store.updateScheduledTaskState('project-1', (await w.task()).id, { nextRunAt: NOW - MINUTE });
  await w.start(); await w.pass(0);
  expect(await w.task()).toMatchObject({ enabled: true, state: { nextRunAt: NOW - MINUTE, lastError: 'This task is waiting: the accounts service cannot be reached.' } });
  await w.pass(MINUTE);
  expect(w.calls).toEqual([]);
  service.up = true; await w.pass(MINUTE + 3_000); await w.pass(5 * MINUTE);
  const task = await w.task();
  expect(task).toMatchObject({ enabled: false, state: { lastStatus: 'success' } });
  expect(task.state.lastError).toBeUndefined();
  expect(w.count('prompt')).toBe(1);
});

test('accounts out of reach do not keep a task of a local project from its time', async () => {
  const w = await world({ managedProjects: async () => { throw new TypeError('fetch failed'); } });
  await w.save(); await w.start(); await w.pass(MINUTE + 3_000);
  expect(await w.task()).toMatchObject({ enabled: false, state: { lastStatus: 'success' } });
});

test('a one-time task moved to a later time runs then, and only then', async () => {
  const w = await world(), later = { kind: 'once', date: '2030-01-01', time: '12:05', timezone: 'UTC' };
  await w.save(); const tasks = await w.start(), shown = await w.task();
  await w.save({ ...shown, schedule: later }); await tasks.syncProject('project-1');
  await w.pass(2 * MINUTE);
  expect(w.calls).toEqual([]);
  expect(await w.task()).toMatchObject({ enabled: true, state: { nextRunAt: NOW + 6 * MINUTE } });
  await w.pass(5 * MINUTE);
  expect(await w.task()).toMatchObject({ enabled: false, state: { lastStatus: 'success', lastScheduledFor: NOW + 6 * MINUTE } });
  expect(w.count('prompt')).toBe(1);
});

test.each([['one-time', {}], ['repeating', { schedule: { kind: 'daily', times: ['12:00'], timezone: 'UTC' } }]])('a %s task saved from a dialog opened before its run does not run again', async (_name, task) => {
  const w = await world();
  await w.save(task); const tasks = await w.start(), shown = await w.task();
  await w.pass(MINUTE + 3_000);
  await w.save({ ...shown, name: 'Renamed' }); await tasks.syncProject('project-1'); await w.pass(5 * MINUTE);
  expect(await w.task()).toMatchObject({ name: 'Renamed', state: { lastStatus: 'success', lastScheduledFor: NOW + MINUTE } });
  expect(w.count('prompt')).toBe(1);
});

test('a repeating task that comes due while it is run by hand runs after it and keeps its times', async () => {
  const w = await world(); let release;
  await w.save(recurring); const tasks = await w.start(), { id } = await w.task();
  w.hooks.inside = () => { w.hooks.inside = null; return new Promise(resolve => { release = resolve; }); };
  const byHand = tasks.runNow('project-1', id);
  await vi.waitFor(async () => { await realPause(5); expect(release).toBeTypeOf('function'); });
  await vi.advanceTimersByTimeAsync(MINUTE + 3_000);
  release(); await byHand; await w.pass(3_000);
  expect(w.count('prompt')).toBe(2);
  await w.pass(MINUTE);
  expect(w.count('prompt')).toBe(3);
});

test('a command that was removed is refused in words and leaves no session', async () => {
  const w = await world();
  await w.save({ execution: { prompt: '/gone', providerID: 'fixture', modelID: 'model' } });
  await w.start(); await w.pass(MINUTE + 3_000);
  expect(await w.task()).toMatchObject({ enabled: false, state: { lastStatus: 'error', lastError: expect.stringContaining('no command "/gone"') } });
  expect(w.calls.map(([name]) => name)).toEqual(['create', 'remove']);
});

test('a run that ended with DevRyan is named at the next start and not run again', async () => {
  const w = await world(); await w.save();
  await w.store.updateScheduledTaskStateConditionally('project-1', (await w.task()).id, () => true,
    { enabled: false, statePatch: { lastStatus: 'running', lastRunAt: NOW, lastScheduledFor: NOW } });
  await w.start(); await w.pass(5 * MINUTE);
  expect(await w.task()).toMatchObject({ enabled: false, state: { lastStatus: 'error', lastError: expect.stringContaining('may or may not have begun') } });
  expect(w.calls).toEqual([]);
});

test('a project folder that is away for a while keeps the task waiting', async () => {
  const w = await world(); await w.save(); await w.start();
  await fs.rename(w.directory, `${w.directory}-away`); await w.pass(MINUTE + 3_000);
  expect(await w.task()).toMatchObject({ enabled: true, state: { lastError: 'This task is waiting: the folder of its project was not found.' } });
  await fs.rename(`${w.directory}-away`, w.directory); await w.pass(MINUTE + 3_000);
  expect(w.count('prompt')).toBe(1);
});

test('a folder that became a link into another project gets no task', async () => {
  const w = await world(); await w.save(); await w.start();
  await fs.rmdir(w.directory); await fs.symlink(w.other, w.directory);
  await w.pass(MINUTE + 3_000);
  expect(await w.task()).toMatchObject({ enabled: true, state: { lastError: expect.stringContaining('is waiting') } });
  expect(w.calls).toEqual([]);
});

test('a branch checked out somewhere else is refused in words', async () => {
  const { multiUser } = accounts(() => w.other), w = await world({ multiUser, access: async () => ({ state: 'runnable' }), execution: async () => ({ directory: w.directory }) });
  await w.save({}, { ownerUserId: 'member', targetBranchName: 'main' }); await w.start(); await w.pass(MINUTE + 3_000);
  expect(await w.task()).toMatchObject({ enabled: false, state: { lastStatus: 'error', lastError: expect.stringContaining('separate worktree') } });
  expect(w.calls).toEqual([]);
});

const localAdmin = { id: 'local-admin', scope: 'local-admin' };
test('beside its own session the grant reaches no other, also not for a person in the same context', async () => {
  const w = await world(), at = { directory: w.directory };
  const foreign = await runWithRequestPrincipal(localAdmin, () => w.client.sessions.create({ directory: w.directory }, at));
  await w.authorization.withScheduledTask(taskOf(w), async () => {
    await w.client.sessions.create({ directory: w.directory }, at);
    await expect(w.client.prompts.prompt(foreign.id, prompt, at)).rejects.toMatchObject(denied);
    await expect(w.client.sessions.remove(foreign.id, at)).rejects.toMatchObject(denied);
    await expect(runWithRequestPrincipal(localAdmin, () => w.client.sessions.remove(foreign.id, at))).rejects.toMatchObject(denied);
  });
  await runWithRequestPrincipal(localAdmin, () => w.client.sessions.remove(foreign.id, at));
  expect(w.sessions.size).toBe(1);
});

test('the grant makes no session under another and works in none', async () => {
  const w = await world(), { directory } = w, create = { operation: 'sessions.create', method: 'POST', directory };
  await w.authorization.withScheduledTask(taskOf(w), async () => {
    await expect(w.authorization.captureWebAuthorization({ ...create, body: { id: 'ses_child', parentID: 'ses_parent' } })).rejects.toMatchObject(denied);
    await (await w.authorization.captureWebAuthorization({ ...create, body: { id: 'ses_own' } }))();
    await expect(w.authorization.captureWebAuthorization({ operation: 'admission.prompt', sessionID: 'ses_own', directory },
      { id: 'ses_own', directory, parentID: 'ses_parent' })).rejects.toMatchObject(denied);
  });
});

// A Cursor turn: the prompt call returns when the turn has begun, and its answer is saved after the run is over.
const cursorTurn = async (w, { beforeAnswer } = {}) => {
  const at = { directory: w.directory }, ids = { userMessageID: 'msg_user', assistantMessageID: 'msg_answer' }, saved = [], answer = Promise.withResolvers();
  let id, lease, finished;
  const cursor = createNativeCursorOwner({ instanceID: 'i', admissionOwner: w.owner, isReady: () => true, abortAndWait: async () => {}, onStarted: async () => {},
    runtime: { leaseForCall: async () => lease, capturedSessionState: async () => ({ captured: true, pending: false, generation: 1 }) },
    controller: () => ({ instanceID: 'i', call: async call => { if (call.record) saved.push(`${call.record.info.role}${call.record.info.time.completed ? ' final' : ''}`); } }) });
  const persist = (role, completed) => cursor.persist({ sessionID: id, directory: w.directory, record: { parts: [], info: {
    id: role === 'user' ? ids.userMessageID : ids.assistantMessageID, sessionID: id, role, ...(role === 'assistant' ? { parentID: ids.userMessageID } : {}),
    providerID: 'cursor-acp', modelID: 'composer', agent: 'builder', time: { created: 1, ...(completed ? { completed: 2 } : {}) } } } });
  await w.authorization.withScheduledTask({ ...taskOf(w), ...w.taskOwner }, async () => {
    id = (await w.client.sessions.create({ directory: w.directory }, at)).id;
    Object.assign(w.sessions.get(id), { agent: 'builder', model: { providerID: 'cursor-acp', id: 'composer' } });
    const fingerprint = 'a'.repeat(64), metadata = { devryan: { v: 1, origin: 'human', agent: 'builder', providerID: 'cursor-acp', modelID: 'composer',
      planMode: false, parts: [{ kind: 'text', length: 1 }], admission: { v: 1, fingerprint } } };
    await w.owner.withAcceptedOperation({ sessionID: id, messageID: ids.userMessageID, fingerprint, metadata, request: { id: ids.userMessageID, text: 'x', metadata } }, async () => {
      const owned = await cursor.ownedPrompt({ directory: w.directory, sessionID: id, ...ids, agent: 'builder', modelID: 'composer' });
      await owned.run(async () => {
        await persist('user'); await persist('assistant');
        await cursor.withExecution({ directory: w.directory, sessionID: id, messageID: ids.userMessageID, assistantMessageID: ids.assistantMessageID }, async () => {
          lease = { token: 'l', generation: 1, state: 'ready', executionKind: 'process', scope: { sessionID: id, userMessageID: ids.userMessageID,
            messageID: ids.assistantMessageID, callID: `cursor_${ids.assistantMessageID}` } };
          return { lease, result: answer.promise };
        });
        finished = answer.promise.then(() => persist('assistant', true));
        finished.catch(() => {});
      });
    });
  });
  beforeAnswer?.();
  lease.state = 'published'; answer.resolve({});
  return { finished, saved, id };
};

test('a turn that goes on after the prompt call saves its answer, and opens nothing else', async () => {
  const w = await world(), { finished, saved, id } = await cursorTurn(w);
  await finished;
  expect(saved).toEqual(['user', 'assistant', 'assistant final']);
  await expect(w.client.prompts.prompt(id, prompt, { directory: w.directory })).rejects.toMatchObject({ code: 'native_web_principal_required' });
});

test('a turn that goes on loses its rights with its owner', async () => {
  const owners = { member: true }, { w, multiUser } = await managed(owners);
  w.taskOwner = { ownerUserId: 'member', branchName: 'main' };
  const { finished, saved, id } = await cursorTurn(w, { beforeAnswer: () => { owners.member = false; } });
  await expect(finished).rejects.toMatchObject({ code: 'scheduled_task_access_revoked' });
  expect(saved).toEqual(['user', 'assistant']);
  expect(multiUser.asked.at(-1)).toMatchObject({ ownerUserId: 'member', sessionID: id });
});
