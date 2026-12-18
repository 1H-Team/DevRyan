import {expect,test} from 'vitest';
import {Effect} from 'effect';
import {createNativeStreamContinuation} from './native-stream-continuation.js';
import {OperationPermitRef,PublishingBus} from './native-admission-contract.js';

const permit={token:'a'.repeat(64),revision:0,sessionID:'ses_fixture'};
const interrupted='The previous response was interrupted. Continue from where you left off without repeating completed content.';
for(const rejected of ['reserve','bind','missing-permit'])test(`${rejected} ${rejected==='bind'?'remains a defect':'vetoes retry without a defect'}`,async()=>{
 const owner=createNativeStreamContinuation({controllerInstanceID:'fixture',configurationDigest:'d'.repeat(64),rpc:async(_method,payload)=>{
  if(payload.action===rejected)throw Error('refused');return true;
 }});
 const scope={sessionID:'ses_fixture',directory:'/fixture',requestID:'request',execution:{agent:'build',providerID:'fixture',modelID:'model',variant:'default'},
  attempt:{identity:{traceID:'a'.repeat(32),spanID:'b'.repeat(16)},outputStarted:true,outputEventID:'evt_output',assistantMessageID:'msg_assistant'}};
 const prepared={request:{messages:[],tools:[],toolChoice:undefined,generation:undefined,providerOptions:undefined},retry:event=>Effect.sync(()=>{event.decision={retry:true};})};
 const event={decision:{retry:false}};
 const decorated=owner.decorate(scope,prepared);
 const exit=await Effect.runPromise(Effect.exit(decorated.retry(event).pipe(Effect.provideService(OperationPermitRef,rejected==='missing-permit'?undefined:permit))));
 expect(exit._tag).toBe('Success');
 if(rejected!=='bind'){expect(event.decision.retry).toBe(false);return;}
 expect(event.decision.retry).toBe(true);
 const published={id:'evt_synthetic',created:1,type:'session.synthetic',durable:{aggregateID:'ses_fixture',seq:1,version:1},location:{directory:'/fixture'},data:{sessionID:'ses_fixture',text:interrupted}};
 const bind=await Effect.runPromise(Effect.exit(owner.observePublished(published).pipe(Effect.provideService(OperationPermitRef,permit))));
 expect(bind._tag).toBe('Failure');
});

// 2.6 retries a started stream with a fresh assistant and publishes no Synthetic. The host arms the
// reservation when core schedules the retry (start of the wait) and publishes 2.2.6's Synthetic once,
// through the captured bus wrapper, when core reloads history after the wait. A Stop during the wait
// (`session.execution.interrupted`) leaves none. Before publishing, the owner must confirm the
// reservation is still live: a Stop that cancelled the record while its session abort failed
// (`cancelled-abort-failed`: no interrupted event, the wait runs out) leaves none either.
for(const variant of ['reserved','other-assistant','no-bus','unreserved','interrupted-in-wait','cancelled-abort-failed'])test(`retry schedule after output: ${variant}`,async()=>{
 const actions=[];
 const owner=createNativeStreamContinuation({controllerInstanceID:'fixture',configurationDigest:'d'.repeat(64),rpc:async(_method,payload)=>{
  actions.push(payload.action);
  if(payload.action==='confirm'){expect(payload.permit).toBe(permit);if(variant==='cancelled-abort-failed')throw Error('native_stream_continuation_fenced');}
  return true;
 }});
 const scope={sessionID:'ses_fixture',directory:'/fixture',requestID:'request',permit,execution:{agent:'build',providerID:'fixture',modelID:'model',variant:'default'},
  attempt:{identity:{traceID:'a'.repeat(32),spanID:'b'.repeat(16)},outputStarted:true,outputEventID:'evt_output',assistantMessageID:'msg_assistant'}};
 const prepared={request:{messages:[],tools:[],toolChoice:undefined,generation:undefined,providerOptions:undefined},retry:event=>Effect.sync(()=>{event.decision={retry:true};})};
 if(variant!=='unreserved'){
  const event={decision:{retry:false}};
  await Effect.runPromise(owner.decorate(scope,prepared).retry(event).pipe(Effect.provideService(OperationPermitRef,permit)));
  expect(event.decision.retry).toBe(true);
 }
 const log=[];
 const bus={publish:(definition,data)=>Effect.sync(()=>{log.push({type:definition.type,data});})};
 const context=owner.decorateSessionContext({load:selection=>Effect.sync(()=>{log.push({type:'load',sessionID:selection.session.id});return 'loaded';})});
 const load=()=>Effect.runPromise(context.load({session:{id:'ses_fixture'}}).pipe(Effect.provideService(OperationPermitRef,permit)));
 const schedule={id:'evt_retry',created:1,type:'session.retry.scheduled',durable:{aggregateID:'ses_fixture',seq:2,version:1},location:{directory:'/fixture'},data:{sessionID:'ses_fixture',assistantMessageID:variant==='other-assistant'?'msg_other':'msg_assistant',attempt:1,at:1,error:{type:'unknown',message:'interrupted'}}};
 const observe=event=>Effect.runPromise(Effect.exit(owner.observePublished(event).pipe(Effect.provideService(OperationPermitRef,permit),
  Effect.provideService(PublishingBus,variant==='no-bus'?undefined:bus))));
 // A reload before any schedule (the first step, a tool continuation) publishes nothing.
 expect(await load()).toBe('loaded');
 const first=await observe(schedule);
 if(variant==='other-assistant'||variant==='no-bus'){expect(first._tag).toBe('Failure');await load();expect(log.filter(row=>row.type!=='load')).toEqual([]);return;}
 expect(first._tag).toBe('Success');
 // The schedule itself publishes nothing: the wait has only started.
 expect(log.filter(row=>row.type!=='load')).toEqual([]);
 if(variant==='interrupted-in-wait'){
  expect((await observe({id:'evt_interrupted',type:'session.execution.interrupted',data:{sessionID:'ses_fixture'}}))._tag).toBe('Success');
  await load();expect(log.filter(row=>row.type!=='load')).toEqual([]);return;
 }
 // A second schedule (core never sends one for the same reservation) arms nothing more.
 expect((await observe(schedule))._tag).toBe('Success');
 await load();await load();
 if(variant==='cancelled-abort-failed'){
  expect(log.filter(row=>row.type!=='load')).toEqual([]);
  expect(actions.filter(action=>action==='confirm')).toEqual(['confirm']);
  // The pending entry is gone: a later schedule for the same session arms nothing.
  expect((await observe(schedule))._tag).toBe('Success');await load();
  expect(log.filter(row=>row.type!=='load')).toEqual([]);
  return;
 }
 const synthetic={type:'session.synthetic',data:{sessionID:'ses_fixture',text:interrupted}};
 expect(log).toEqual(variant==='reserved'?[{type:'load',sessionID:'ses_fixture'},synthetic,{type:'load',sessionID:'ses_fixture'},{type:'load',sessionID:'ses_fixture'}]
  :[{type:'load',sessionID:'ses_fixture'},{type:'load',sessionID:'ses_fixture'},{type:'load',sessionID:'ses_fixture'}]);
});
