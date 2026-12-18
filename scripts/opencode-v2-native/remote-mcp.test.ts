import { expect, test } from 'bun:test';
import { Effect, Schema, Stream } from 'effect';
import { Mcp } from '@opencode/core/mcp/index';
import { Mcp as McpSchema } from '@opencode/schema/mcp';
import { Location } from '@opencode/core/location';
import { createOwnedRemoteMcp, remoteMcpConfigurationDigest, type OwnedRemoteMcpOptions } from '../../packages/web/server/lib/opencode/runtime-host/remote-mcp.js';
import { runWithHostRefusal } from '../../packages/web/server/lib/opencode/runtime-host/host-refusal.js';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { LayerNode } from '@opencode/util/effect/layer-node';
import { Global } from '@opencode/util/global';
import { Credential } from '@opencode/core/credential';
import { Integration } from '@opencode/core/integration';
import type { CredentialMutationBinding } from '../../packages/web/server/lib/opencode/runtime-host/credential-mutation-contract.js';

const directory = '/fixture/remote-mcp';
const location = Schema.decodeUnknownSync(Location.Info)({ directory,
  project: { id: 'global', directory, canonical: directory } });
const config = Schema.decodeUnknownSync(McpSchema.RemoteConfig)({ type: 'remote', url: 'http://127.0.0.1:1/mcp', codemode: false });
function options(servers = new Map([['reviewed', { config, configurationDigest: remoteMcpConfigurationDigest(config) }]])): OwnedRemoteMcpOptions {
  return { reviewedServersByDirectory: new Map([[directory, servers]]),
    registrationOrigin: { kind: 'native', id: 'devryan.remote-mcp', manifestDigest: 'a'.repeat(64), capabilities: ['network'] },
    controllerInstanceID: '00000000-0000-4000-8000-000000000001',
    withCredentialMutation: (_binding, action) => action,
    captureConnectionGrant: () => Effect.succeed({ reauthorize: Effect.void }),
    executeOwnedFallback: invocation => invocation.executeNative(),
    authorizeCall: (_invocation, _binding, action) => action,
    authorizeControl: (_binding, _operation, action) => action,
    captureOAuthGrant: () => Effect.succeed({ reauthorize: Effect.void }) };
}
function native() {
  let called = 0, connected = 0;
  let tools: Mcp.Tool[] = [{ server: Mcp.ServerName.make('reviewed'), name: 'lookup', inputSchema: { type: 'object' } }];
  const service: Mcp.Interface = {
    servers: () => Effect.succeed([{ name: 'reviewed', status: { status: 'connected' } }]),
    tools: () => Effect.succeed(tools), awaitStartup: () => Effect.void, reload: () => Effect.void,
    transform: () => Effect.succeed({ dispose: Effect.void }), add: () => Effect.void,
    remove: () => Effect.void, attach: () => Effect.void, connect: () => Effect.sync(() => { connected++; }), disconnect: () => Effect.void,
    callTool: input => Effect.sync(() => { called++; return { content: [], blocks: [], isError: false }; }),
    instructions: () => Effect.succeed([]), prompts: () => Effect.succeed([]), prompt: () => Effect.succeed(undefined),
    resourceCatalog: () => Effect.succeed({ resources: [], templates: [] }),
    resources: () => Effect.succeed({ resources: [], templates: [] }), readResource: () => Effect.succeed(undefined),
    // 2.6 experimental MCP skills and events: this fake server offers neither.
    skills: () => Effect.succeed([]), readSkill: () => Effect.die(new Error('unexpected MCP skill read')),
    getSkill: () => Effect.die(new Error('unexpected MCP skill read')), events: () => Effect.succeed(undefined),
    follow: () => Stream.die(new Error('unexpected MCP event follow')), subscribe: () => Effect.die(new Error('unexpected MCP event subscription')),
    unsubscribe: () => Effect.die(new Error('unexpected MCP event subscription')), subscriptions: () => Effect.succeed([]),
  };
  return { service, called: () => called, connected: () => connected, setTools: (value: Mcp.Tool[]) => { tools = value; } };
}

test('reviewed MCP configuration rejects CodeMode, URL credentials, tampering and namespace collisions', () => {
  for (const input of [{ ...config, codemode: true }, { ...config, url: 'http://user:secret@127.0.0.1/mcp' }]) {
    const decoded = Schema.decodeUnknownSync(McpSchema.RemoteConfig)(input);
    expect(() => createOwnedRemoteMcp(options(new Map([['reviewed', { config: decoded, configurationDigest: remoteMcpConfigurationDigest(decoded) }]])))).toThrow();
  }
  expect(() => createOwnedRemoteMcp(options(new Map([['reviewed', { config, configurationDigest: 'b'.repeat(64) }]])))).toThrow('digest mismatch');
  expect(() => createOwnedRemoteMcp(options(new Map(['a.b', 'a_b'].map(server => [server, { config, configurationDigest: remoteMcpConfigurationDigest(config) }]))))).toThrow('colliding');
});

test('unscoped MCP calls cannot reach the native client and disabled servers cannot connect', async () => {
  const n = native(), owner = createOwnedRemoteMcp(options());
  const service = owner.decorateMcp(n.service, location);
  expect((await Effect.runPromise(service.tools()))[0]?.codemode).toBe(false);
  const result = await runWithHostRefusal(() => Effect.runPromise(service.callTool({ server: 'reviewed', name: 'lookup', args: {} })));
  expect(result).toMatchObject({ ok: false, refusal: { code: 'native_mcp_call_scope_required' } });
  expect(n.called()).toBe(0);
  const disabled = Schema.decodeUnknownSync(McpSchema.RemoteConfig)({ ...config, disabled: true });
  const closed = createOwnedRemoteMcp(options(new Map([['reviewed', { config: disabled, configurationDigest: remoteMcpConfigurationDigest(disabled) }]]))).decorateMcp(n.service, location);
  expect(await runWithHostRefusal(() => Effect.runPromise(closed.connect('reviewed')))).toMatchObject({ ok: false, refusal: { code: 'native_mcp_server_unreviewed' } });
  expect(n.connected()).toBe(0);
});

test('an unchanged native catalog keeps the same projected tools, as McpTool.flush compares identity', async () => {
  const n = native(), service = createOwnedRemoteMcp(options()).decorateMcp(n.service, location);
  const first = await Effect.runPromise(service.tools()), second = await Effect.runPromise(service.tools());
  expect(second).toHaveLength(1);
  expect(second[0]).toBe(first[0]);
  n.setTools([{ server: Mcp.ServerName.make('reviewed'), name: 'lookup', inputSchema: { type: 'object' } }]);
  const changed = await Effect.runPromise(service.tools());
  expect(changed[0]).not.toBe(first[0]);
  expect(changed[0]?.codemode).toBe(false);
});

test('native catalog collisions and foreign servers fail before tool registration', async () => {
  const n = native(), service = createOwnedRemoteMcp(options()).decorateMcp(n.service, location);
  n.setTools(['a.b', 'a_b'].map(name => ({ server: Mcp.ServerName.make('reviewed'), name, inputSchema: { type: 'object' } })));
  expect(await runWithHostRefusal(() => Effect.runPromise(service.tools()))).toMatchObject({ ok: false, refusal: { code: 'native_mcp_tool_collision' } });
  n.setTools([{ server: Mcp.ServerName.make('foreign'), name: 'lookup', inputSchema: { type: 'object' } }]);
  expect(await runWithHostRefusal(() => Effect.runPromise(service.tools()))).toMatchObject({ ok: false, refusal: { code: 'native_mcp_server_unreviewed' } });
  expect(n.called()).toBe(0);
});


test('closing one acquisition fences old services before reopening the identical catalog', async () => {
  const n = native(), owner = createOwnedRemoteMcp(options());
  const old = owner.decorateMcp(n.service, location);
  await Effect.runPromise(old.tools());
  await Effect.runPromise(owner.closeLocation(directory));
  const next = owner.decorateMcp(n.service, location);
  expect((await Effect.runPromise(next.tools())).map(tool => tool.name)).toEqual(['lookup']);
  await expect(Effect.runPromise(old.tools())).rejects.toThrow('native_mcp_registration_expired');
  await expect(Effect.runPromise(old.connect('reviewed'))).rejects.toThrow('native_mcp_registration_expired');
  expect(n.connected()).toBe(0);
  await Effect.runPromise(owner.closeLocation(directory));
});

test('permission normalization collisions across distinct namespaces fail closed', async () => {
  const n = native();
  n.setTools([{ server: Mcp.ServerName.make('a'), name: 'b_c', inputSchema: { type: 'object' } },
    { server: Mcp.ServerName.make('a_b'), name: 'c', inputSchema: { type: 'object' } }]);
  const servers = new Map(['a', 'a_b'].map(server => [server, { config, configurationDigest: remoteMcpConfigurationDigest(config) }]));
  const service = createOwnedRemoteMcp(options(servers)).decorateMcp(n.service, location);
  expect(await runWithHostRefusal(() => Effect.runPromise(service.tools()))).toMatchObject({ ok: false,
    refusal: { code: 'native_mcp_tool_collision' } });
});

test('only exact reviewed native configuration origins can perform sealed no-op transforms', async () => {
  const { provideRegistrationOrigin } = await import('../../packages/web/server/lib/opencode/runtime-host/registration-origin.js');
  const { createReviewedNativePluginRegistry } = await import('../../packages/web/server/lib/opencode/runtime-host/native-plugin-registry.js');
  const registry = createReviewedNativePluginRegistry('b'.repeat(64));
  const defaults = registry.get('opencode.mcp.codemode.defaults');
  if (!defaults) throw new Error('Pinned defaults origin required');
  let transformed = 0;
  const n = native();
  const value: Mcp.Interface = { ...n.service, transform: callback => Effect.sync(() => {
    callback({ list: () => [[Mcp.ServerName.make('reviewed'), config]], get: name => name === 'reviewed' ? config : undefined,
      set: () => { transformed++; }, update: () => { transformed++; }, remove: () => { transformed++; } });
    return { dispose: Effect.void };
  }) };
  const owner = createOwnedRemoteMcp({ ...options(), reviewedConfigurationOrigins: new Map([[defaults.id, defaults]]) });
  const service = owner.decorateMcp(value, location);
  await Effect.runPromise(Effect.scoped(provideRegistrationOrigin(defaults, service.transform(editor => {
    expect(editor.list()[0]?.[1].codemode).toBe(false);
  }))));
  expect(transformed).toBe(0);
  expect(await runWithHostRefusal(() => Effect.runPromise(Effect.scoped(provideRegistrationOrigin({ ...defaults, manifestDigest: 'c'.repeat(64) },
    service.transform(() => {})))))).toMatchObject({ ok: false, refusal: { code: 'native_mcp_configuration_sealed' } });
  await expect(Effect.runPromise(Effect.scoped(provideRegistrationOrigin(defaults, service.transform(editor => {
    editor.set('reviewed', { ...config, url: 'http://127.0.0.1:2/forged' });
  }))))).rejects.toThrow('native_mcp_configuration_sealed');
  expect(transformed).toBe(0);
});


test('the 2.1.4 configuration policy origin may only list and remove reviewed MCP servers', async () => {
  const { provideRegistrationOrigin } = await import('../../packages/web/server/lib/opencode/runtime-host/registration-origin.js');
  const { createReviewedNativePluginRegistry } = await import('../../packages/web/server/lib/opencode/runtime-host/native-plugin-registry.js');
  const registry = createReviewedNativePluginRegistry('b'.repeat(64));
  const policy = registry.get('opencode.config.policy'), defaults = registry.get('opencode.mcp.codemode.defaults');
  if (!policy || !defaults) throw new Error('Pinned policy and defaults origins required');
  const removed: string[] = []; let changed = 0;
  const n = native();
  const value: Mcp.Interface = { ...n.service, transform: callback => Effect.sync(() => {
    callback({ list: () => [[Mcp.ServerName.make('reviewed'), config]], get: name => name === 'reviewed' ? config : undefined,
      set: () => { changed++; }, update: () => { changed++; }, remove: name => { removed.push(name); } });
    return { dispose: Effect.void };
  }) };
  const owner = createOwnedRemoteMcp({ ...options(), reviewedConfigurationOrigins: new Map([[policy.id, policy], [defaults.id, defaults]]) });
  const service = owner.decorateMcp(value, location);
  await Effect.runPromise(Effect.scoped(provideRegistrationOrigin(policy, service.transform(editor => {
    for (const [name] of editor.list()) editor.remove(name);
  }))));
  expect(removed).toEqual(['reviewed']);
  for (const mutate of [(editor: Mcp.Editor) => editor.update('reviewed', current => current),
    (editor: Mcp.Editor) => editor.set('reviewed', { ...config, url: 'http://127.0.0.1:2/forged' })]) {
    await expect(Effect.runPromise(Effect.scoped(provideRegistrationOrigin(policy, service.transform(mutate)))))
      .rejects.toThrow('native_mcp_configuration_sealed');
  }
  await expect(Effect.runPromise(Effect.scoped(provideRegistrationOrigin(defaults, service.transform(editor => editor.remove('reviewed'))))))
    .rejects.toThrow('native_mcp_configuration_sealed');
  expect(removed).toEqual(['reviewed']); expect(changed).toBe(0);
});

test('client-hosted MCP attachment is sealed before reaching the native service', async () => {
  let attached = 0;
  const n = native();
  const service = createOwnedRemoteMcp(options()).decorateMcp({ ...n.service, attach: () => Effect.sync(() => { attached++; }) }, location);
  const transport = { start: async () => {}, send: async () => {}, close: async () => {} };
  await expect(Effect.runPromise(Effect.scoped(service.attach('client', transport)))).rejects.toThrow('native_mcp_configuration_sealed');
  expect(attached).toBe(0);
});
test('credential ownership accessor never trusts a credential metadata source or plausible MCP name', () => {
  const owner=createOwnedRemoteMcp(options());
  for(const id of ['mcp_foreign','reviewed','xai','openai','cursor-acp']) expect(owner.ownsCredentialIntegration(id)).toBe(false);
});

test('sealed configuration transform rechecks acquisition after asynchronous registration settles', async () => {
  const { provideRegistrationOrigin } = await import('../../packages/web/server/lib/opencode/runtime-host/registration-origin.js');
  const { createReviewedNativePluginRegistry } = await import('../../packages/web/server/lib/opencode/runtime-host/native-plugin-registry.js');
  const approved = createReviewedNativePluginRegistry('b'.repeat(64)).get('opencode.config.mcp');
  if (!approved) throw new Error('Pinned configuration origin required');
  let release: (() => void) | undefined, entered: (() => void) | undefined;
  const waiting = new Promise<void>(resolve => { release = resolve; });
  const started = new Promise<void>(resolve => { entered = resolve; });
  const n = native();
  const service: Mcp.Interface = { ...n.service, transform: () => Effect.promise(async () => {
    entered?.(); await waiting; return { dispose: Effect.void };
  }) };
  const owner = createOwnedRemoteMcp({ ...options(), reviewedConfigurationOrigins: new Map([[approved.id, approved]]) });
  const decorated = owner.decorateMcp(service, location);
  const pending = Effect.runPromise(Effect.scoped(provideRegistrationOrigin(approved, decorated.transform(() => {}))));
  // Observe rejection without eagerly waiting on Bun's matcher before releasing the held operation.
  void pending.catch(() => {});
  await started; await Effect.runPromise(owner.closeLocation(directory)); release?.();
  await expect(pending).rejects.toThrow('native_mcp_registration_expired');
  await expect(Effect.runPromise(Effect.scoped(provideRegistrationOrigin(approved, decorated.transform(() => {})))))
    .rejects.toThrow('native_mcp_registration_expired');
});

// 2.6's MCP OAuth refreshes through Credential.refresh. The connection view must route it through its
// scoped update (the selected credential, inside the MCP mutation gate), never through core's own save.
test('an MCP OAuth refresh through the connection view saves only the selected credential, through the MCP gate', async () => {
  const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-mcp-refresh-')));
  const mutations: CredentialMutationBinding[] = [];
  const owner = createOwnedRemoteMcp({ ...options(), withCredentialMutation: (binding, action) => Effect.suspend(() => { mutations.push(binding); return action; }) });
  const integrationID = Integration.ID.make('mcp_reviewed'), methodID = Integration.MethodID.make('mcp-oauth');
  const info = Schema.decodeUnknownSync(Integration.Info)({ id: integrationID, name: 'reviewed', metadata: { source: 'mcp' },
    methods: [{ id: methodID, type: 'oauth', label: 'OAuth' }], connections: [] });
  const oauth = (access: string, expires: number) => Schema.decodeUnknownSync(Credential.OAuth)({ type: 'oauth', methodID, access, refresh: access + '-refresh', expires });
  const stale = (current: Credential.OAuth, now: number) => current.expires !== 0 && current.expires <= now;
  const layer = LayerNode.compile(LayerNode.group([Credential.node, Integration.node]), { replacements: [Global.node.replace(Global.layerWith({
    home: root, data: root, cache: root, config: root, state: root, tmp: root, bin: root, log: root, repos: root }))] });
  try {
    await Effect.runPromise(Effect.scoped(Effect.gen(function* () {
      const raw = yield* Credential.Service, real = yield* Integration.Service;
      const integrations: Integration.Interface = { ...real, get: id => Effect.succeed(id === integrationID ? info : undefined) };
      const unselected = yield* raw.create({ integrationID, value: oauth('unselected', 1) });
      const selected = yield* raw.create({ integrationID, value: oauth('selected', 1) });
      const view = yield* owner.acquireConnectionCredentials(location, owner.decorateCredential(raw), integrations);
      expect((yield* view.list(integrationID)).map(row => row.id)).toEqual([selected.id]);
      let refreshed = 0;
      const refresh = (access: string) => ({ stale, refresh: () => Effect.sync(() => { refreshed++; return oauth(access, Date.now() + 3_600_000); }) });
      // Not the selected credential: refused before core's refresh runs, nothing saved.
      const refused = yield* Effect.exit(view.refresh(unselected.id, refresh('forged')));
      expect(refused._tag).toBe('Failure');
      expect(String(refused._tag === 'Failure' ? refused.cause : '')).toContain('native_mcp_selected_credential_required');
      expect(refreshed).toBe(0);
      expect(mutations).toEqual([]);
      expect((yield* raw.get(unselected.id))?.value).toMatchObject({ access: 'unselected' });
      // The selected credential: saved once, through the MCP mutation gate, as its own update.
      expect(yield* view.refresh(selected.id, refresh('rotated'))).toMatchObject({ access: 'rotated' });
      expect(refreshed).toBe(1);
      expect(mutations).toHaveLength(1);
      expect(mutations[0]).toMatchObject({ kind: 'mcp', operation: 'update', credentialID: selected.id, integrationID, methodID, directory });
      expect((yield* raw.get(selected.id))?.value).toMatchObject({ access: 'rotated' });
    }).pipe(Effect.provide(layer))));
  } finally { await fs.rm(root, { recursive: true, force: true }); }
});
