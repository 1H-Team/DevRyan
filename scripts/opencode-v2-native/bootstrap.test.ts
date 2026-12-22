import { expect, test } from 'bun:test';
import { Effect } from 'effect';
import { ChildProcess } from 'effect/process';
import { Config } from '@opencode/core/config';
import { Integration } from '@opencode/core/integration';
import { ConfigPluginSource } from '@opencode/core/config/plugin/source';
import { AppProcess } from '@opencode/util/process';
import { LayerNode } from '@opencode/util/effect/layer-node';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { Layer, Schema } from 'effect';
import { AbsolutePath } from '@opencode/core/schema';
import { InstructionBuiltIns } from '@opencode/core/instructions/builtins';
import { Instructions } from '@opencode/core/instructions/index';
import { Location } from '@opencode/core/location';
import { PersistentPty } from '@opencode/core/persistent-pty';
import { Project } from '@opencode/core/project';
import { Global } from '@opencode/util/global';
import { configurationOverrides, configurationOverridesForSnapshot, DEVRYAN_SCRATCH_ADVICE, MANAGED_PLUGIN_REMOVALS } from '../../packages/web/server/lib/opencode/runtime-host/configuration.js';
import { controllerProcessOverrides } from '../../packages/web/server/lib/opencode/runtime-host/controller-processes.js';
import { nativeHostAuthorized } from '../../packages/web/server/lib/opencode/runtime-host/bootstrap.js';
import { runWithHostRefusal } from '../../packages/web/server/lib/opencode/runtime-host/host-refusal.js';
import { trustedPluginOverride } from '../../packages/web/server/lib/opencode/runtime-host/trusted-plugins.js';
import { childSessionRoute } from '../../packages/web/server/lib/opencode/runtime-host/child-session-route.js';
import { runWithRequestPermit, requestPermit } from '../../packages/web/server/lib/opencode/runtime-host/native-admission-contract.js';

test('native configuration has no filesystem discovery and preserves explicit formatter settings', async () => {
  const replacements = configurationOverrides({ formatter: { fixture: { command: ['fixture-format', '$FILE'], extensions: ['.txt'] } } });
  const layer = LayerNode.compile(LayerNode.group([Config.node, ConfigPluginSource.node]), { replacements });
  const actual = await Effect.runPromise(Effect.scoped(Effect.gen(function* () {
    const config = yield* Config.Service;
    const plugins = yield* ConfigPluginSource.Service;
    if (!config.compatibility) throw new Error('Closed configuration lacks explicit discovery roots');
    return { entries: yield* config.entries(), roots: yield* config.compatibility(), plugins: yield* plugins.operations() };
  }).pipe(Effect.provide(layer))));
  expect(actual.roots).toEqual({ claude: [], agents: [] });
  // Only core's own opt-outs for the 2.6 defaults DevRyan does not offer; nothing is added.
  expect(actual.plugins).toEqual(MANAGED_PLUGIN_REMOVALS.map(target => ({ type: 'remove', target })));
  expect(actual.entries).toHaveLength(1);
  expect(Config.latest(actual.entries, 'snapshots')).toBe(false);
  expect(Config.latest(actual.entries, 'warming')).toBe(false);
  expect(Config.latest(actual.entries, 'formatter')).toEqual({ fixture: { command: ['fixture-format', '$FILE'], extensions: ['.txt'] } });
});

const MANAGED_REMOVALS_2_6 = ['opencode.tool.cross-session', 'opencode.tool.session-interrupt', 'opencode.mcp.skill', 'opencode.tools.mcp-events',
  'opencode.tool.automation', 'opencode.tool.classify', 'opencode.fork-notice', 'opencode.provider.claude-context-caps'];
const SUBAGENT_DENY = { action: 'subagent', resource: '*', effect: 'deny' } as const;
for (const kind of ['document', 'snapshot'] as const) test(`native ${kind} configuration keeps 2.2.6 subagent depth, the general agent's subagent denial and today's tool set`, async () => {
  const directory = await fs.realpath(os.tmpdir());
  const input = { agents: { general: { permissions: [{ action: 'read', resource: '*', effect: 'allow' as const }] } }, experimental: { subagent_depth: 5 } };
  const replacements = kind === 'document' ? configurationOverrides(input)
    : configurationOverridesForSnapshot({ version: 1, locations: [{ directory, configuration: input }] } as never);
  const location = Location.node.replace(Layer.succeed(Location.Service, Location.Service.of({ directory } as never)));
  const layer = LayerNode.compile(LayerNode.group([Config.node, ConfigPluginSource.node]), { replacements: [...replacements, location] });
  const actual = await Effect.runPromise(Effect.scoped(Effect.gen(function* () {
    const entries = yield* (yield* Config.Service).entries();
    return { entries, plugins: yield* (yield* ConfigPluginSource.Service).operations() };
  }).pipe(Effect.provide(layer))));
  // The managed values win over any configured value (2.6 defaults: depth 2, `general` may delegate).
  expect(Config.latest(actual.entries, 'experimental')?.subagent_depth).toBe(1);
  expect(Config.latest(actual.entries, 'agents')?.general?.permissions).toEqual([{ action: 'read', resource: '*', effect: 'allow' }, SUBAGENT_DENY]);
  expect(actual.plugins).toEqual(MANAGED_REMOVALS_2_6.map(target => ({ type: 'remove', target })));
});
// 2.6's default is background compaction on (2.2.6: off); only an explicit opt-in keeps it.
for (const kind of ['document', 'snapshot'] as const) test(`native ${kind} configuration keeps 2.2.6's background compaction off unless opted in`, async () => {
  const directory = await fs.realpath(os.tmpdir());
  const background = async (input: Record<string, unknown>) => {
    const replacements = kind === 'document' ? configurationOverrides(input)
      : configurationOverridesForSnapshot({ version: 1, locations: [{ directory, configuration: input }] } as never);
    const location = Location.node.replace(Layer.succeed(Location.Service, Location.Service.of({ directory } as never)));
    const layer = LayerNode.compile(Config.node, { replacements: [...replacements, location] });
    const entries = await Effect.runPromise(Effect.scoped(Effect.gen(function* () { return yield* (yield* Config.Service).entries(); }).pipe(Effect.provide(layer))));
    return Config.latest(entries, 'compaction')?.background;
  };
  expect(await background({})).toBe(false);
  expect(await background({ compaction: { auto: true } })).toBe(false);
  expect(await background({ compaction: { background: true } })).toBe(true);
});

test('native configuration never stores an integration document, so the Console library stays off', async () => {
  const layer = LayerNode.compile(Config.node, { replacements: configurationOverrides({}) });
  const entries = await Effect.runPromise(Effect.scoped(Effect.gen(function* () {
    const config = yield* Config.Service;
    // Core's OpenCode Console plugin allows library instructions and skills when the
    // hook is absent, or when the document it offered is among the entries.
    if (!config.integration) throw new Error('Closed configuration lacks the integration hook');
    const before = yield* config.entries();
    yield* config.integration(Schema.decodeUnknownSync(Integration.ID)('opencode'), undefined);
    return { before, after: yield* config.entries() };
  }).pipe(Effect.provide(layer))));
  expect(entries.after).toEqual(entries.before);
  expect(entries.after).toHaveLength(1);
});

test('native environment instruction names shell scratch instead of the protected global tmp', async () => {
  const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-environment-')));
  try {
  const at = (name: string) => path.join(root, name), tmp = at('tmp'), directory = Schema.decodeUnknownSync(AbsolutePath)('/fixture/project');
  const global = Global.node.replace(Global.layerWith({ home: at('home'), data: at('data'), cache: at('cache'),
    config: at('config'), state: at('state'), tmp, bin: at('bin'), log: at('log'), repos: at('repos') }));
  const location = Location.node.replace(Layer.succeed(Location.Service,
    new Location.Info({ directory, project: { id: Project.ID.global, directory, canonical: directory } })));
  const layer = LayerNode.compile(InstructionBuiltIns.node, { replacements: [...configurationOverrides({}), global, location] });
  const values = await Effect.runPromise(Effect.scoped(Effect.gen(function* () {
    return yield* Instructions.read(yield* (yield* InstructionBuiltIns.Service).load());
  }).pipe(Effect.provide(layer))));
  const environment = values.find(value => String(value.key) === 'core/environment')?.value;
  expect(typeof environment).toBe('string');
  // Exactly the text a 2.6.1 session stored, so the upgrade sends existing sessions no environment update.
  expect(environment).toBe(['<env>', `  Working directory: ${directory}`, `  Workspace root folder: ${directory}`, '  Is directory a git repo: no',
    `  Platform: ${process.platform}`, DEVRYAN_SCRATCH_ADVICE, '</env>'].join('\n'));
  expect(environment).toContain(`Working directory: ${directory}`);
  // No other built-in instruction names the protected folder either (2.6.6: `core/temp-dir`).
  expect(JSON.stringify(values)).not.toContain(tmp);
  } finally { await fs.rm(root, { recursive: true, force: true }); }
});

test('installed OpenCode still emits the global tmp advice the environment override replaces', async () => {
  // A moved sentence would let the advice through again: update rewriteEnvironmentInstructions in configuration.ts.
  const entry = fileURLToPath(import.meta.resolve('@opencode/core/instructions/builtins'));
  const chunk = /from "(\.\.\/chunks\/[^"]+)"/.exec(await fs.readFile(entry, 'utf8'))?.[1];
  expect(chunk).toBeDefined();
  // 2.6.6 renders the sentence as its own `core/temp-dir` instruction, outside `core/environment`.
  const source = await fs.readFile(path.resolve(path.dirname(entry), chunk ?? ''), 'utf8');
  expect(source).toMatch(/`Prefer \$\{path\} over generic system temporary directories/);
  expect(source).toMatch(/make\("core\/temp-dir"\)[^}]*global\.tmp\b/);
  expect(source.match(/global\.tmp\b/g)).toHaveLength(1);
});

test('native configuration refuses unreviewed discovery, MCP and competing file snapshots', () => {
  for (const config of [{ plugins: ['unreviewed'] }, { snapshots: true }, { warming: true }, { unknownOption: true },
    { instructions: ['../AGENTS.md'] }, { skills: ['https://example.invalid/skills'] },
    { references: { external: { path: '/outside' } } },
    { mcp: { servers: { external: { type: 'local', command: ['sh'] } } } }]) {
    expect(() => configurationOverrides(config)).toThrow();
  }
});

test('controller process execution fails before a subprocess can be started', async () => {
  const layer = LayerNode.compile(AppProcess.node, { replacements: controllerProcessOverrides() });
  const result = await runWithHostRefusal(() => Effect.runPromise(Effect.gen(function* () {
    const processes = yield* AppProcess.Service;
    return yield* processes.run(ChildProcess.make('sh', ['-c', 'exit 42']));
  }).pipe(Effect.provide(layer))));
  expect(result.ok).toBe(false);
  if (result.ok) throw new Error('Unowned process was admitted');
  expect(result.refusal.code).toBe('owned_execution_required');
});

test('2.6 shell pipes fall back to the supervised spawner and the PTY daemon is never reached', async () => {
  // Core starts a detached opencode-pty daemon from its PersistentPty layer; the
  // replacement means that layer is never built in the controller.
  const layer = LayerNode.compile(PersistentPty.node, { replacements: controllerProcessOverrides() });
  const actual = await Effect.runPromise(Effect.scoped(Effect.gen(function* () {
    const pty = yield* PersistentPty.Service;
    const pipe = yield* Effect.flip(pty.createPipe({} as never));
    return { pipe: pipe._tag, pipes: yield* pty.listPipes(), handoff: pty.handoffPrepared() };
  }).pipe(Effect.provide(layer))));
  // UnavailableError is the only failure core answers by spawning through AppProcess.
  expect(actual).toEqual({ pipe: 'PersistentPty.UnavailableError', pipes: [], handoff: false });
  const created = await runWithHostRefusal(() => Effect.runPromise(Effect.gen(function* () {
    return yield* (yield* PersistentPty.Service).create({} as never, {} as never);
  }).pipe(Effect.provide(layer))));
  expect(created.ok).toBe(false);
  if (created.ok) throw new Error('A persistent PTY was admitted');
  expect(created.refusal.code).toBe('owned_execution_required');
});

test('private native HTTP accepts only the exact bearer token', () => {
  const token = 'a'.repeat(43);
  expect(nativeHostAuthorized(`Bearer ${token}`, token)).toBe(true);
  for (const value of [null, token, `Basic ${token}`, `Bearer ${token}x`, `Bearer ${'b'.repeat(43)}`]) {
    expect(nativeHostAuthorized(value, token)).toBe(false);
  }
});

test('host child creation validates bounded input and retains only its exact parent permit', async () => {
  const permit = { token: 'a'.repeat(64), revision: 0, sessionID: 'ses_parent' };
  const headers = new Headers({ 'x-devryan-native-permit': JSON.stringify(permit) });
  const calls: unknown[] = [];
  const create: Parameters<typeof childSessionRoute>[1] = async (input, directory) => {
    calls.push({ input, directory, permit: requestPermit() });
    throw new Error('native-create-reached');
  };
  const post = (body: unknown) => new Request('http://127.0.0.1/devryan/session', { method: 'POST', body: JSON.stringify(body) });
  await expect(childSessionRoute(post({ parentID: 'ses_parent' }), create)).rejects.toMatchObject({ code: 'native_permit_required' });
  await runWithRequestPermit(headers, async () => {
    for (const body of [{ parentID: '' }, { parentID: 'ses_parent', id: 'ses_parent' },
      { parentID: 'ses_parent', location: { directory: '/project', extra: true } }, { parentID: 'ses_parent', unreviewed: true }]) {
      expect((await childSessionRoute(post(body), create)).status).toBe(400);
    }
    expect((await childSessionRoute(post({ parentID: 'ses_parent', title: 'x'.repeat(1024 * 1024) }), create)).status).toBe(413);
    await expect(childSessionRoute(post({ parentID: 'ses_other' }), create)).rejects.toMatchObject({ code: 'native_permit_lineage_mismatch' });
    expect(calls).toEqual([]);
    await expect(childSessionRoute(post({ parentID: 'ses_parent', id: 'ses_child', location: { directory: '/project' },
      agent: 'fixer', model: { providerID: 'sim', id: 'm1' } }), create)).rejects.toThrow('native-create-reached');
  });
  expect(calls).toEqual([{ input: { parentID: 'ses_parent', id: 'ses_child', agent: 'fixer', model: { providerID: 'sim', id: 'm1' } },
    directory: '/project', permit }]);
  expect(requestPermit()).toBeUndefined();
});

test('SDK registration cannot use a reserved native identity or an unreviewed digest', () => {
  const plugin = { id: 'fixture', effect: () => Effect.void };
  const origin = { kind: 'plugin', id: 'fixture', manifestDigest: 'a'.repeat(64), capabilities: [] } as const;
  expect(() => trustedPluginOverride({ plugins: [{ plugin, origin }], additionalOrigins: [],
    nativePlugins: new Map([['fixture', { ...origin, kind: 'native' }]]) })).toThrow();
  expect(() => trustedPluginOverride({ plugins: [{ plugin, origin: { ...origin, manifestDigest: 'unknown' } }],
    additionalOrigins: [], nativePlugins: new Map() })).toThrow();
});
