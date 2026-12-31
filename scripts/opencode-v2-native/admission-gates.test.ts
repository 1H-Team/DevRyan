import type {ReviewedSkill} from '../../packages/web/server/lib/opencode/runtime-host/reviewed-skills.js';
import { afterAll, expect, test } from 'bun:test';
import { Cause, Context, Effect, Layer, Schema } from 'effect';
import { PermissionPolicy } from '@opencode/core/permission/policy';
import { Tool } from '@opencode/core/tool';
import { Model } from '@opencode/core/model';
import { Image } from '@opencode/core/image';
import { Job } from '@opencode/core/job';
import { Location } from '@opencode/core/location';
import { Form } from '@opencode/core/form';
import { KV } from '@opencode/core/kv';
import { PluginHooks } from '@opencode/core/plugin/hooks';
import { SessionSchema } from '@opencode/core/session/schema';
import { SessionMessage } from '@opencode/core/session/message';
import { Agent } from '@opencode/core/agent';
import { LayerNode } from '@opencode/util/effect/layer-node';
import { Global } from '@opencode/util/global';
import path from 'node:path';
import os from 'node:os';
import fs from 'node:fs/promises';
import { createSessionMutationHost } from '../../packages/harness-runtime/lib/session-mutation-host.js';
import { mkdtempSync, realpathSync } from 'node:fs';
import type { SessionMutationRuntime } from '../../packages/harness-runtime/lib/session-mutation-host.js';
import { createRemoteNativeAdmissionBridge } from '../../packages/web/server/lib/opencode/runtime-host/native-admission-bridge.js';
import { createAdmissionGates, createChildThroughSession, observeDeferredNativeWake, observeOwnedShellNotification, observeOwnedPrimaryInput, runnerDrainTransfer, createRunnerDrainAdmissions } from '../../packages/web/server/lib/opencode/runtime-host/admission-gates.js';
import { SessionExecution } from '@opencode/core/session/execution';
import { SessionInbox } from '@opencode/core/session/inbox';
import { SessionStore } from '@opencode/core/session/store';
import { provideRegistrationOrigin } from '../../packages/web/server/lib/opencode/runtime-host/registration-origin.js';
import type { NativeAdmissionBridge, OperationRequest } from '../../packages/web/server/lib/opencode/runtime-host/native-admission-contract.js';
import { OperationPermitRef, requestPermit, runWithRequestPermit } from '../../packages/web/server/lib/opencode/runtime-host/native-admission-contract.js';
import { HostRefusal, refuseHost, runWithHostRefusal } from '../../packages/web/server/lib/opencode/runtime-host/host-refusal.js';
import { createNativeAdmissionOwner } from '../../packages/web/server/lib/opencode/runtime-host/native-admission-owner.js';
import { createNativePlanDenialOwner } from '../../packages/web/server/lib/opencode/runtime-host/native-plan-denial-owner.js';
const scratchRoots: string[] = [];
afterAll(() => Promise.all(scratchRoots.map(root => fs.rm(root, { recursive: true, force: true }))));
const scratch = async (name: string) => { const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), `devryan-${name}-`))); scratchRoots.push(root); return root; };
// 2.6's Tool and Job graphs reach Global; its default creates OpenCode's directories under the real HOME.
const isolatedGlobal = () => { const root = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'devryan-gates-global-'))); scratchRoots.push(root);
  return Global.node.replace(Global.layerWith({ home: root, data: root, cache: root, config: root, state: root, tmp: root, bin: root, log: root, repos: root })); };

const origin = { kind: 'plugin', id: 'fixture.reviewed', manifestDigest: 'a'.repeat(64), capabilities: ['read'] } as const;
const invocation: Parameters<Tool.Snapshot['execute']>[0] = { sessionID: Schema.decodeUnknownSync(SessionSchema.ID)('ses_fixture'),
  messageID: Schema.decodeUnknownSync(SessionMessage.ID)('msg_fixture'), agent: Schema.decodeUnknownSync(Agent.ID)('fixture'),
  call: { type: 'tool-call', id: 'call_fixture', name: 'fixture', input: { value: 'original' } } };

test('shell reconciliation observes exact raw native sequence and never revives a displaced objective', async () => {
  const sessionID = SessionSchema.ID.make('ses_fixture');
  const decode = Schema.decodeUnknownSync(SessionMessage.Info);
  const notice = decode({ type: 'synthetic', id: 'msg_notice', text: 'terminal shell', time: { created: 1 } });
  const user = decode({ type: 'user', id: 'msg_new_user', text: 'new objective', time: { created: 2 } });
  const assistant = decode({ type: 'assistant', id: 'msg_actual_step', agent: 'fixture',
    model: { providerID: 'sim', id: 'm1' }, content: [], time: { created: 3 } });
  let promoted = true;
  let following: SessionMessage.Info[] = [];
  const store: Pick<SessionStore.Interface, 'message' | 'messages'> = {
    message: () => Effect.succeed(promoted ? { sessionID, message: notice } : undefined),
    messages: input => {
      expect(input).toMatchObject({ sessionID, order: 'asc', cursor: { id: notice.id, direction: 'next' }, limit: 10_001 });
      return Effect.succeed(following);
    },
  };
  const queued = Schema.decodeUnknownSync(SessionInbox.Synthetic)({ type: 'synthetic', id: 'msg_notice', sessionID,
    payload: { text: 'terminal shell' }, delivery: 'steer', time: { created: 1 } });
  let pending: SessionInbox.Info[] = [queued];
  const inbox: Pick<SessionInbox.Interface, 'list'> = { list: () => Effect.succeed(pending) };
  const observe = () => observeOwnedShellNotification(store, inbox, { sessionID, messageID: notice.id });
  expect(await observe()).toEqual({ kind: 'pending', messageID: notice.id, location: 'promoted' });
  following = [user];
  expect(await observe()).toEqual({ kind: 'blocked', messageID: notice.id });
  following = [decode({ type: 'synthetic', id: 'msg_later_notice', text: 'later shell', time: { created: 2 } })];
  expect(await observe()).toEqual({ kind: 'blocked', messageID: notice.id });
  following = [user, assistant];
  expect(await observe()).toEqual({ kind: 'consumed', messageID: notice.id, assistantMessageID: assistant.id });
  // The notice was folded in REST, but remains an exact native Store record.
  following = [assistant];
  expect(await observe()).toEqual({ kind: 'consumed', messageID: notice.id, assistantMessageID: assistant.id });
  promoted = false;
  expect(await observe()).toEqual({ kind: 'pending', messageID: notice.id, location: 'queued' });
  promoted = true; following = [];
  const newInput = Schema.decodeUnknownSync(SessionInbox.User)({ type: 'user', id: 'msg_new_user', sessionID,
    payload: { text: 'new objective' }, delivery: 'queue', time: { created: 2 } });
  pending = [newInput];
  expect(await observe()).toEqual({ kind: 'blocked', messageID: notice.id });
  pending = [];
  expect(await observe()).toEqual({ kind: 'pending', messageID: notice.id, location: 'promoted' });
  promoted = false;
  pending = [];
  await expect(observe()).rejects.toMatchObject({ code: 'native_continuation_notification_unavailable' });
});

test('primary reconciliation requires the exact native user input and rejects newer objective adoption', async () => {
  const sessionID = invocation.sessionID, decode = Schema.decodeUnknownSync(SessionMessage.Info);
  const user = decode({ type: 'user', id: 'msg_todo', text: 'Continue the same open TODO', time: { created: 1 } });
  const assistant = decode({ type: 'assistant', id: 'msg_todo_step', agent: 'fixture', model: { providerID: 'fixture', id: 'm1' }, content: [], time: { created: 2 } });
  let message: Awaited<Effect.Success<ReturnType<SessionStore.Interface['message']>>> = {sessionID,message:user};
  let following: SessionMessage.Info[] = [], pending: SessionInbox.Info[] = [];
  const store: Pick<SessionStore.Interface, 'message' | 'messages'> = {message:()=>Effect.succeed(message),messages:()=>Effect.succeed(following)};
  const inbox: Pick<SessionInbox.Interface, 'list'> = {list:()=>Effect.succeed(pending)};
  const observe = ()=>observeOwnedPrimaryInput(store,inbox,{sessionID,messageID:user.id});
  expect(await observe()).toEqual({kind:'pending',messageID:user.id,location:'promoted'});
  following=[assistant];expect(await observe()).toEqual({kind:'consumed',messageID:user.id,assistantMessageID:assistant.id});
  following=[decode({type:'user',id:'msg_new_user',text:'A different objective',time:{created:2}}),assistant];
  expect(await observe()).toEqual({kind:'blocked',messageID:user.id});
  following=[];
  message=undefined;
  pending=[Schema.decodeUnknownSync(SessionInbox.User)({type:'user',id:user.id,sessionID,payload:{text:'Continue the same open TODO'},delivery:'queue',time:{created:1}})];
  expect(await observe()).toEqual({kind:'pending',messageID:user.id,location:'queued'});
  // A background command's notice waits for a prompt: it never keeps one from being resumed. Any other synthetic input does.
  const waits = (id: string, metadata: Record<string, string>) => Schema.decodeUnknownSync(SessionInbox.Synthetic)({type:'synthetic',id,sessionID,
    payload:{text:'A command ended',metadata},delivery:'steer',time:{created:1}});
  const own = pending;
  pending=[waits('msg_notice',{source:'shell',jobID:'sh_1',shellID:'sh_1'}),...own];
  expect(await observe()).toEqual({kind:'pending',messageID:user.id,location:'queued'});
  const queuedMessage = message; message={sessionID,message:user};
  expect(await observe()).toEqual({kind:'pending',messageID:user.id,location:'promoted'});
  message=queuedMessage;
  pending=[waits('msg_foreign',{source:'other'}),...own];
  expect(await observe()).toEqual({kind:'blocked',messageID:user.id});
  pending=own;
  pending.push(Schema.decodeUnknownSync(SessionInbox.User)({type:'user',id:'msg_new_user',sessionID,payload:{text:'New objective'},delivery:'queue',time:{created:2}}));
  expect(await observe()).toEqual({kind:'blocked',messageID:user.id});
  pending=[Schema.decodeUnknownSync(SessionInbox.Synthetic)({type:'synthetic',id:user.id,sessionID,payload:{text:'A shell notification'},delivery:'steer',time:{created:1}})];
  await expect(observe()).rejects.toMatchObject({code:'native_continuation_notification_unavailable',operation:'primary.continue'});
  message={sessionID,message:decode({type:'synthetic',id:user.id,text:'A shell notification',time:{created:1}})};
  await expect(observe()).rejects.toMatchObject({code:'native_continuation_notification_unavailable'});
  message={sessionID:SessionSchema.ID.make('ses_other'),message:user};
  await expect(observe()).rejects.toMatchObject({code:'native_continuation_notification_unavailable'});
});

test('deferred wake uses current native inbox/activity and never resurrects consumed history', async () => {
  let active = false, pending: SessionInbox.Info[] = [];
  const inbox: Pick<SessionInbox.Interface, 'list'> = { list: id => {
    expect(id).toBe(invocation.sessionID); return Effect.succeed(pending);
  } };
  const execution: Pick<SessionExecution.Interface, 'isActive'> = { isActive: id => {
    expect(id).toBe(invocation.sessionID); return Effect.succeed(active);
  } };
  const observe = () => Effect.runPromise(observeDeferredNativeWake(inbox, execution, invocation.sessionID));
  expect(await observe()).toBe('idle');
  active = true;
  expect(await observe()).toBe('active');
  pending = [Schema.decodeUnknownSync(SessionInbox.User)({ type: 'user', id: 'msg_deferred', sessionID: invocation.sessionID,
    payload: { text: 'current admitted input' }, delivery: 'queue', time: { created: 1 } })];
  expect(await observe()).toBe('pending');
  active = false;
  expect(await observe()).toBe('pending');
  // Once native promotion consumes the inbox, old transcript messages are
  // intentionally not consulted and cannot turn wake into a forced resume.
  pending = [];
  expect(await observe()).toBe('idle');
});
// 2.6's runner.drain says where it picks up (`at`; 2.2.6: `force`). A swapped mapping makes the
// owned primary/shell reconciliation wait 30 s for an admission that never fires.
test('runner.drain hands an unforced fresh drain to the wake admission and a forced or continued one to the resume admission', () => {
  const sessionID = 'ses_fixture';
  expect(runnerDrainTransfer({ sessionID, at: { _tag: 'Fresh', forced: false }, promotable: true })).toBe('wake');
  expect(runnerDrainTransfer({ sessionID, promotable: true })).toBe('wake');
  expect(runnerDrainTransfer({ sessionID, at: { _tag: 'Fresh', forced: true }, promotable: true })).toBe('resume');
  expect(runnerDrainTransfer({ sessionID, at: { _tag: 'Continue', step: 1 }, promotable: false })).toBe('resume');
  // `forced` unset (2.2.6: `force` unset) and a between-turns position transfer nothing.
  for (const at of [{ _tag: 'Fresh' }, { _tag: 'BetweenTurns' }]) expect(runnerDrainTransfer({ sessionID, at })).toBeUndefined();
  expect(runnerDrainTransfer(undefined)).toBeUndefined();
});
// The gate's drain call site asks this owner for the request's admission. A wake registered by the
// deferred-wake or queued-primary path is handed only to an unforced fresh drain of its session; a
// resume registered by the shell or promoted-primary path only to a forced or continued drain.
test('runner.drain call site hands each registered admission only to its own drain kind and session', () => {
  const sessionID = 'ses_fixture', drain = (at?: unknown, session = sessionID) =>
    ({ operation: 'runner.drain', sessionID: session, input: { sessionID: session, ...(at ? { at } : {}) } });
  const admissions = createRunnerDrainAdmissions<string>();
  admissions.of('wake').set(sessionID, 'wake-admission');
  expect(admissions.forRequest(drain({ _tag: 'Fresh', forced: false }))).toBe('wake-admission');
  expect(admissions.forRequest(drain())).toBe('wake-admission');
  expect(admissions.forRequest(drain({ _tag: 'Fresh', forced: true }))).toBeUndefined();
  expect(admissions.forRequest(drain({ _tag: 'Continue', step: 1 }))).toBeUndefined();
  admissions.of('wake').delete(sessionID);
  admissions.of('resume').set(sessionID, 'resume-admission');
  expect(admissions.forRequest(drain({ _tag: 'Fresh', forced: true }))).toBe('resume-admission');
  expect(admissions.forRequest(drain({ _tag: 'Continue', step: 1 }))).toBe('resume-admission');
  expect(admissions.forRequest(drain({ _tag: 'Fresh', forced: false }))).toBeUndefined();
  expect(admissions.forRequest(drain())).toBeUndefined();
  // Another session, another operation and a between-turns drain take nothing.
  expect(admissions.forRequest(drain({ _tag: 'Continue', step: 1 }, 'ses_other'))).toBeUndefined();
  expect(admissions.forRequest({ operation: 'execution.resume', sessionID, input: { sessionID, at: { _tag: 'Continue', step: 1 } } })).toBeUndefined();
  expect(admissions.forRequest(drain({ _tag: 'BetweenTurns' }))).toBeUndefined();
});
function fixture(overrides: Partial<Pick<NativeAdmissionBridge, 'authorize' | 'release'>> = {}, skills:readonly ReviewedSkill[]=[]) {
  const requests: OperationRequest[] = [], dispatched: unknown[] = [];
  let unguarded = 0;
  const bridge: NativeAdmissionBridge = { awaitReady: async () => {},
    authorize: async request => { requests.push(request); return { token: 'b'.repeat(64), sessionID: request.sessionID, revision: 0 }; },
    recheck: async () => {}, release: async () => {}, sealPrompt: async () => ({}), verifyAccepted: async () => {},
    registerShellJob: async () => {}, sealSynthetic: async () => ({}),
    deferContinuation: async () => {}, hold: async () => {}, releaseHold: async () => {}, isHeld: async () => false, ...overrides };
  const gates = createAdmissionGates({ bridge, nativePlugins: new Map(), reviewedSkillsForDirectory:()=>skills, executeOwned: call => {
    dispatched.push(call.input); return call.executeNative();
  } });
  const image: Image.Interface = { normalize: (_resource, content) => Effect.succeed(content),
    transform: () => Effect.succeed({ dispose: Effect.void }), reload: () => Effect.void };
  const competing = Tool.Service.of({ list: () => Effect.succeed([]), reload: () => Effect.void,
    transform: () => Effect.succeed({ dispose: Effect.void }),
    snapshot: () => Effect.succeed({ definitions: [], execute: () => Effect.sync(() => { unguarded++; return { content: [] }; }) }),
    codeModeTools: () => Effect.die(new Error('unexpected Code Mode tools')), discard: () => Effect.void,
    check: () => Effect.die(new Error('unexpected Code Mode check')) });
  const models: Model.Interface = { get: () => Effect.succeed(undefined), all: () => Effect.succeed([]),
    available: () => Effect.succeed([]), default: () => Effect.succeed(undefined), small: () => Effect.succeed(undefined),
    reload: () => Effect.void, transform: () => Effect.succeed({ dispose: Effect.void }) };
  const location = Schema.decodeUnknownSync(Location.Info)({ directory: '/fixture/project',
    project: { id: 'global', directory: '/fixture/project', canonical: '/fixture/project' } });
  const layer = LayerNode.compile(LayerNode.group([Tool.node, PluginHooks.node]), {
    replacements: [isolatedGlobal(), Tool.node.replace(Layer.succeed(Tool.Service, competing)), Image.node.replace(Layer.succeed(Image.Service, image)),
      Model.node.replace(Layer.succeed(Model.Service, models)), Location.node.replace(Layer.succeed(Location.Service, location)), ...gates.overrides],
  });
  return { gates, layer, bridge, requests, dispatched, location, unguarded: () => unguarded };
}

test('committed native inbox verification releases its lock before synchronous reconciliation and propagates refusal', async () => {
  const f = fixture(); await f.gates.controls.openStartup();
  const permit = { token: 'b'.repeat(64), sessionID: invocation.sessionID, revision: 7 };
  const phases: string[] = [];
  let refused = false;
  // 2.6 keeps the per-session lock on the SessionInbox service instance.
  let lock: Context.Service.Shape<typeof SessionInbox.Service> | undefined;
  Object.assign(f.bridge, { verifyAccepted: async (actual: typeof permit, value: unknown) => {
    expect(actual).toBe(permit);
    expect(value).toBeObject();
    if (value === null || typeof value !== 'object' || !('phase' in value)) throw new Error('Missing verification phase');
    phases.push(String(value.phase));
    if (value.phase === 'committed') {
      // This runs in a separate fiber, just as the owned Node callback returns
      // through the controller's private bridge. The real pinned mutex must be
      // available before any continuation can acquire it.
      if (!lock) throw new Error('Inbox not acquired');
      await Effect.runPromise(lock.serialized(invocation.sessionID,
        Effect.sync(() => { phases.push('reconciled'); })).pipe(Effect.timeout('1 second')));
      if (refused) throw new HostRefusal('native_permit_invalid', 403, 'inbox.verify', invocation.sessionID);
    }
  } });
  const home = await scratch('native-inbox-lock');
  const layer = LayerNode.compile(SessionInbox.node, { replacements: [
    Global.node.replace(Global.layerWith({ home, data: home, cache: home, config: home, state: home, tmp: home,
      bin: home, log: home, repos: home })), ...f.gates.overrides,
  ] });
  await Effect.runPromise(Effect.scoped(Effect.gen(function* () {
    const inbox = yield* SessionInbox.Service; lock = inbox;
    const request = { id: SessionMessage.ID.make('msg_committed_lock'), sessionID: invocation.sessionID,
      item: { type: 'synthetic' as const, delivery: 'steer' as const, payload: { text: 'owned completion' } } };
    const accepted = yield* inbox.admit(request).pipe(Effect.provideService(OperationPermitRef, permit));
    expect(accepted.id).toBe(request.id);
    expect(accepted.sessionID).toBe(invocation.sessionID);
    expect(phases).toEqual(['preflight', 'committed', 'reconciled']);
    refused = true;
    const failed = yield* Effect.exit(inbox.admit({ ...request, id: SessionMessage.ID.make('msg_refused_lock') })
      .pipe(Effect.provideService(OperationPermitRef, permit)));
    expect(failed._tag).toBe('Failure');
    if (failed._tag === 'Failure') expect(Cause.squash(failed.cause)).toMatchObject({ code: 'native_permit_invalid' });
    expect(phases).toEqual(['preflight', 'committed', 'reconciled', 'preflight', 'committed', 'reconciled']);
  }).pipe(Effect.provide(layer))));
});

test('missing Job cancellation remains a native no-op, while actual and later jobs retain their scopes', async () => {
  const f = fixture(); await f.gates.controls.openStartup();
  let writes = 0;
  const kv: KV.Interface = { get: () => Effect.succeed(undefined),
    set: () => Effect.sync(() => { writes++; }), remove: () => Effect.sync(() => { writes++; }),
    scan: () => Effect.succeed({ entries: [] }) };
  const layer = LayerNode.compile(Job.node, { replacements: [isolatedGlobal(), KV.node.replace(Layer.succeed(KV.Service, kv)), ...f.gates.overrides] });
  await Effect.runPromise(Effect.scoped(Effect.gen(function* () {
    const jobs = yield* Job.Service;
    expect(yield* jobs.cancel(invocation.sessionID)).toBeUndefined();
    expect(yield* jobs.cancel('sh_later')).toBeUndefined();
    expect(f.requests).toEqual([]); expect(writes).toBe(0);
    // A later registration using the earlier missing ID cannot be hit by a
    // delayed cancellation effect. This is the real native Job implementation.
    const actual = yield* jobs.start({ id: 'sh_later', type: 'shell', title: 'owned fixture',
      recovery: { kind: 'shell', sessionID: invocation.sessionID, shellID: 'sh_later', command: 'owned fixture' }, run: Effect.never });
    expect(actual.status).toBe('running');
    const denied = yield* Effect.exit(jobs.cancel(actual.id));
    expect(denied._tag).toBe('Failure');
    if (denied._tag === 'Failure') expect(Cause.squash(denied.cause)).toMatchObject({ code: 'native_job_owner_required', operation: 'job.mutate' });
    expect((yield* jobs.get(actual.id))?.status).toBe('running');
    expect(writes).toBe(0);
    expect(f.requests.map(request => request.operation)).toEqual(['job.shell.start']);
  }).pipe(Effect.provide(layer))));
});
const registration = (tools: Tool.Interface, name = 'fixture') => tools.transform(editor => editor.add({ name,
  input: Schema.Struct({ value: Schema.String }), description: 'Owned fixture tool', options: { codemode: true },
  execute: input => Effect.succeed({ content: JSON.stringify(input) }) })).pipe(Effect.provideService(Location.Service, Schema.decodeUnknownSync(Location.Info)({ directory:'/fixture/project', project:{id:'global',directory:'/fixture/project',canonical:'/fixture/project'} })));

test('permission-filtered registered Plan writers reach the original negative admission owner without execution', async () => {
  let readOnly = true; const cancelled: unknown[] = [], released: unknown[] = [];
  const child = { id: invocation.sessionID, parentID: 'ses_parent', directory: '/fixture/project' };
  const request = { ...invocation, call: { ...invocation.call, name: 'write' } };
  const storage = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(),'devryan-plan-denial-types-')));
  const state = () => ({ held: false, revision: 0, reverting: false, holds: [] });
  const ledger = createSessionMutationHost({directory:storage});
  const runtime: SessionMutationRuntime = { ...ledger,
    registerNativeSession: async () => state(), nativeAdmissionState: async () => state(),
    cancelUnstartedCall: async (input: unknown) => { cancelled.push(input); } };
  const owner = createNativeAdmissionOwner({ runtime, directory: child.directory, ownerID: 'fixture',
    withSessionLock: async (_sessionID, action) => action(),
    getSession: async (id: string) => id === child.id ? child : { id, directory: child.directory }, authorizeOperation: async () => {},
    readPlanPolicy: async () => ({ readOnly }), recordPlanToolDenial: createNativePlanDenialOwner({ runtime,
      readMessage: async () => ({ info: { id: request.messageID, sessionID: child.id, role: 'assistant' },
        parts: [{ type: 'tool', callID: request.call.id, tool: 'write', state: { status: 'pending' } }] }) }) });
  const remote = createRemoteNativeAdmissionBridge({rpc:(method,input)=>owner.handleRpc(method,input)});
  const f = fixture({authorize:remote.authorize,release:async permit=>{released.push(permit);await remote.release(permit);}});
  await f.gates.controls.openStartup();
  try {
    await Effect.runPromise(Effect.scoped(Effect.gen(function* () {
      const tools = yield* Tool.Service;
      const registered = yield* provideRegistrationOrigin(origin, registration(tools, 'write'));
      const snapshot = yield* tools.snapshot(PermissionPolicy.fromRules([{ action: '*', resource: '*', effect: 'deny' }]));
      expect(snapshot.definitions).toEqual([]);
      const denied = yield* Effect.exit(snapshot.execute(request));
      expect(denied._tag).toBe('Failure'); expect(f.dispatched).toEqual([]);
      expect(cancelled).toEqual([{ directory: child.directory, sessionID: child.id, messageID: request.messageID,
        callID: request.call.id, requireAbsent: true, guard: {admissionRevision:0,assertCurrent:expect.any(Function)} }]);
      readOnly = false;
      const stillFiltered = yield* Effect.exit(snapshot.execute(request));
      expect(stillFiltered._tag).toBe('Failure'); expect(cancelled).toHaveLength(1); expect(released).toHaveLength(1);
      yield* registered.dispose;
      yield* Effect.exit(snapshot.execute(request));
      yield* Effect.exit(snapshot.execute({ ...request, call: { ...request.call, name: 'unknown' } }));
      expect(cancelled).toHaveLength(1); expect(f.dispatched).toEqual([]);
    }).pipe(Effect.provide(f.layer))));
  } finally { owner.dispose();await runtime.drain();await ledger.close();await fs.rm(storage,{recursive:true,force:true}); }
});

test('the mandatory native Tool override beats competing replacement and gates final post-hook input without Code Mode', async () => {
  const f = fixture(); await f.gates.controls.openStartup();
  await Effect.runPromise(Effect.scoped(Effect.gen(function* () {
    const tools = yield* Tool.Service, hooks = yield* PluginHooks.Service;
    yield* provideRegistrationOrigin(origin, registration(tools));
    yield* provideRegistrationOrigin(origin, registration(tools, 'execute'));
    yield* hooks.register('tool', 'execute.before', event => Effect.sync(() => { event.input = { value: 'rewritten' }; }));
    const snapshot = yield* tools.snapshot();
    expect(snapshot.definitions.map(value => value.name)).toEqual(['fixture']);
    expect(snapshot.codeModeCatalog).toBeUndefined();
    expect((yield* tools.list())[0]?.options?.codemode).toBe(false);
    yield* snapshot.execute(invocation);
    expect(f.dispatched).toEqual([{ value: 'rewritten' }]);
    expect(f.requests[0]?.input).toEqual({ toolID: 'fixture', callID: 'call_fixture', provenance: origin, input: { value: 'rewritten' } });
    expect(f.unguarded()).toBe(0);
  }).pipe(Effect.provide(f.layer))));
});

test('unknown registrations and stale retained snapshots cannot dispatch a native executor', async () => {
  const f = fixture(); await f.gates.controls.openStartup();
  await Effect.runPromise(Effect.scoped(Effect.gen(function* () {
    const tools = yield* Tool.Service;
    const old = yield* provideRegistrationOrigin(origin, registration(tools));
    const snapshot = yield* tools.snapshot();
    yield* old.dispose;
    yield* provideRegistrationOrigin(origin, registration(tools));
    const stale = yield* Effect.exit(snapshot.execute(invocation));
    expect(stale._tag).toBe('Failure'); expect(f.dispatched).toEqual([]);
    yield* registration(tools, 'unknown');
    const unknown = yield* tools.snapshot();
    const denied = yield* Effect.exit(unknown.execute({ ...invocation, call: { ...invocation.call, name: 'unknown' } }));
    expect(denied._tag).toBe('Failure'); expect(f.dispatched).toEqual([]);
  }).pipe(Effect.provide(f.layer))));
});

test('request-local known refusal translation cannot leak between concurrent requests', async () => {
  const failure = new HostRefusal('held', 409, 'session.prompt', 'ses_fixture');
  const [denied, allowed] = await Promise.all([
    runWithHostRefusal(() => Effect.runPromise(refuseHost(failure))),
    runWithHostRefusal(async () => { await Promise.resolve(); return 'allowed'; }),
  ]);
  expect(denied).toEqual({ ok: false, refusal: failure }); expect(allowed).toEqual({ ok: true, value: 'allowed' });
});

test('private headers validate their bounded shape and retain permits only in the owning request', async () => {
  for (const value of ['{', JSON.stringify({ token: 'a'.repeat(64), revision: -1 }),
    JSON.stringify({ token: 'a'.repeat(64), revision: 0, sessionID: 'other' }), 'a'.repeat(2049)]) {
    const result = await runWithHostRefusal(() => runWithRequestPermit(new Headers({ 'x-devryan-native-permit': value }), async () => 'unreachable'));
    expect(result.ok).toBe(false);
    if (result.ok) throw new Error('Malformed header admitted');
    expect(result.refusal.code).toBe('native_permit_header_invalid');
  }
  const permit = { token: 'a'.repeat(64), revision: 0, sessionID: 'ses_fixture' };
  const [owned, unowned] = await Promise.all([
    runWithRequestPermit(new Headers({ 'x-devryan-native-permit': JSON.stringify(permit) }), async () => { await Promise.resolve(); return requestPermit(); }),
    runWithRequestPermit(new Headers(), async () => requestPermit()),
  ]);
  expect(owned).toEqual(permit); expect(unowned).toBeUndefined(); expect(requestPermit()).toBeUndefined();
});

test('the host child control preserves request authority and rejects directory and foreign existing-ID mismatches', async () => {
  const parentID = SessionSchema.ID.make('ses_parent'), childID = SessionSchema.ID.make('ses_child');
  const info = (id: string, parentID?: string) => Schema.decodeUnknownSync(SessionSchema.Info)({ id, ...(parentID ? { parentID } : {}), projectID: 'prj_fixture',
    cost: 0, tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
    time: { created: 1, updated: 1 }, location: { directory: '/fixture' } });
  const parent = info(parentID), child = info(childID, parentID), foreign = info(childID, 'ses_foreign');
  let creates = 0, returned = child;
  const service = { get: () => Effect.succeed(parent), create: () => Effect.gen(function* () {
    expect((yield* OperationPermitRef)?.sessionID).toBe(parentID); creates++; return returned;
  }) };
  await expect(createChildThroughSession(service, { parentID, id: childID })).rejects.toMatchObject({ code: 'native_child_capability_required' });
  const permit = { token: 'b'.repeat(64), revision: 0, sessionID: parentID };
  await runWithRequestPermit(new Headers({ 'x-devryan-native-permit': JSON.stringify(permit) }), async () => {
    await expect(createChildThroughSession(service, { parentID, id: childID }, '/other')).rejects.toMatchObject({ code: 'native_session_directory_mismatch' });
    expect(creates).toBe(0);
    expect(await createChildThroughSession(service, { parentID, id: childID }, '/fixture')).toEqual(child);
    returned = foreign;
    await expect(createChildThroughSession(service, { parentID, id: childID })).rejects.toMatchObject({ code: 'native_child_identity_mismatch' });
  });
});

test('public form effects bind actual pending session while native scope cleanup stays internal', async()=>{
  const f=fixture();await f.gates.controls.openStartup();
  let denied=false;
  const authorize=f.bridge.authorize;
  Object.assign(f.bridge,{authorize:async (request:OperationRequest)=>{if(denied) throw new HostRefusal('native_permit_invalid',403,request.operation,request.sessionID);return authorize(request);}});
  const home=await scratch('native-form-gate');
  // The Form gate is location-scoped (MCP elicitation attribution); bind the location like the SDK graph does.
  const location=Schema.decodeUnknownSync(Location.Info)({directory:home,project:{id:'global',directory:home,canonical:home}});
  const layer=LayerNode.compile(Form.node,{replacements:[Global.node.replace(Global.layerWith({home,data:home,cache:home,config:home,state:home,tmp:home,bin:home,log:home,repos:home})),
    Location.node.replace(Layer.succeed(Location.Service,location)),...f.gates.overrides]});
  await Effect.runPromise(Effect.scoped(Effect.gen(function*(){
    const forms=yield* Form.Service;
    const input={sessionID:invocation.sessionID,title:'owned fixture',fields:[{key:'answer',type:'string' as const}] as const};
    const answered=yield* forms.create(input);
    yield* forms.reply({id:answered.id,answer:{answer:'yes'}});
    expect(f.requests.at(-1)).toMatchObject({operation:'form.reply',sessionID:invocation.sessionID,input:{id:answered.id,pending:{sessionID:invocation.sessionID}}});
    const pending=yield* forms.create(input);denied=true;
    const failure=yield* Effect.exit(forms.cancel(pending.id));expect(failure._tag).toBe('Failure');
    expect(yield* forms.state(pending.id)).toEqual({status:'pending'});
    // Form.close uses the pinned local cancellation closure rather than a
    // public reply/cancel capability; shutdown must still settle the waiter.
    yield* forms.close;
    expect(yield* forms.state(pending.id)).toEqual({status:'cancelled'});
    expect(f.requests.map(request=>request.operation)).toEqual(['form.reply']);
  }).pipe(Effect.provide(layer))));
});

test('a controller close permanently fences readiness work that was already awaiting hydration',async()=>{
  const f=fixture();let ready:()=>void=()=>{};
  const wait=new Promise<void>(resolve=>{ready=resolve;});
  Object.assign(f.bridge,{awaitReady:()=>wait});
  const opening=f.gates.controls.openStartup();
  f.gates.controls.closePermanently();ready();
  await expect(opening).rejects.toMatchObject({code:'native_controller_stopping'});
  await expect(f.gates.controls.openStartup()).rejects.toMatchObject({code:'native_controller_stopping'});
});

test('reviewed skill schema advertises readable names without replacing native execution provenance',async()=>{
 const skill:ReviewedSkill={id:'devryan-'+'a'.repeat(32),name:'Exact Skill',path:'/fixture/project/SKILL.md',content:'owned',description:'owned',source:'fixture',scope:'project',bodySha256:'b'.repeat(64),fileSha256:'c'.repeat(64),resources:[]};
 const f=fixture({},[skill]);await f.gates.controls.openStartup();
 const native={...origin,kind:'native' as const,id:'opencode.tool.skill'};
 await Effect.runPromise(Effect.scoped(Effect.gen(function*(){
  const tools=yield* Tool.Service;
  yield* provideRegistrationOrigin(native,tools.transform(editor=>editor.add({name:'skill',input:Schema.Struct({id:Schema.String}),description:'Load a skill',execute:()=>Effect.succeed({content:'owned'})})));
  const snapshot=yield* tools.snapshot();
  expect(JSON.stringify(snapshot.definitions[0]?.inputSchema)).toContain('Exact Skill');
  yield* snapshot.execute({...invocation,call:{...invocation.call,name:'skill',input:{id:'Exact Skill'}}});
  expect(f.requests[0]?.input).toEqual({toolID:'skill',callID:'call_fixture',provenance:native,input:{id:'Exact Skill'}});
  expect(f.dispatched).toEqual([{id:'Exact Skill'}]);
 }).pipe(Effect.provide(f.layer),Effect.provideService(Location.Service,f.location))));
});
