import { EventEmitter } from 'node:events';
import { PassThrough, Writable } from 'node:stream';
import { afterEach, expect, test, vi } from 'vitest';
import { Effect, Exit, PubSub, Scope, Stream } from 'effect';
import { Bus } from '@opencode/core/bus';
import { Config } from '@opencode/core/config';
import { CLAUDE_PROBES_AT_ONCE, createClaudeAgentPlugin } from './claude-agent-plugin.ts';

const ID = 'claude-agent';
const settle = async (done, message) => {
  for (let turn = 0; turn < 20_000; turn += 1) { if (done()) return; await new Promise(resolve => setImmediate(resolve)); }
  throw new Error(`did not settle: ${message}`);
};

/** A `claude` that speaks the Agent SDK's control protocol; `behave(n)` decides what the nth one does. */
const standIn = (behave = () => 'answers') => {
  const seen = { started: 0, running: 0, most: 0, envs: [] };
  const spawn = options => {
    const mode = behave(seen.started, options); seen.started += 1; seen.running += 1; seen.most = Math.max(seen.most, seen.running); seen.envs.push(options.env);
    const child = new EventEmitter(), stdout = new PassThrough();
    const end = code => {
      if (child.exitCode !== null) return;
      child.exitCode = code; seen.running -= 1; stdout.end(); child.emit('exit', code, null);
    };
    let text = '';
    const answer = ({ request_id, request }) => {
      if (mode === 'hangs' || mode === 'windows hang' && request.subtype === 'get_context_usage') return;
      if (mode === 'ends') return end(0);
      const response = request.subtype === 'initialize' ? { commands: [], account: { tokenSource: 'claude.ai', apiProvider: 'firstParty' }, claude_code_version: '2.1.320',
        models: [{ value: 'default', displayName: 'Default' }, { value: 'opus', displayName: 'Opus' }, { value: 'haiku', displayName: 'Haiku' }] }
        : request.subtype === 'get_context_usage' ? { rawMaxTokens: 200_000 } : {};
      stdout.write(`${JSON.stringify({ type: 'control_response', response: { subtype: 'success', request_id, response } })}\n`);
    };
    Object.assign(child, { stdout, exitCode: null, killed: false, kill: () => { child.killed = true; setImmediate(end, 143); return true; },
      stdin: new Writable({ write(chunk, _encoding, done) {
        text += chunk; const lines = text.split('\n'); text = lines.pop();
        for (const line of lines.filter(Boolean)) setImmediate(answer, JSON.parse(line));
        done();
      }, final(done) { setImmediate(end, 0); done(); } }) });
    return child;
  };
  return { seen, io: { which: () => '/sentinel/claude', env: () => ({}), spawn, sessionExists: async () => false, fork: async () => undefined, remove: async () => {} } };
};

/** One OpenCode with `count` open projects: one store, one bus and one credential for all of them. */
const openCode = async (plugin, count, { connected = 'crd_1', settings = () => ({}) } = {}) => {
  const stored = new Map(), switched = await Effect.runPromise(PubSub.unbounded());
  let credential = connected ? { type: 'credential', id: connected, label: 'default' } : undefined;
  const bus = { subscribe: () => Stream.fromPubSub(switched) };
  const projects = Array.from({ length: count }, (_, at) => {
    const project = { models: [], windows: [], status: undefined, scope: Effect.runSync(Scope.make()) };
    let transform;
    const list = () => Effect.sync(() => transform({ get: () => undefined, add: ({ models }) => {
      project.models = models.map(model => model.id); project.windows = models.map(model => model.limit.context); } }));
    const none = () => Effect.void;
    project.ctx = {
      location: { directory: `/projects/${at}` }, aisdk: { hook: none }, session: { hook: none, get: none }, agent: { get: none },
      websearch: { transform: none, reload: none }, event: { subscribe: () => Stream.never },
      storage: { get: key => Effect.sync(() => stored.get(key)), set: (key, value) => Effect.sync(() => { stored.set(key, value); }), remove: key => Effect.sync(() => { stored.delete(key); }) },
      provider: { get: () => Effect.succeed({ data: { settings: settings(at) } }), transform: change => Effect.suspend(() => { transform = change; return list(); }), reload: list },
      integration: { transform: none, connection: { active: () => Effect.sync(() => credential), status: ({ status }) => Effect.sync(() => { project.status = status?.message ?? 'connected'; }) } },
    };
    return project;
  });
  await Promise.all(projects.map(project => Effect.runPromise(plugin.effect(project.ctx).pipe(Effect.provideService(Bus.Service, bus),
    Effect.provideService(Config.Service, {}), Effect.provideService(Scope.Scope, project.scope)))));
  return {
    projects, stored,
    listed: () => projects.filter(project => project.models.join() === 'opus,haiku').length,
    change: async id => { credential = id && { type: 'credential', id, label: 'default' };
      await Effect.runPromise(PubSub.publish(switched, { data: { integrationID: ID, credentialID: id ?? null } })); },
    closeProject: at => Effect.runPromise(Scope.close(projects[at].scope, Exit.void)),
    close: () => Promise.all(projects.map(project => Effect.runPromise(Scope.close(project.scope, Exit.void)))),
  };
};

afterEach(() => { vi.useRealTimers(); });

for (const count of [30, 200]) test(`${count} projects ask Claude Code once, and each lists its models`, async () => {
  const { io, seen } = standIn(), app = await openCode(createClaudeAgentPlugin(io), count);
  await settle(() => app.listed() === count && seen.running === 0, 'models');
  expect(seen).toMatchObject({ started: 1, most: 1 });
  expect(app.projects.every(project => project.windows.join() === '200000,200000' && project.status === 'connected')).toBe(true);
  await app.close();
});

test('nothing is asked before the host can answer, and an open project does not wait for it', async () => {
  const { io, seen } = standIn(), opening = Promise.withResolvers();
  const app = await openCode(createClaudeAgentPlugin(io, { opened: opening.promise }), 3);
  await new Promise(resolve => setTimeout(resolve, 20));
  expect(seen.started).toBe(0);
  opening.resolve();
  await settle(() => app.listed() === 3, 'models');
  expect(seen.started).toBe(1);
  await app.close();
});

test('projects with their own connection settings do not share, and run a few at a time', async () => {
  const { io, seen } = standIn(), app = await openCode(createClaudeAgentPlugin(io), 30, { settings: at => at < 20 ? { baseURL: `http://gateway-${at}.test` } : {} });
  await settle(() => app.listed() === 30 && seen.running === 0, 'models');
  expect(seen).toMatchObject({ started: 21, most: CLAUDE_PROBES_AT_ONCE });
  expect(new Set(seen.envs.map(env => env.ANTHROPIC_BASE_URL)).size).toBe(21);
  await app.close();
});

test('a probe that fails once is not the answer of the others', async () => {
  const { io, seen } = standIn(at => at === 0 ? 'ends' : 'answers'), app = await openCode(createClaudeAgentPlugin(io), 30);
  await settle(() => app.listed() === 30, 'models');
  expect(seen).toMatchObject({ started: 2, most: 1 });
  expect(app.projects.every(project => project.status === 'connected')).toBe(true);
  await app.close();
});

test('a Claude Code that always ends says so in every project and is asked again at the next connect', async () => {
  let broken = true;
  const { io, seen } = standIn(() => broken ? 'ends' : 'answers'), app = await openCode(createClaudeAgentPlugin(io), 30);
  await settle(() => app.projects.every(project => project.status), 'failure');
  expect(app.projects.every(project => project.status !== 'connected')).toBe(true);
  expect(seen.started).toBe(2);
  broken = false;
  await app.change('crd_2');
  await settle(() => app.listed() === 30, 'models');
  expect(seen).toMatchObject({ started: 3, most: 1 });
  await app.close();
});

test('a probe that hangs ends after 30 seconds and the next one serves everybody', async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] });
  const { io, seen } = standIn(at => at === 0 ? 'hangs' : 'answers'), app = await openCode(createClaudeAgentPlugin(io), 30);
  await settle(() => seen.started === 1, 'first probe');
  await vi.advanceTimersByTimeAsync(29_000);
  expect(seen.started).toBe(1);
  await vi.advanceTimersByTimeAsync(2_000);
  await settle(() => app.listed() === 30, 'models');
  expect(seen.started).toBe(2);
  await app.close();
});

test('an answer without context windows lists the models at once and is not kept', async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] });
  const { io, seen } = standIn(at => at === 0 ? 'windows hang' : 'answers'), app = await openCode(createClaudeAgentPlugin(io), 30);
  await settle(() => seen.started === 1, 'first probe');
  await vi.advanceTimersByTimeAsync(31_000);
  await settle(() => app.projects.every(project => project.windows.join() === '200000,200000'), 'windows');
  expect(seen).toMatchObject({ started: 2, most: 1 });
  await app.close();
});

test('waiting for a place does not use up the 30 seconds of a probe', async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] });
  // Both places hang twice over: the third question starts after about 60 seconds and still gets its answer.
  const { io, seen } = standIn((_, { env }) => env.ANTHROPIC_BASE_URL === 'http://2.test' ? 'answers' : 'hangs');
  const app = await openCode(createClaudeAgentPlugin(io), 3, { settings: at => ({ baseURL: `http://${at}.test` }) });
  await settle(() => seen.started === CLAUDE_PROBES_AT_ONCE, 'places taken');
  for (let second = 0; second < 62 && !app.listed(); second += 1) await vi.advanceTimersByTimeAsync(1_000);
  await settle(() => app.projects[2].models.length === 2, 'models');
  expect(app.projects[2].status).toBe('connected');
  expect(seen.most).toBe(CLAUDE_PROBES_AT_ONCE);
  await app.close();
});

test('connect and disconnect during a start: the last account is the one that answers', async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] });
  const { io, seen } = standIn(at => at === 0 ? 'hangs' : 'answers'), plugin = createClaudeAgentPlugin(io), app = await openCode(plugin, 30, { connected: null });
  await app.change('crd_1');
  await settle(() => seen.started === 1, 'first connect');
  await app.change(undefined);
  await app.change('crd_2');
  // A project opened now has another question than the one that hangs, so it need not wait for it.
  const opened = await openCode(plugin, 1, { connected: 'crd_2' });
  await settle(() => opened.listed() === 1, 'opened project');
  expect(app.listed()).toBe(0);
  await vi.advanceTimersByTimeAsync(31_000);
  await settle(() => app.listed() === 30 && seen.running === 0, 'models');
  expect(app.projects.every(project => project.status === 'connected')).toBe(true);
  expect(seen).toMatchObject({ started: 3, most: 2 });
  await Promise.all([app.close(), opened.close()]);
});

test('an answer is not used after another connect, nor after it is a few seconds old', async () => {
  const { io, seen } = standIn(), plugin = createClaudeAgentPlugin(io, { keptMs: 50 }), app = await openCode(plugin, 30);
  await settle(() => app.listed() === 30, 'models');
  await app.change('crd_2');
  await settle(() => seen.started === 2 && seen.running === 0, 'second connect');
  await app.change('crd_2');
  await new Promise(resolve => setTimeout(resolve, 20));
  expect(seen.started).toBe(2);
  await new Promise(resolve => setTimeout(resolve, 80));
  await app.change('crd_2');
  await settle(() => seen.started === 3, 'after its time');
  expect(seen.most).toBe(1);
  await app.close();
});

test('a project that closes while it asks leaves the others their answer', async () => {
  const { io, seen } = standIn(), opening = Promise.withResolvers();
  const app = await openCode(createClaudeAgentPlugin(io, { opened: opening.promise }), 5);
  opening.resolve();
  await settle(() => seen.started === 1, 'probe');
  await app.closeProject(0);
  await settle(() => app.projects.slice(1).every(project => project.models.length === 2), 'models');
  expect(seen.started).toBe(1);
  await app.close();
});
