// OpenCode 2.6.6 starts drains from a durable doorbell (`session_v2.doorbell`): an admission rings it in
// its own transaction and `poke`s, and a restart, a coalesced wake, a failed drain and a subagent's report
// ring or poke it too. These tests run core's own execution, inbox, store, bus and database under
// DevRyan's gates with a stand-in for the model loop, and hold that every start is admitted exactly once.
import {afterAll,expect,test} from 'bun:test';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import {Context,Deferred,Effect,Layer,Schema} from 'effect';
import {LayerNode} from '@opencode/util/effect/layer-node';
import {Global} from '@opencode/util/global';
import {Bus} from '@opencode/core/bus';
import {Database} from '@opencode/core/database/database';
import {Instance} from '@opencode/core/instance/service';
import {LocationServiceMap} from '@opencode/core/location-service-map';
import {Project} from '@opencode/core/project';
import {SessionEvent} from '@opencode/core/session/event';
import {SessionExecution} from '@opencode/core/session/execution';
import {SessionInbox} from '@opencode/core/session/inbox';
import {SessionMessage} from '@opencode/core/session/message';
import {SessionProjector} from '@opencode/core/session/projector';
import {SessionRestart} from '@opencode/core/session/execution/restart';
import {SessionRunner} from '@opencode/core/session/runner/index';
import {SessionSchema} from '@opencode/core/session/schema';
import {SessionStore} from '@opencode/core/session/store';
import {AbsolutePath} from '@opencode/schema/schema';
import {createAdmissionGates} from '../../packages/web/server/lib/opencode/runtime-host/admission-gates.js';
import {primaryStepOverride} from '../../packages/web/server/lib/opencode/runtime-host/primary-step.js';
import {HostRefusal} from '../../packages/web/server/lib/opencode/runtime-host/host-refusal.js';
import {OperationPermitRef,type NativeAdmissionBridge} from '../../packages/web/server/lib/opencode/runtime-host/native-admission-contract.js';

const roots:string[]=[];
afterAll(()=>Promise.all(roots.map(root=>fs.rm(root,{recursive:true,force:true}))));
const sessionID=SessionSchema.ID.make('ses_doorbell');
const permit={token:'b'.repeat(64),sessionID,revision:0};

type Host=Effect.Success<ReturnType<typeof boot>>;
/** One controller lifetime over `root`'s database. `drains` are the drains the stand-in model loop entered. */
const boot=(root:string)=>Effect.gen(function*(){
  const queuedWakes:string[]=[],operations:string[]=[],deferred:string[]=[],drains:string[][]=[],steps:string[][]=[];
  const authorized:string[]=[],stepped:unknown[]=[],asked:(readonly string[])[]=[];
  const control={onAuthorize:async():Promise<void>=>{},noStepOwed:async():Promise<boolean>=>true,crashBeforeDrain:false,stepping:false,held:false,refuse:undefined as string|undefined,breakStart:false,breakObserver:false,afterRefusal:Effect.void as Effect.Effect<void,unknown>,duringRefusal:async()=>{},beforeStart:Effect.void as Effect.Effect<void,unknown>,duringDrain:Effect.void as Effect.Effect<void,unknown>,fail:false};
  const bridge:NativeAdmissionBridge={awaitReady:async()=>{},
    authorize:async request=>{operations.push(request.operation);
      if(control.held&&request.sessionID&&!request.operation.startsWith('execution.deferred'))throw new HostRefusal('native_session_held',409,request.operation,request.sessionID);
      if(control.refuse===request.operation){await control.duringRefusal();throw new HostRefusal('native_operation_denied',403,request.operation,request.sessionID);}
      return {token:'b'.repeat(64),sessionID:request.sessionID,revision:0};},
    recheck:async()=>{},release:async()=>{},sealPrompt:async()=>({}),verifyAccepted:async()=>{},registerShellJob:async()=>{},sealSynthetic:async()=>({}),
    queuedAdmissionCommitted:async()=>{},queuedDeliveryAuthorized:async input=>{authorized.push(input.messageID);await control.onAuthorize();},noStepOwed:async input=>{asked.push(input.jobIDs);return control.noStepOwed();},queuedBlocked:async()=>{},queuedWake:async id=>{queuedWakes.push(id);},deferContinuation:async(_id,operation)=>{deferred.push(operation);},hold:async()=>{control.held=true;},releaseHold:async()=>{control.held=false;},isHeld:async()=>{const after=control.afterRefusal;if(operations.at(-1)==='store.claim'){control.afterRefusal=Effect.void;await Effect.runPromise(after);}return control.held;}};
  let core:SessionExecution.Interface|undefined;
  const gates=createAdmissionGates({bridge,nativePlugins:new Map(),executeOwned:call=>call.executeNative(),executionActivity:inner=>{core=inner;return inner;}});
  let inbox:Context.Service.Shape<typeof SessionInbox.Service>|undefined,eventBus:Bus.Interface|undefined;
  const runner=gates.decorateRunner(SessionRunner.Service.of({drain:input=>Effect.gen(function*(){
    if(control.crashBeforeDrain)return yield* Effect.interrupt;
    if(!inbox)return yield* Effect.die('inbox missing');
    const took:string[]=[];drains.push(took);
    // Like the model loop: every steer at once, then the queue one prompt at a time, until nothing is left.
    for(;;){
      const before=yield* inbox.list(input.sessionID);
      const promoted=yield* inbox.promote(input.sessionID,'input').pipe(Effect.orDie);
      // Core's own plan puts a Compact first. Its loop then takes it by these events and looks at the inbox again.
      if(promoted===undefined){
        const compact=before.find(item=>item.type==='compaction');if(!compact||!eventBus)return yield* Effect.die('unexpected control input');
        yield* eventBus.publishAll([[SessionEvent.InboxDelivered,{sessionID:input.sessionID,inboxID:compact.id}],[SessionEvent.Compaction.Started,{sessionID:input.sessionID,reason:'manual',inputID:compact.id}]]);
        yield* eventBus.publish(SessionEvent.Compaction.Ended,Schema.decodeUnknownSync(SessionEvent.Compaction.Ended.data)({sessionID:input.sessionID,reason:'manual',model:{providerID:'fixture',id:'m1'},text:'summary'}));
      }
      const left=new Set((yield* inbox.list(input.sessionID)).map(item=>item.id)),taken=before.filter(item=>!left.has(item.id));
      took.push(...taken.map(item=>item.id));if(taken.length)steps.push(taken.map(item=>item.id));
      yield* control.duringDrain.pipe(Effect.orDie);
      if(control.fail){control.fail=false;return yield* Effect.die(new Error('model loop failed'));}
      if(!taken.length)return SessionRunner.DrainResult.Complete();
    }
  })}));
  // The gates read the newest input just before core's start transaction: the last moment for a Stop to land.
  const beforeStart=<E,R>(layer:Layer.Layer<Database.Service,E,R>)=>Layer.effect(Database.Service,Effect.gen(function*(){
    const database=yield* Database.Service,client=database.db.$client;
    const watched=new Proxy(client,{get:(target,key)=>key!=='unsafe'?Reflect.get(target,key):<A extends object>(statement:string,params?:ReadonlyArray<unknown>)=>{
      const rows=target.unsafe<A>(statement,params);
      return statement.startsWith('SELECT coalesce(max(enqueued_seq)')?rows.pipe(Effect.tap(()=>Effect.suspend(()=>{const land=control.beforeStart;control.beforeStart=Effect.void;return land;}).pipe(Effect.orDie))):rows;}});
    return {...database,db:new Proxy(database.db,{get:(target,key)=>{const value:unknown=key==='$client'?watched:Reflect.get(target,key);return typeof value==='function'&&key!=='$client'?value.bind(target):value;}})};
  })).pipe(Layer.provide(layer));
  const services=Context.makeUnsafe<Instance.Services>(new Map(Context.make(SessionRunner.Service,runner).mapUnsafe));
  const layer=LayerNode.compile(LayerNode.group([Bus.node,Database.node,Project.node,SessionProjector.node,SessionStore.node,SessionInbox.node,SessionExecution.node,SessionRestart.node]),{replacements:[
    Global.node.replace(Global.layerWith({home:root,data:root,cache:root,config:root,state:root,tmp:root,bin:root,log:root,repos:root})),
    LocationServiceMap.node.mock({get:()=>Layer.unwrap(Effect.die('no location here'))}),
    Instance.node.replace(Layer.succeed(Instance.Service,Instance.Service.of({provide:()=>effect=>effect.pipe(Effect.provideContext(services))}))),
    Database.node.replace(Database.configured({path:path.join(root,'native.db')}).mapLayer(layer=>gates.captureDatabase(beforeStart(layer)))),
    // The product's bus: observers of a published event, and through them a parent waiting for its child.
    primaryStepOverride(async(_method,input)=>{if(!control.stepping)throw Error('no steps here');stepped.push(Reflect.get(Object(input),'consumed'));return {tracked:false};},undefined,event=>control.breakObserver&&String(Reflect.get(Object(event),'type'))==='session.execution.started'
      ?Effect.die(new HostRefusal('native_session_held',409,'execution.observe',sessionID)):gates.controls.wakeQueuedParents(event),undefined,undefined,undefined,undefined,undefined,undefined,undefined,gates.controls.consumedShellNotices),...gates.overrides]});
  const context=yield* Layer.build(layer);
  const execution=Context.get(context,SessionExecution.Service),bus=Context.get(context,Bus.Service),store=Context.get(context,SessionStore.Service);
  inbox=Context.get(context,SessionInbox.Service);eventBus=bus;
  yield* Effect.promise(()=>gates.controls.openStartup());
  const project=yield* Context.get(context,Project.Service).resolve(AbsolutePath.make(root));
  const created={sessionID,projectID:project.id,location:{directory:root},slug:'doorbell',version:'2.6.6',agent:'build',model:{providerID:'fixture',id:'m1'}};
  if(!(yield* store.get(sessionID)))yield* bus.publish(SessionEvent.Created,Schema.decodeUnknownSync(SessionEvent.Created.data)(created));
  operations.length=0;
  const owned=inbox,sql=Context.get(context,Database.Service).db.$client;
  // What core's Session.prompt does: enqueue and ring in one transaction. `poke` is its separate next step.
  const enqueue=(id:string,delivery:'queue'|'steer'='queue')=>owned.admit({id:SessionMessage.ID.make(id),sessionID,wake:true,
    item:{type:'user',delivery,payload:Schema.decodeUnknownSync(SessionInbox.UserPayload)({text:id})}}).pipe(Effect.provideService(OperationPermitRef,permit),Effect.asVoid);
  const row=sql.unsafe<{doorbell:number;time_suspended:number|null}>('SELECT doorbell,time_suspended FROM session_v2 WHERE id=?',[sessionID]).pipe(Effect.orDie,Effect.map(rows=>({ringing:rows[0]?.doorbell===1,claimed:rows[0]?.time_suspended!=null})));
  // What the page and a waiting parent are told: every execution event, in order.
  let starts=0;const told:string[]=[],failures:string[]=[];
  yield* bus.listen(event=>Effect.sync(()=>{if(event.type===SessionEvent.Execution.Started.type)starts++;
    if(event.type.startsWith('session.execution.'))told.push(event.type.slice('session.execution.'.length));
    if(event.type===SessionEvent.Execution.Failed.type)failures.push(Schema.decodeUnknownSync(Schema.toType(SessionEvent.Execution.Failed.data))(event.data).error.message);}));
  yield* bus.project(SessionEvent.Execution.Started,()=>control.breakStart?Effect.die(new Error('database is locked')):Effect.void);
  const started=Effect.sync(()=>starts);
  const count=(operation:string)=>operations.filter(value=>value===operation).length;
  const settled=execution.awaitIdle(sessionID).pipe(Effect.timeout('5 seconds'),Effect.orDie);
  if(!core)throw Error('core execution missing');
  return {restart:Context.get(context,SessionRestart.Service),gates,control,operations,deferred,drains,steps,authorized,asked,stepped,execution,core,inbox:owned,sql,enqueue,row,started,told,failures,bus,created,queuedWakes,count,settled,
    pending:owned.list(sessionID).pipe(Effect.map(items=>items.map((item):string=>item.id))),
    admitted:()=>({claim:count('store.claim'),drain:count('runner.drain')})};
});
const lifetime=(root:string,run:(host:Host)=>Effect.Effect<void,unknown>)=>Effect.runPromise(Effect.scoped(boot(root).pipe(Effect.flatMap(run),Effect.timeout('20 seconds'))));
const scratch=async()=>{const root=await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(),'devryan-doorbell-')));roots.push(root);return root;};
const check=(name:string,run:(host:Host)=>Effect.Effect<void,unknown>)=>test(name,async()=>lifetime(await scratch(),run));

check('a prompt (enqueue, ring, poke) is admitted as one wake, one claim and one drain',h=>Effect.gen(function*(){
  yield* h.enqueue('msg_one');yield* h.execution.poke(sessionID);yield* h.settled;
  expect(h.drains).toEqual([['msg_one']]);
  expect(h.operations.filter(name=>name!=='inbox.admit')).toEqual(['execution.wake','store.claim','runner.drain']);
  expect(yield* h.row).toEqual({ringing:false,claimed:false});expect(yield* h.started).toBe(1);
}));
check('wake, resume and a continued turn are each admitted once',h=>Effect.gen(function*(){
  yield* h.execution.wake(sessionID);yield* h.settled;
  expect(h.operations).toEqual(['execution.wake','store.claim','runner.drain']);h.operations.length=0;
  yield* h.execution.resume(sessionID);expect(h.operations).toEqual(['execution.resume','store.claim','runner.drain']);h.operations.length=0;
  yield* h.core.resume(sessionID,{continued:true});expect(h.operations).toEqual(['store.claim','runner.drain']);
}));
check('pokes behind an active drain coalesce into one more admitted drain',h=>Effect.gen(function*(){
  let rang=false;
  h.control.duringDrain=Effect.suspend(()=>{if(rang)return Effect.void;rang=true;
    return Effect.gen(function*(){yield* h.enqueue('msg_two','steer');yield* h.execution.poke(sessionID);yield* h.enqueue('msg_three','steer');yield* h.execution.poke(sessionID);});});
  yield* h.enqueue('msg_one');yield* h.execution.poke(sessionID);yield* h.settled;
  // The first drain still sees both; the doorbell they rang starts exactly one more, which finds nothing to do.
  expect(h.drains).toEqual([['msg_one','msg_two','msg_three'],[]]);
  expect(h.admitted()).toEqual({claim:1,drain:2});expect(h.count('execution.wake')).toBe(3);
}));
check('a drain that core starts itself (a subagent report, a background result) is admitted once',h=>Effect.gen(function*(){
  yield* h.enqueue('msg_report','steer');
  // Core's report and background paths poke the coordinator directly, not the decorated service.
  yield* h.core.poke(sessionID);yield* h.settled;
  expect(h.drains).toEqual([['msg_report']]);expect(h.admitted()).toEqual({claim:1,drain:1});
}));
check('a failed drain with more queued work continues through the same gates',h=>Effect.gen(function*(){
  yield* h.enqueue('msg_one');yield* h.enqueue('msg_two');h.control.fail=true;
  yield* h.execution.poke(sessionID);yield* h.settled;
  expect(h.drains.flat()).toEqual(['msg_one','msg_two']);expect(h.admitted().drain).toBe(h.drains.length);
  expect(h.admitted().claim).toBe(yield* h.started);
}));
test('a doorbell left ringing by a crash starts nothing by itself and is admitted once when work resumes',async()=>{
  const root=await scratch();
  await lifetime(root,h=>h.enqueue('msg_crashed'));
  await lifetime(root,h=>Effect.gen(function*(){
    expect(yield* h.row).toEqual({ringing:true,claimed:false});yield* Effect.sleep('50 millis');
    expect(h.drains).toEqual([]);expect(h.operations).toEqual([]);
    yield* h.execution.poke(sessionID);yield* h.settled;
    expect(h.drains).toEqual([['msg_crashed']]);expect(h.admitted()).toEqual({claim:1,drain:1});
  }));
  await lifetime(root,h=>Effect.gen(function*(){
    yield* h.execution.poke(sessionID);yield* h.settled;expect(h.drains).toEqual([]);expect(h.operations).toEqual(['execution.wake']);
  }));
});
check('a poke on a held session is deferred, and the released wake drains it once',h=>Effect.gen(function*(){
  yield* h.enqueue('msg_held');h.control.held=true;
  yield* h.execution.poke(sessionID);yield* h.settled;
  expect(h.deferred).toEqual(['execution.wake']);expect(h.drains).toEqual([]);expect(yield* h.started).toBe(0);
  h.control.held=false;
  expect(yield* Effect.promise(()=>h.gates.controls.wakeDeferredOwned({sessionID,permit}))).toMatchObject({kind:'registered'});yield* h.settled;
  expect(h.drains).toEqual([['msg_held']]);expect(h.admitted()).toEqual({claim:1,drain:1});
}));
check('a start core makes itself on a held session claims nothing, does not spin and is deferred',h=>Effect.gen(function*(){
  yield* h.enqueue('msg_held');h.control.held=true;
  yield* h.core.poke(sessionID);yield* h.settled;
  expect(h.admitted()).toEqual({claim:1,drain:0});expect(h.deferred).toEqual(['execution.wake']);
  expect(yield* h.started).toBe(0);expect(yield* h.row).toEqual({ringing:false,claimed:false});expect(yield* h.pending).toEqual(['msg_held']);expect(h.told).toEqual([]);
  h.control.held=false;
  yield* Effect.promise(()=>h.gates.controls.wakeDeferredOwned({sessionID,permit}));yield* h.settled;
  expect(h.drains).toEqual([['msg_held']]);
}));
check('input that arrives while a start is refused keeps its own doorbell',h=>Effect.gen(function*(){
  yield* h.enqueue('msg_refused');h.control.refuse='store.claim';
  h.control.afterRefusal=Effect.suspend(()=>{h.control.refuse=undefined;return h.enqueue('msg_new');});
  yield* h.core.poke(sessionID);yield* h.settled;
  expect(h.drains).toEqual([['msg_refused','msg_new']]);expect(h.admitted()).toEqual({claim:2,drain:1});expect(yield* h.started).toBe(1);expect(h.told).toEqual(['failed','started','succeeded']);
}));
check('a refused start does not spin: the doorbell it could not take is silenced and the work stays queued',h=>Effect.gen(function*(){
  yield* h.enqueue('msg_refused');h.control.refuse='store.claim';
  yield* h.core.poke(sessionID);yield* h.settled;
  expect(h.admitted()).toEqual({claim:1,drain:0});expect(yield* h.row).toEqual({ringing:false,claimed:false});expect(yield* h.pending).toEqual(['msg_refused']);
  // The person is told once, with the refusal, as in 2.6.1.
  expect(h.told).toEqual(['failed']);expect(h.failures[0]).toContain('native_operation_denied');
  h.control.refuse=undefined;yield* h.enqueue('msg_next');yield* h.execution.poke(sessionID);yield* h.settled;
  expect(h.drains.flat()).toEqual(['msg_refused','msg_next']);expect(h.told).toEqual(['failed','started','succeeded']);
}));
check('a start that breaks for any other reason ends the same way: one failure, no spin, no claim left',h=>Effect.gen(function*(){
  yield* h.enqueue('msg_broken');h.control.breakStart=true;
  yield* h.core.poke(sessionID);yield* h.settled;
  expect(h.told).toEqual(['failed']);expect(h.failures[0]).toContain('database is locked');
  expect(h.drains).toEqual([]);expect(yield* h.row).toEqual({ringing:false,claimed:false});expect(yield* h.pending).toEqual(['msg_broken']);
}));
check('an observer that fails after the claim ends the start too, whatever its reason',h=>Effect.gen(function*(){
  yield* h.enqueue('msg_observed');h.control.breakObserver=true;
  yield* h.core.poke(sessionID);yield* h.settled;
  expect(h.told).toEqual(['started','failed']);expect(h.drains).toEqual([]);expect(yield* h.row).toEqual({ringing:false,claimed:false});
}));
check('a prompt waiting behind a child is woken when the start of that child is refused',h=>Effect.gen(function*(){
  const child=SessionSchema.ID.make('ses_child');
  yield* h.bus.publish(SessionEvent.Created,Schema.decodeUnknownSync(SessionEvent.Created.data)({...h.created,sessionID:child,parentID:sessionID,slug:'child'}));
  yield* h.inbox.admit({id:SessionMessage.ID.make('msg_parent'),sessionID,wake:false,item:{type:'user',delivery:'queue',
    payload:Schema.decodeUnknownSync(SessionInbox.UserPayload)({text:'next',metadata:{devryan:{origin:'human'}}})}}).pipe(Effect.provideService(OperationPermitRef,permit));
  yield* h.sql.unsafe('UPDATE session_v2 SET doorbell=1 WHERE id=?',[child]).pipe(Effect.orDie);h.control.refuse='store.claim';
  yield* h.core.poke(child);yield* h.core.awaitIdle(child);
  expect(h.told).toEqual(['failed']);
  for(let turn=0;turn<200&&!h.queuedWakes.length;turn++)yield* Effect.sleep('5 millis');
  expect(h.queuedWakes).toEqual([sessionID]);
}));
check('a refused start of a claimed session releases the claim a crash left',h=>Effect.gen(function*(){
  yield* h.enqueue('msg_claimed');yield* h.sql.unsafe('UPDATE session_v2 SET time_suspended=1 WHERE id=?',[sessionID]).pipe(Effect.orDie);h.control.refuse='store.claim';
  yield* h.core.poke(sessionID);yield* h.settled;
  expect(h.told).toEqual(['failed']);expect(yield* h.row).toEqual({ringing:false,claimed:false});
}));
check('a refused resume fails for its caller and is told once',h=>Effect.gen(function*(){
  h.control.refuse='store.claim';
  expect((yield* Effect.exit(h.core.resume(sessionID)))._tag).toBe('Failure');yield* h.settled;
  expect(h.told).toEqual(['failed']);expect(h.admitted()).toEqual({claim:1,drain:0});
}));
check('a hold released while its refusal is handled does not lose the wake',h=>Effect.gen(function*(){
  yield* h.enqueue('msg_held');h.control.held=true;h.control.afterRefusal=Effect.sync(()=>{h.control.held=false;});
  yield* h.core.poke(sessionID);yield* h.settled;
  expect(h.deferred).toEqual([]);expect(h.drains).toEqual([['msg_held']]);expect(h.admitted()).toEqual({claim:2,drain:1});expect(h.told).toEqual(['started','succeeded']);
}));
check('Stop between an admission and its poke wins, and the next prompt runs the queue in order',h=>Effect.gen(function*(){
  yield* h.enqueue('msg_stopped');yield* h.execution.interrupt(sessionID);
  yield* h.execution.poke(sessionID);yield* h.settled;
  expect(h.drains).toEqual([]);expect(yield* h.pending).toEqual(['msg_stopped']);
  yield* h.enqueue('msg_next');yield* h.execution.poke(sessionID);yield* h.settled;
  expect(h.drains.flat()).toEqual(['msg_stopped','msg_next']);expect(h.admitted().drain).toBe(h.drains.length);
}));
const steer=(h:Host,id:string,metadata:Record<string,string>)=>h.inbox.admit({id:SessionMessage.ID.make(id),sessionID,wake:false,item:{type:'synthetic',delivery:'steer',
  payload:Schema.decodeUnknownSync(SessionInbox.SyntheticPayload)({text:'ended',description:'sleep 5',metadata})}}).pipe(Effect.provideService(OperationPermitRef,permit));
const notice=(h:Host,id:string)=>steer(h,id,{source:'shell',jobID:'job_'+id,shellID:'job_'+id});
const human=(h:Host,id:string)=>h.inbox.admit({id:SessionMessage.ID.make(id),sessionID,wake:true,item:{type:'user',delivery:'queue',
  payload:Schema.decodeUnknownSync(SessionInbox.UserPayload)({text:'next',metadata:{devryan:{origin:'human',agent:'build',providerID:'fixture',modelID:'m1'}}})}}).pipe(Effect.provideService(OperationPermitRef,permit));
const turns=(h:Host)=>h.sql.unsafe<{id:string;type:string}>("SELECT id FROM session_message WHERE type IN ('user','synthetic') ORDER BY seq").pipe(Effect.orDie,Effect.map(rows=>rows.map(row=>row.id)));
const inboxRow=(h:Host,id:string)=>h.sql.unsafe('SELECT * FROM session_inbox WHERE id=?',[id]).pipe(Effect.orDie);
check('notices left waiting by a Stop go into the conversation ahead of the next prompt, and one step answers the prompt',h=>Effect.gen(function*(){
  yield* notice(h,'msg_ended');yield* notice(h,'msg_ended_too');yield* human(h,'msg_next');const before=yield* inboxRow(h,'msg_next');
  h.control.onAuthorize=()=>Effect.runPromise(Effect.gen(function*(){expect(yield* inboxRow(h,'msg_next')).toEqual(before);expect(yield* turns(h)).toEqual([]);}));
  yield* h.execution.poke(sessionID);yield* h.settled;
  expect(yield* turns(h)).toEqual(['msg_ended','msg_ended_too','msg_next']);expect(h.steps).toEqual([['msg_next']]);
  expect(h.told).toEqual(['started','succeeded']);expect(h.admitted()).toEqual({claim:1,drain:1});expect(h.authorized).toEqual(['msg_next']);
}));
// The page marks a person's prompt; an API caller without that mark, a recovery and an interview do not have the queued-prompt checks.
for(const metadata of [{devryan:{origin:'unknown'}},{devryan:{origin:'provider-recovery'}},undefined])check(`a queued prompt that is not marked as a person's (${metadata?.devryan.origin??'no mark'}) takes the waiting notices along too`,h=>Effect.gen(function*(){
  yield* notice(h,'msg_ended');yield* h.inbox.admit({id:SessionMessage.ID.make('msg_next'),sessionID,wake:true,item:{type:'user',delivery:'queue',
    payload:Schema.decodeUnknownSync(SessionInbox.UserPayload)({text:'next',...metadata?{metadata}:{}})}}).pipe(Effect.provideService(OperationPermitRef,permit));
  yield* h.execution.poke(sessionID);yield* h.settled;
  expect(yield* turns(h)).toEqual(['msg_ended','msg_next']);expect(h.steps).toEqual([['msg_next']]);
  expect(h.told).toEqual(['started','succeeded']);expect(h.authorized).toEqual([]);expect(h.asked).toEqual([]);
}));
check('a recovery attempt that fails leaves its notices in the conversation for the next prompt, once',h=>Effect.gen(function*(){
  const ask=(id:string,origin:string)=>h.inbox.admit({id:SessionMessage.ID.make(id),sessionID,wake:true,item:{type:'user',delivery:'queue',
    payload:Schema.decodeUnknownSync(SessionInbox.UserPayload)({text:'next',metadata:{devryan:{origin}}})}}).pipe(Effect.provideService(OperationPermitRef,permit));
  yield* notice(h,'msg_ended');yield* ask('msg_recovery','provider-recovery');
  h.control.fail=true;
  yield* h.execution.poke(sessionID);yield* h.settled;
  expect(h.told).toEqual(['started','failed']);expect(yield* turns(h)).toEqual(['msg_ended','msg_recovery']);
  yield* ask('msg_next','unknown');yield* h.execution.poke(sessionID);yield* h.settled;
  expect(yield* turns(h)).toEqual(['msg_ended','msg_recovery','msg_next']);expect(yield* h.pending).toEqual([]);
}));
check('a step names every background notice it answers, once, and no other message',h=>Effect.gen(function*(){
  h.control.stepping=true;let reply=0;
  h.control.duringDrain=Effect.suspend(()=>h.bus.publish(SessionEvent.Step.Started,Schema.decodeUnknownSync(SessionEvent.Step.Started.data)({sessionID,
    assistantMessageID:'msg_reply_'+reply++,agent:'build',model:{providerID:'fixture',id:'m1'},started:1})).pipe(Effect.provideService(OperationPermitRef,permit),Effect.asVoid));
  yield* notice(h,'msg_ended');yield* notice(h,'msg_ended_too');yield* human(h,'msg_next');yield* h.execution.poke(sessionID);yield* h.settled;
  expect(h.stepped[0]).toEqual(['msg_ended','msg_ended_too']);expect(h.stepped.slice(1).filter(Boolean)).toEqual([]);
}));
check('only the first waiting prompt gets the notices; the second keeps its own step',h=>Effect.gen(function*(){
  yield* notice(h,'msg_ended');yield* human(h,'msg_next');
  yield* h.enqueue('msg_second');yield* h.execution.poke(sessionID);yield* h.settled;
  expect(yield* turns(h)).toEqual(['msg_ended','msg_next','msg_second']);expect(h.steps).toEqual([['msg_next'],['msg_second']]);
  expect(h.authorized).toEqual(['msg_next']);
}));
check('a notice that arrives while a turn runs is taken into that turn, and a prompt behind it keeps waiting for its end',h=>Effect.gen(function*(){
  let once=false;h.control.duringDrain=Effect.suspend(()=>{if(once)return Effect.void;once=true;return notice(h,'msg_ended').pipe(Effect.andThen(human(h,'msg_later')));});
  yield* human(h,'msg_first');yield* h.execution.poke(sessionID);yield* h.settled;
  expect(h.steps).toEqual([['msg_first'],['msg_ended'],['msg_later']]);expect(h.authorized).toEqual([]);
}));
check('a drain that continues a turn moves no notice ahead of a prompt',h=>Effect.gen(function*(){
  yield* notice(h,'msg_ended');yield* human(h,'msg_next');
  yield* h.core.resume(sessionID,{continued:true});yield* h.settled;
  expect(h.authorized).toEqual([]);
}));
check('a notice alone, or beside another steer, is left to core',h=>Effect.gen(function*(){
  yield* notice(h,'msg_ended');yield* h.execution.wake(sessionID);yield* h.settled;expect(h.steps).toEqual([['msg_ended']]);
  yield* notice(h,'msg_ended_too');yield* steer(h,'msg_other',{source:'managed'});
  yield* human(h,'msg_next');yield* h.execution.poke(sessionID);yield* h.settled;
  expect(h.authorized).toEqual([]);expect(h.steps).toEqual([['msg_ended'],['msg_ended_too','msg_other'],['msg_next']]);
}));
check('a prompt that may not run refuses the turn before a notice has moved',h=>Effect.gen(function*(){
  yield* notice(h,'msg_ended');yield* human(h,'msg_next');const before=yield* inboxRow(h,'msg_next');
  h.control.onAuthorize=async()=>{throw new HostRefusal('native_queued_input_retained',409,'queued.input.deliver',sessionID);};
  yield* h.execution.poke(sessionID);yield* h.settled;
  expect(h.steps).toEqual([]);expect(yield* turns(h)).toEqual([]);expect(yield* h.pending).toEqual(['msg_ended','msg_next']);expect(yield* inboxRow(h,'msg_next')).toEqual(before);
}));
const compact=(h:Host,id:string,delivery:'steer'|'queue'='steer')=>h.inbox.admitCompaction({id:SessionMessage.ID.make(id),sessionID,delivery}).pipe(Effect.provideService(OperationPermitRef,permit));
for(const delivery of ['steer','queue'] as const)check(`a Compact after a Stop (${delivery}) takes the waiting notices along and starts no step`,h=>Effect.gen(function*(){
  yield* notice(h,'msg_ended');yield* notice(h,'msg_ended_too');yield* compact(h,'msg_compact',delivery);
  yield* h.execution.poke(sessionID);yield* h.settled;
  expect(h.asked).toEqual([['job_msg_ended','job_msg_ended_too']]);expect(yield* turns(h)).toEqual(['msg_ended','msg_ended_too']);
  expect(h.steps).toEqual([['msg_compact']]);expect(h.told).toEqual(['started','succeeded']);expect(yield* h.pending).toEqual([]);
  // The next prompt is answered by one step, and nothing is told again.
  yield* human(h,'msg_next');yield* h.execution.poke(sessionID);yield* h.settled;
  expect(h.steps).toEqual([['msg_compact'],['msg_next']]);expect(yield* turns(h)).toEqual(['msg_ended','msg_ended_too','msg_next']);
}));
check('a notice whose step is still owed gets it after the Compact',h=>Effect.gen(function*(){
  h.control.noStepOwed=async()=>false;yield* notice(h,'msg_ended');yield* compact(h,'msg_compact');
  yield* h.execution.poke(sessionID);yield* h.settled;
  expect(h.asked).toEqual([['job_msg_ended']]);expect(h.steps).toEqual([['msg_compact'],['msg_ended']]);
}));
check('a Compact does not start, and nothing moves, while the host does not answer for the notices',h=>Effect.gen(function*(){
  h.control.noStepOwed=async()=>{throw new Error('host gone');};yield* notice(h,'msg_ended');yield* compact(h,'msg_compact');
  yield* h.execution.poke(sessionID);yield* h.settled;
  expect(h.steps).toEqual([]);expect(yield* turns(h)).toEqual([]);expect(yield* h.pending).toEqual(['msg_ended','msg_compact']);
}));
check('with a prompt behind a Compact the prompt decides, and one step answers it',h=>Effect.gen(function*(){
  yield* notice(h,'msg_ended');yield* compact(h,'msg_compact');yield* human(h,'msg_next');
  yield* h.execution.poke(sessionID);yield* h.settled;
  expect(h.asked).toEqual([]);expect(h.authorized).toEqual(['msg_next']);expect(h.steps).toEqual([['msg_compact'],['msg_next']]);expect(yield* turns(h)).toEqual(['msg_ended','msg_next']);
}));
check('a Compact moves no notice beside another steer, and none when nothing waits',h=>Effect.gen(function*(){
  yield* notice(h,'msg_ended');yield* steer(h,'msg_other',{source:'managed'});yield* compact(h,'msg_compact');
  yield* h.execution.poke(sessionID);yield* h.settled;
  yield* compact(h,'msg_compact_too');yield* h.execution.poke(sessionID);yield* h.settled;
  expect(h.asked).toEqual([]);expect(h.steps).toEqual([['msg_compact'],['msg_ended','msg_other'],['msg_compact_too']]);
}));
check('a session with undone messages keeps its notices where they wait',h=>Effect.gen(function*(){
  yield* notice(h,'msg_ended');yield* human(h,'msg_next');
  yield* h.sql.unsafe('UPDATE session_v2 SET revert=? WHERE id=?',[JSON.stringify({messageID:'msg_undone'}),sessionID]).pipe(Effect.orDie);
  yield* h.execution.poke(sessionID);yield* h.settled;
  // OpenCode mutes the doorbell of such a session: nothing starts, so nothing moves.
  expect(h.authorized).toEqual([]);expect(h.drains).toEqual([]);expect(yield* h.pending).toEqual(['msg_ended','msg_next']);
}));
check('a prompt behind a child that still has work refuses the turn before a notice has moved',h=>Effect.gen(function*(){
  const child=SessionSchema.ID.make('ses_child');
  yield* h.bus.publish(SessionEvent.Created,Schema.decodeUnknownSync(SessionEvent.Created.data)({...h.created,sessionID:child,parentID:sessionID,slug:'child'}));
  yield* h.sql.unsafe('UPDATE session_v2 SET time_suspended=1 WHERE id=?',[child]).pipe(Effect.orDie);
  yield* notice(h,'msg_ended');yield* human(h,'msg_next');yield* h.execution.poke(sessionID);yield* h.settled;
  expect(h.steps).toEqual([]);expect(yield* turns(h)).toEqual([]);expect(yield* h.pending).toEqual(['msg_ended','msg_next']);
}));
test('a crash after the notices moved leaves the prompt as it was accepted, and nothing starts by itself',async()=>{
  const root=await scratch();let accepted:unknown;
  await lifetime(root,h=>Effect.gen(function*(){
    yield* notice(h,'msg_ended');yield* human(h,'msg_next');accepted=yield* inboxRow(h,'msg_next');
    h.control.crashBeforeDrain=true;yield* h.execution.poke(sessionID);yield* h.settled;
    expect(yield* turns(h)).toEqual(['msg_ended']);expect(yield* inboxRow(h,'msg_next')).toEqual(accepted as never);
    // A killed controller leaves its claim; the start had already taken the doorbell.
    yield* h.sql.unsafe('UPDATE session_v2 SET time_suspended=1 WHERE id=?',[sessionID]).pipe(Effect.orDie);
  }));
  await lifetime(root,h=>Effect.gen(function*(){
    yield* Effect.sleep('50 millis');expect(h.drains).toEqual([]);expect(yield* inboxRow(h,'msg_next')).toEqual(accepted as never);
    yield* h.execution.wake(sessionID);yield* h.settled;
    expect(yield* turns(h)).toEqual(['msg_ended','msg_next']);expect(h.steps).toEqual([['msg_next']]);
  }));
});
check('a Stop that takes the doorbell just before the start shows no failure and keeps the prompt',h=>Effect.gen(function*(){
  yield* h.enqueue('msg_stopped');
  // The first thing core's Stop does; the start then finds nothing to take and fails with core's own `Silenced`.
  let landed=false;h.control.beforeStart=h.sql.unsafe('UPDATE session_v2 SET doorbell=0 WHERE id=?',[sessionID]).pipe(Effect.tap(()=>Effect.sync(()=>{landed=true;})),Effect.asVoid);
  yield* h.core.poke(sessionID);yield* h.settled;
  expect(landed).toBe(true);expect(h.told).toEqual([]);expect(h.drains).toEqual([]);expect(yield* h.row).toEqual({ringing:false,claimed:false});expect(yield* h.pending).toEqual(['msg_stopped']);
  yield* h.enqueue('msg_next');yield* h.execution.poke(sessionID);yield* h.settled;
  expect(h.drains.flat()).toEqual(['msg_stopped','msg_next']);expect(h.told).toEqual(['started','succeeded']);
}));
check('a Stop that lands while the start is being refused shows no failure and keeps the prompt',h=>Effect.gen(function*(){
  yield* h.enqueue('msg_stopped');h.control.refuse='store.claim';
  // The refusal is decided inside the start's transaction; the Stop is next in line for the database.
  let stopped:Promise<unknown>|undefined;h.control.duringRefusal=async()=>{stopped??=Effect.runPromise(h.execution.interrupt(sessionID));await Bun.sleep(30);};
  yield* h.core.poke(sessionID);yield* h.settled;yield* Effect.promise(async()=>stopped);
  expect(stopped).toBeDefined();expect(h.told.filter(name=>name==='failed')).toEqual([]);expect(h.drains).toEqual([]);expect(yield* h.pending).toEqual(['msg_stopped']);
}));
check('a session without a primary record, a subagent, has the same limit of four continuations in a row',h=>Effect.gen(function*(){
  const again=(span:string)=>h.bus.publish(SessionEvent.Synthetic,{sessionID,text:'again'}).pipe(Effect.withSpan(span),Effect.asVoid,Effect.exit);
  const empty='SessionRunner.continueEmptyResponse',cut='SessionRunner.continueOutputLimit';
  for(const span of [empty,cut,empty,cut])expect((yield* again(span))._tag).toBe('Success');
  for(const [span,type] of [[empty,'empty-response'],[cut,'output-limit']] as const){
    const outcome=SessionExecution.terminal(yield* again(span));
    expect(outcome.type==='failed'?outcome.error.type:outcome.type).toBe(type);
  }
  // Any other synthetic message is not a continuation, and the next run counts from the start.
  expect((yield* again('Session.synthetic'))._tag).toBe('Success');
  yield* h.enqueue('msg_next');yield* h.execution.poke(sessionID);yield* h.settled;
  expect((yield* again(empty))._tag).toBe('Success');
}));
check('a deferred wake on a reverted session waits in the doorbell until the revert is cleared',h=>Effect.gen(function*(){
  yield* h.enqueue('msg_muted');h.control.held=true;yield* h.execution.poke(sessionID);h.control.held=false;
  yield* h.sql.unsafe('UPDATE session_v2 SET doorbell=0, revert=? WHERE id=?',[JSON.stringify({messageID:'msg_target',files:[]}),sessionID]).pipe(Effect.orDie);
  expect(yield* Effect.promise(()=>h.gates.controls.wakeDeferredOwned({sessionID,permit}))).toMatchObject({kind:'idle'});yield* h.settled;
  expect(h.drains).toEqual([]);expect((yield* h.row).ringing).toBe(true);
  yield* h.sql.unsafe('UPDATE session_v2 SET revert=NULL WHERE id=?',[sessionID]).pipe(Effect.orDie);
  yield* h.execution.poke(sessionID);yield* h.settled;expect(h.drains).toEqual([['msg_muted']]);
}));
test('after a crash a subagent\'s claim no longer refuses the next prompt, and the root keeps its own for its recovery',async()=>{
  const root=await scratch(),child=SessionSchema.ID.make('ses_doorbell_child');
  const claims=(h:Host)=>h.sql.unsafe<{id:string;claimed:number}>('SELECT id,time_suspended IS NOT NULL AS claimed FROM session_v2 ORDER BY id').pipe(Effect.orDie,Effect.map(rows=>rows.map(row=>[row.id,Boolean(row.claimed)])));
  const idle=(h:Host)=>Effect.promise(()=>h.gates.controls.queuedPrimaryIdleOwned({sessionID,messageID:'msg_next',permit}).then(()=>'idle',(error:unknown)=>error instanceof HostRefusal?error.code:String(error)));
  await lifetime(root,h=>Effect.gen(function*(){
    yield* h.bus.publish(SessionEvent.Created,Schema.decodeUnknownSync(SessionEvent.Created.data)({...h.created,sessionID:child,parentID:sessionID,slug:'child'}));
    yield* h.sql.unsafe('UPDATE session_v2 SET time_suspended=1').pipe(Effect.orDie);
  }));
  await lifetime(root,h=>Effect.gen(function*(){
    // What the engine runs at its start; core's own restart behind it stays refused.
    h.control.refuse='restart.resume';yield* Effect.exit(h.restart.resumeSuspendedSessions);h.control.refuse=undefined;expect(h.drains).toEqual([]);
    expect(yield* claims(h)).toEqual([[sessionID,true],[child,false]]);
    expect(yield* idle(h)).toBe('native_queued_input_blocked');
    yield* h.sql.unsafe('UPDATE session_v2 SET time_suspended=NULL WHERE id=?',[sessionID]).pipe(Effect.orDie);
    expect(yield* idle(h)).toBe('idle');
    yield* h.sql.unsafe('UPDATE session_v2 SET time_suspended=1 WHERE id=?',[child]).pipe(Effect.orDie);
    expect(yield* idle(h)).toBe('native_queued_input_blocked');
  }));
});
check('a subagent that is running keeps its claim',h=>Effect.gen(function*(){
  const child=SessionSchema.ID.make('ses_doorbell_child'),running=yield* Deferred.make<void>(),finish=yield* Deferred.make<void>();
  const claimed=h.sql.unsafe<{claimed:number}>('SELECT time_suspended IS NOT NULL AS claimed FROM session_v2 WHERE id=?',[child]).pipe(Effect.orDie,Effect.map(rows=>Boolean(rows[0]?.claimed)));
  yield* h.bus.publish(SessionEvent.Created,Schema.decodeUnknownSync(SessionEvent.Created.data)({...h.created,sessionID:child,parentID:sessionID,slug:'child'}));
  h.control.duringDrain=Deferred.succeed(running,undefined).pipe(Effect.andThen(Deferred.await(finish)));
  yield* h.execution.wake(child);yield* Deferred.await(running).pipe(Effect.timeout('5 seconds'));
  yield* h.gates.controls.releaseAbandonedChildClaims;
  expect(yield* claimed).toBe(true);
  yield* Deferred.succeed(finish,undefined);yield* h.execution.awaitIdle(child).pipe(Effect.timeout('5 seconds'));
  expect(yield* claimed).toBe(false);
}));
