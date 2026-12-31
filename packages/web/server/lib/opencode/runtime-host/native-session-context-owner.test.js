import {expect,it} from 'vitest';
import {Effect} from 'effect';
import {createNativeSessionContext} from './native-session-context.ts';
import {createNativeSessionContextOwner,validateNativeTodos} from './native-session-context-owner.js';
const todo={id:'one',content:'Verify the actual change',status:'in_progress',priority:'high'};
const invocation={tool:'todowrite',directory:'/project',sessionID:'ses_root',messageID:'msg_step',callID:'call_todo',input:{todos:[todo]},
 authorization:{input:{provenance:{kind:'plugin',id:'devryan.harness-context'}}}};
it('appends a typed warning to the settled tool result without changing its original output or adding input',async()=>{
 const phases=[],notice={code:'designer_step_budget_warning',message:'Verify remaining work',attempt:1,usedSteps:180,limit:260};
 const factory=createNativeSessionContext({origin:{kind:'plugin',id:'devryan.harness-context',manifestDigest:'c'.repeat(64),capabilities:['control']},
  executeOwned:()=>Effect.die(Error('unused')),rpc:async(_method,input)=>{phases.push(input.phase);return input.phase==='tool_after'?{notice}:{tracked:false};}});
 const result=await Effect.runPromise(factory.withPrimaryToolExecution(()=>Effect.succeed({content:'actual result',metadata:{exitCode:0}}))({
  ...invocation,toolID:'bash',nativeContext:{sessionID:'ses_root',messageID:'msg_step',id:'call_todo'},location:{directory:'/project'},
  provenance:{kind:'native',id:'opencode.tool.shell'},recheckPermit:()=>Effect.void}));
 expect(result).toEqual({content:'actual result\n\nVerify remaining work',metadata:{exitCode:0,managedStepBudget:notice}});
 expect(phases).toEqual(['tool_before','tool_after']);
});
it('claims a managed warning only after a child tool result and rechecks its original permit',async()=>{
 const claims=[],notice={code:'designer_step_budget_warning',message:'Verify remaining work',attempt:1,usedSteps:180,limit:260};
 let allowed=true;
 const owner=createNativeSessionContextOwner({instanceID:'controller',admissionOwner:{recheckExecution:async()=>{if(!allowed)throw Error('revoked');}},
  primaryRuntime:{readRecord:async()=>null},openCodeClient:{sessions:{get:async()=>({id:'ses_root',directory:'/project',parentID:'ses_parent'})}},
  getManagedRuntime:()=>({claimManagedTaskBudgetWarning:async input=>{claims.push(input);return {notice};}})});
 expect(await owner.observeTool({...invocation,phase:'tool_before'})).toEqual({tracked:false});
 expect(claims).toEqual([]);
 expect(await owner.observeTool({...invocation,phase:'tool_after'})).toEqual({tracked:false,notice});
 expect(claims).toEqual([{sessionId:'ses_root',directory:'/project',messageId:'msg_step',callId:'call_todo'}]);
 allowed=false;await expect(owner.observeTool({...invocation,phase:'tool_after'})).rejects.toThrow('revoked');expect(claims).toHaveLength(1);
});
it('keeps a settled result available when the optional warning claim fails without hiding revocation',async()=>{
 const diagnostics=[];
 const owner=createNativeSessionContextOwner({instanceID:'controller',admissionOwner:{recheckExecution:async()=>{}},
  primaryRuntime:{readRecord:async()=>null},openCodeClient:{sessions:{get:async()=>({id:'ses_root',directory:'/project',parentID:'ses_parent'})}},
  getManagedRuntime:()=>({claimManagedTaskBudgetWarning:async()=>{throw Error('private failure');}}),recordDiagnostic:entry=>diagnostics.push(entry)});
 expect(await owner.observeTool({...invocation,phase:'tool_after'})).toEqual({tracked:false});
 expect(diagnostics).toEqual([{type:'lifecycle',event:'managed_step_budget_warning_unavailable',sessionID:'ses_root',payload:{messageID:'msg_step',callID:'call_todo'}}]);
});
function fixture(overrides={}){
 let revoked=false,checks=0,commits=0;
 const recheck=async()=>{checks++;if(revoked)throw Error('revoked');};
 const owner=createNativeSessionContextOwner({admissionOwner:{recheckExecution:recheck,withPermit:async(_input,action)=>action()},
  taskContext:{authorizeNativeTodoInvocation:async()=>{},compactionAnchor:async()=>({available:true,text:'[devryan-compaction-anchor:v1]\nOriginal objective'})},
  openCodeClient:{sessions:{get:async()=>({id:'ses_root',directory:'/project',metadata:undefined})}},
  readSessionMetadata:async()=>({id:'ses_root',directory:'/project',metadata:{devryan:{todo:{sessionID:'ses_root',items:[todo],rev:4}}}}),
  writeTodos:async(input,authorize)=>{await authorize();commits++;return {items:input.todos,rev:5};},authorizeContext:async()=>recheck,...overrides});
 return {owner,revoke:()=>{revoked=true;},counts:()=>({checks,commits})};
}
it('prevents completed or emptied root todos from hiding unmet verification and preserves the open list',async()=>{
 let ready=false;
 const scopes=[];
 const f=fixture({primaryRuntime:{readRecord:async()=>({objectiveID:'msg_objective'})},inspectVerification:async scope=>{
  scopes.push(scope);return {ready,remaining:ready?[]:[{name:'populated visual check'}]};}});
 for(const todos of [[],[{...todo,status:'completed'}],[{...todo,status:'cancelled'}]]){
  await expect(f.owner.tool({...invocation,input:{todos}})).rejects.toThrow('required_verification_pending');
 }
 expect(f.counts().commits).toBe(0);
 expect(scopes[0]).toEqual({rootSessionId:'ses_root',directory:'/project',objectiveId:'msg_objective'});
 expect(await f.owner.tool(invocation)).toMatchObject({items:[todo]});
 ready=true;
 expect(await f.owner.tool({...invocation,input:{todos:[{...todo,status:'completed'}]}})).toMatchObject({items:[{status:'completed'}]});
});
it('validates ordered TODO IDs and exact native list fields',()=>{
 expect(validateNativeTodos([todo])).toEqual([todo]);
 for(const value of [[todo,todo],[{...todo,status:'done'}],[{...todo,extra:'caller'}],[{...todo,content:''}]])expect(()=>validateNativeTodos(value)).toThrow('native_todos_invalid');
});
it('reads only session-owned TODO metadata and commits through original final authorization',async()=>{
 const f=fixture();expect(await f.owner.tool({...invocation,tool:'todoread',input:{}})).toEqual({items:[todo],rev:4});
 expect(await f.owner.tool(invocation)).toEqual({items:[todo],rev:5});expect(f.counts().commits).toBe(1);
 f.revoke();await expect(f.owner.tool(invocation)).rejects.toThrow('revoked');expect(f.counts().commits).toBe(1);
});
it('refuses revocation between canonical validation and actual metadata commit',async()=>{
 let revoked=false,commits=0;
 const owner=createNativeSessionContextOwner({admissionOwner:{recheckExecution:async()=>{if(revoked)throw Error('revoked');},withPermit:async(_input,action)=>action()},
  taskContext:{authorizeNativeTodoInvocation:async()=>{}},writeTodos:async(_input,authorize)=>{revoked=true;await authorize();commits++;},});
 await expect(owner.tool(invocation)).rejects.toThrow('revoked');expect(commits).toBe(0);
});
it('owns a control lease around todo calls and settles it on failure',async()=>{
 const calls=[];
 const executionHost={nativeManagedControl:async input=>{calls.push(input);return {lease:{token:'control'}};}};
 const f=fixture({executionHost,writeTodos:async()=>{throw Error('write failed');}});
 expect(await f.owner.tool({...invocation,tool:'todoread',input:{}})).toEqual({items:[todo],rev:4});
 await expect(f.owner.tool(invocation)).rejects.toThrow('write failed');
 expect(calls.map(call=>call.action)).toEqual(['begin','finish','begin','finish']);
 expect(calls.filter(call=>call.action==='finish').map(call=>call.token)).toEqual(['control','control']);
});
it('requires exact tool origin and does not adopt an inherited parent TODO list',async()=>{
 const f=fixture();await expect(f.owner.tool({...invocation,authorization:{input:{provenance:{kind:'plugin',id:'unreviewed'}}}})).rejects.toThrow('native_todo_origin_required');
 const owner=createNativeSessionContextOwner({admissionOwner:{recheckExecution:async()=>{},withPermit:async(_input,action)=>action()},
  taskContext:{authorizeNativeTodoInvocation:async()=>{}},readSessionMetadata:async()=>({id:'ses_child',directory:'/project',metadata:{devryan:{todo:{sessionID:'ses_root',items:[todo]}}}}),openCodeClient:{sessions:{get:async()=>({id:'ses_child',directory:'/project',metadata:{devryan:{todo:{sessionID:'ses_root',items:[todo]}}}})}}});
 expect(await owner.tool({...invocation,tool:'todoread',sessionID:'ses_child',input:{}})).toEqual({items:[],rev:0});
});
it('compaction projects only bounded canonical context and rechecks after an awaited anchor read',async()=>{
 const f=fixture();expect(await f.owner.context({phase:'compaction',directory:'/project',sessionID:'ses_root',permit:{token:'actual'}})).toMatchObject({available:true});
 let revoked=false;
 const owner=createNativeSessionContextOwner({authorizeContext:async()=>async()=>{if(revoked)throw Error('revoked');},
  openCodeClient:{sessions:{get:async()=>({id:'ses_root',directory:'/project'})}},taskContext:{compactionAnchor:async()=>{revoked=true;return {available:true,text:'Objective'};}}});
 await expect(owner.context({phase:'compaction',directory:'/project',sessionID:'ses_root'})).rejects.toThrow('revoked');
});
it('returns only the host capability view after current session authorization and rechecks the grant', async () => {
 const scopes=[], f=fixture({getCapabilitySnapshot:async scope=>{scopes.push(scope);return {browser:{available:false,previewReady:false}};}});
 const result=await f.owner.context({phase:'context',directory:'/project',sessionID:'ses_root',permit:{token:'actual'}});
 expect(scopes).toEqual([{sessionID:'ses_root',directory:'/project'}]);
 expect(result).toEqual({available:true,text:'[devryan-runtime-capabilities:v1]\n{\"browser\":{\"available\":false,\"previewReady\":false}}'});
 expect(f.counts().checks).toBe(2);
 let revoked=false;
 const owner=createNativeSessionContextOwner({authorizeContext:async()=>async()=>{if(revoked)throw Error('revoked');},
  openCodeClient:{sessions:{get:async()=>({id:'ses_root',directory:'/project'})}},getCapabilitySnapshot:async()=>{revoked=true;return {browser:{available:true}};}});
 await expect(owner.context({phase:'context',directory:'/project',sessionID:'ses_root'})).rejects.toThrow('revoked');
});
it('primary tool observations use exact native-sequence calls and static native vocabulary',async()=>{
 const events=[];
 const assistant={info:{id:'msg_step',sessionID:'ses_root',role:'assistant',parentID:'msg_user'},turnOwnership:{source:'native-sequence',userMessageID:'msg_user'},
  parts:[{type:'tool',tool:'apply_patch',callID:'call_todo',state:{status:'running'}}]};
 const owner=createNativeSessionContextOwner({admissionOwner:{recheckExecution:async()=>{}},instanceID:'controller',
  openCodeClient:{sessions:{get:async()=>({id:'ses_root',directory:'/project'}),message:async()=>assistant}},
  primaryRuntime:{readRecord:async()=>({sessionID:'ses_root',directory:'/project',stepID:'msg_step',anchorID:'msg_user'}),plugin:async event=>{events.push(event);return {allowed:true};}}});
 expect(await owner.observeTool({...invocation,tool:'patch',phase:'tool_before'})).toEqual({allowed:true});
 expect(events).toEqual([{action:'tool_before',instanceID:'controller',sessionID:'ses_root',assistantMessageID:'msg_step',userMessageID:'msg_user',callID:'call_todo',tool:'apply_patch',nativeToolVerified:false}]);
 assistant.turnOwnership.source='display';await expect(owner.observeTool({...invocation,tool:'patch',phase:'tool_after'})).rejects.toThrow('native_primary_tool_call_stale');
 expect(events).toHaveLength(1);
});
it('a finished call keeps its result after the person steered: only its end is taken, untracked',async()=>{
 const events=[],primary={sessionID:'ses_root',directory:'/project',stepID:'msg_step',anchorID:'msg_user'};let revoked=false;
 const assistant={info:{id:'msg_step',sessionID:'ses_root',role:'assistant',parentID:'msg_user'},turnOwnership:{source:'native-sequence',userMessageID:'msg_user'},
  parts:[{type:'tool',tool:'bash',callID:'call_todo',state:{status:'running'}}]};
 const owner=createNativeSessionContextOwner({admissionOwner:{recheckExecution:async()=>{if(revoked)throw Error('revoked');}},instanceID:'controller',
  openCodeClient:{sessions:{get:async()=>({id:'ses_root',directory:'/project'}),message:async()=>assistant}},
  primaryRuntime:{readRecord:async()=>primary,plugin:async event=>{events.push(event);return {allowed:true};}}});
 const observe=phase=>owner.observeTool({...invocation,tool:'shell',phase});
 expect(await observe('tool_before')).toEqual({allowed:true});
 for(const stepID of [null,'msg_next']){Object.assign(primary,{anchorID:'msg_steer',stepID});expect(await observe('tool_after')).toEqual({tracked:false});}
 // Nothing new starts under the earlier message, and the record of the present one is not touched.
 await expect(observe('tool_before')).rejects.toThrow('native_primary_tool_call_stale');expect(events).toHaveLength(1);
 for(const change of [()=>{assistant.parts[0].state.status='completed';},()=>{assistant.parts[0].state.status='running';assistant.turnOwnership.userMessageID='msg_other';},
  ()=>{assistant.turnOwnership={source:'display',userMessageID:'msg_user'};}]){change();await expect(observe('tool_after')).rejects.toThrow('native_primary_tool_call_stale');}
 assistant.turnOwnership.source='native-sequence';revoked=true;await expect(observe('tool_after')).rejects.toThrow('revoked');
});

const sessionLock=()=>{let tail=Promise.resolve();return async(_sessionID,action)=>{
 const previous=tail;let release;tail=new Promise(resolve=>{release=resolve;});
 try{await previous;return await action();}finally{release();}};};
function continuationFixture(overrides={}){
 const primary={sessionID:'ses_root',directory:'/project',stepID:'msg_step',anchorID:'msg_user',objectiveID:'msg_user',
  state:'completed',executionGeneration:2,agent:'orchestrator',providerID:'fixture',modelID:'m1',variant:'default',tools:{read:true},cancellationGeneration:1};
 const withSessionLock=overrides.withSessionLock===undefined?sessionLock():overrides.withSessionLock;
 const session={id:'ses_root',directory:'/project',metadata:{devryan:{todo:{sessionID:'ses_root',items:[todo],rev:4}}}};
 const user={info:{id:'msg_user',sessionID:'ses_root',role:'user',metadata:{}},parts:[]};
 const assistant={info:{id:'msg_step',sessionID:'ses_root',role:'assistant',parentID:'msg_user',agent:'orchestrator',
  providerID:'fixture',modelID:'m1',variant:'default',finish:'stop',time:{completed:100}},
  turnOwnership:{source:'native-sequence',userMessageID:'msg_user'},parts:[{type:'text',text:'Still open'}]};
 let status={},reservations=0,allowed=true,lostAck=false,held;
 const deliveries=[];
 const recheck=async()=>{if(!allowed)throw Error('revoked');};
 const runtime={helloNative:async()=>{},readRecord:async()=>structuredClone(primary),
  reserveNativeContinuation:async(input,prompt)=>{await recheck();reservations++;primary.continuationID=input.userMessageID;
   primary.nativeContinuation={messageID:input.userMessageID,prompt:structuredClone(prompt)};},
  captureNativeContinuationDispatch:async input=>{await recheck();expect(input.messageID).toBe(primary.nativeContinuation.messageID);
   return {record:structuredClone(primary),prompt:structuredClone(primary.nativeContinuation.prompt),recheck};},
  pendingNativeContinuations:async()=>primary.nativeContinuation?[{sessionID:primary.sessionID,directory:primary.directory,messageID:primary.continuationID}]:[]};
 const owner=createNativeSessionContextOwner({primaryRuntime:runtime,instanceID:'controller',isHeld:async()=>false,
  readSessionMetadata:async()=>({id:session.id,directory:session.directory,metadata:session.metadata}),
  openCodeClient:{sessions:{get:async()=>({...session,metadata:undefined}),status:async()=>status,message:async(_id,id)=>id==='msg_user'?user:assistant}},
  deliverContinuation:async(input,authorize)=>{await held;await authorize();deliveries.push(input);if(lostAck)throw Error('lost delivery ACK');},...overrides,withSessionLock});
 return {owner,primary,session,user,assistant,deliveries,withSessionLock,reservations:()=>reservations,status:value=>{status=value;},
  revoke:()=>{allowed=false;},lostAck:value=>{lostAck=value;},hold:value=>{held=value;}};
}
it('continues independent implementation despite blocked verification and stops only for explicit dependencies',async()=>{
 const f=continuationFixture({inspectVerification:async()=>({ready:false,remaining:[{name:'database rehearsal'}]})});
 expect(await f.owner.continueTodos({sessionID:'ses_root',directory:'/project'})).toMatchObject({continued:true});
 expect(f.reservations()).toBe(1);
 const blocked=continuationFixture({inspectVerification:async()=>({ready:false,remaining:[{name:'database rehearsal'}]})});
 blocked.session.metadata.devryan.todo.items=[{...todo,status:'pending',blockedBy:['Docker endpoint unavailable']}];
 for(let index=0;index<3;index++)expect(await blocked.owner.continueTodos({sessionID:'ses_root',directory:'/project'})).toEqual({continued:false,reason:'dependencies_blocked'});
 expect(blocked.reservations()).toBe(0);
 blocked.session.metadata.devryan.todo.items.push({...todo,id:'client',content:'Implement typed client services'});
 expect(await blocked.owner.continueTodos({sessionID:'ses_root',directory:'/project'})).toMatchObject({continued:true});
});
it.each(['builder','orchestrator'])('continues runnable objective checks before closeout for %s without open TODOs', async agent => {
 const f=continuationFixture({inspectVerification:async()=>({ready:false,remaining:[{name:'root check',status:'pending',reason:'check_not_observed'}]})});
 f.primary.agent=agent;f.assistant.info.agent=agent;f.session.metadata.devryan.todo.items=[];
 expect(await f.owner.continueTodos({sessionID:'ses_root',directory:'/project'})).toMatchObject({continued:true});
 expect(f.reservations()).toBe(1);
 expect(f.deliveries[0].prompt.parts[0].text).toContain('[devryan-verification-continuation:v1]');
 expect(f.deliveries[0].prompt.parts[0].text).toContain('root check');
});
it.each(['pending','failed'])('continues %s verification while open TODOs are blocked', async status => {
 const f=continuationFixture({inspectVerification:async()=>({ready:false,remaining:[{name:'unit check',status}]})});
 f.session.metadata.devryan.todo.items=[{...todo,status:'pending',blockedBy:['Docker endpoint unavailable']}];
 expect(await f.owner.continueTodos({sessionID:'ses_root',directory:'/project'})).toMatchObject({continued:true});
 expect(f.reservations()).toBe(1);
 expect(f.deliveries[0].prompt.parts[0].text).toContain('[devryan-verification-continuation:v1]');
 expect(f.deliveries[0].prompt.parts[0].text).toContain('unit check');
});
it('does not continue a skipped or externally blocked objective verification', async () => {
 for(const verification of [{ready:true,remaining:[]},{ready:false,remaining:[{name:'service',status:'blocked',reason:'external'}]},
  {ready:false,remaining:[{name:'service',status:'skipped',reason:'environment_unavailable'}]}]) {
  for(const items of [[],[{...todo,status:'pending',blockedBy:['Docker endpoint unavailable']}]]) {
   const f=continuationFixture({inspectVerification:async()=>verification});f.session.metadata.devryan.todo.items=items;
   for(let index=0;index<3;index++)expect(await f.owner.continueTodos({sessionID:'ses_root',directory:'/project'})).toMatchObject({continued:false});
   expect(f.reservations()).toBe(0);
  }
 }
});

it('scans canonical idle root TODOs once and recovers the same durable prompt after lost delivery ACK',async()=>{
 const f=continuationFixture();let release;
 f.hold(new Promise(resolve=>{release=resolve;}));
 const first=f.owner.continueTodos({sessionID:'ses_root',directory:'/project'}),duplicate=f.owner.continueTodos({sessionID:'ses_root',directory:'/project'});
 expect(duplicate).toBe(first);release();f.lostAck(true);
 await expect(first).rejects.toThrow('lost delivery ACK');expect(f.reservations()).toBe(1);
 const reserved=f.deliveries[0];f.lostAck(false);
 await f.owner.recoverContinuations({directory:'/project'});
 expect(f.deliveries[1]).toEqual(reserved);expect(f.reservations()).toBe(1);
 expect(reserved.prompt).toMatchObject({agent:'orchestrator',variant:'default',objectiveID:'msg_user',tools:{read:true}});
 expect(reserved.prompt.parts[0].text).toContain('[devryan-open-todo-continuation:v1]');
});
it('lets an in-flight human queued admission win over a continuation reserved under the same session lock',async()=>{
 const f=continuationFixture();let release,entered;
 const admitted=new Promise(resolve=>{entered=resolve;});
 // The human prompt admission owns the per-session lock from its idle proof
 // through native enqueue and primary commit, which replaces the objective.
 const human=f.withSessionLock('ses_root',async()=>{entered();await new Promise(resolve=>{release=resolve;});
  f.primary.anchorID='msg_human_queue';f.primary.objectiveID='msg_human_queue';f.primary.stepID=null;f.primary.cancellationGeneration=2;});
 await admitted;
 const scan=f.owner.continueTodos({sessionID:'ses_root',directory:'/project'});
 await new Promise(resolve=>setTimeout(resolve,10));
 expect(f.reservations()).toBe(0);
 release();await human;
 expect(await scan).toEqual({continued:false,reason:'objective_changed'});
 expect(f.reservations()).toBe(0);expect(f.deliveries).toHaveLength(0);
 expect(f.primary).toMatchObject({anchorID:'msg_human_queue',cancellationGeneration:2});expect(f.primary.nativeContinuation).toBeUndefined();
});
it('reserves a continuation after an unrelated session-lock holder leaves the objective unchanged',async()=>{
 const f=continuationFixture();let release,entered;
 const admitted=new Promise(resolve=>{entered=resolve;});
 const other=f.withSessionLock('ses_root',async()=>{entered();await new Promise(resolve=>{release=resolve;});});
 await admitted;
 const scan=f.owner.continueTodos({sessionID:'ses_root',directory:'/project'});
 await new Promise(resolve=>setTimeout(resolve,10));
 expect(f.reservations()).toBe(0);
 release();await other;
 expect(await scan).toMatchObject({continued:true});expect(f.reservations()).toBe(1);expect(f.deliveries).toHaveLength(1);
});
it('fails closed without the prompt-admission session lock before reserving a continuation',async()=>{
 const f=continuationFixture({withSessionLock:null});
 await expect(f.owner.continueTodos({sessionID:'ses_root',directory:'/project'})).rejects.toMatchObject({code:'native_primary_continuation_owner_required'});
 expect(f.reservations()).toBe(0);expect(f.deliveries).toHaveLength(0);
});
it('refuses busy, foreign-sequence, failed and guarded TODO sources without reserving work',async()=>{
 for(const change of [f=>f.status({ses_root:{type:'busy'}}),f=>{f.assistant.turnOwnership.source='display';},
  f=>{f.assistant.info.error={name:'UnknownError'};},f=>{f.session.parentID='ses_parent';},
  f=>{f.primary.recoverySuppressed=true;},f=>{f.assistant.info.providerID='changed';}]){
  const f=continuationFixture();change(f);expect(await f.owner.continueTodos({sessionID:'ses_root',directory:'/project'})).toMatchObject({continued:false});
  expect(f.reservations()).toBe(0);expect(f.deliveries).toHaveLength(0);
 }
});
it('retains the exact canonical plan instruction and refuses a missing plan preface',async()=>{
 const f=continuationFixture();f.user.info.metadata.openchamberPlanMode=true;
 await expect(f.owner.continueTodos({sessionID:'ses_root',directory:'/project'})).rejects.toThrow('native_primary_plan_instruction_unavailable');
 expect(f.reservations()).toBe(0);
 const text='User has requested to enter plan mode. Preserve the reviewed plan-only instruction verbatim.';
 f.user.parts=[{type:'text',synthetic:true,text}];
 await f.owner.continueTodos({sessionID:'ses_root',directory:'/project'});
 expect(f.deliveries[0].prompt.parts[0]).toEqual({type:'text',synthetic:true,text});
});
it('does not deliver a reserved TODO after the original authority is revoked while delivery awaits',async()=>{
 const f=continuationFixture();let release;
 f.hold(new Promise(resolve=>{release=resolve;}));
 const work=f.owner.continueTodos({sessionID:'ses_root',directory:'/project'});
 // Wait for the reservation itself, not an arbitrary timer.
 while(!f.reservations())await new Promise(resolve=>setImmediate(resolve));
 f.revoke();release();await expect(work).rejects.toThrow('revoked');
 expect(f.deliveries).toHaveLength(0);expect(f.primary.nativeContinuation).toBeDefined();
});

it('recovery skips held intents, recovers other sessions, and reuses the exact ID after explicit release',async()=>{
 const held=new Set(['ses_held']),deliveries=[];
 const scopes=[{sessionID:'ses_held',directory:'/project',messageID:'msg_held'},
  {sessionID:'ses_live',directory:'/project',messageID:'msg_live'}];
 const pending=new Map(scopes.map(scope=>[scope.sessionID,{sessionID:scope.sessionID,directory:scope.directory,
  continuationID:scope.messageID,nativeContinuation:{messageID:scope.messageID,prompt:{messageID:scope.messageID}}}]));
 const owner=createNativeSessionContextOwner({instanceID:'controller',isHeld:async scope=>held.has(scope.sessionID),
  openCodeClient:{sessions:{get:async id=>({id,directory:'/project'})}},
  primaryRuntime:{helloNative:async()=>{},pendingNativeContinuations:async()=>scopes,readRecord:async id=>pending.get(id),
   captureNativeContinuationDispatch:async scope=>({record:pending.get(scope.sessionID),prompt:pending.get(scope.sessionID).nativeContinuation.prompt,
    recheck:async()=>{if(held.has(scope.sessionID))throw Error('held');}})},
  deliverContinuation:async({scope},recheck)=>{await recheck();deliveries.push(scope);}});
 await owner.recoverContinuations({directory:'/project'});expect(deliveries).toEqual([scopes[1]]);
 expect(pending.get('ses_held').nativeContinuation.messageID).toBe('msg_held');
 held.delete('ses_held');await owner.recoverContinuations({directory:'/project'});
 expect(deliveries).toEqual([scopes[1],scopes[0],scopes[1]]);
 expect(pending.get('ses_held').nativeContinuation.messageID).toBe('msg_held');
});

it('an input that waits for a decision in one session stops neither the start nor the others',async()=>{
 const deliveries=[],reported=[];let refusal='native_recovered_input_fenced';
 const scopes=['ses_waiting','ses_live'].map(sessionID=>({sessionID,directory:'/project',messageID:'msg_'+sessionID})),of=id=>scopes.find(scope=>scope.sessionID===id);
 const owner=createNativeSessionContextOwner({instanceID:'controller',isHeld:async()=>false,onContinuationError:input=>reported.push(input),
  openCodeClient:{sessions:{get:async id=>({id,directory:'/project'})}},
  primaryRuntime:{helloNative:async()=>{},pendingNativeContinuations:async()=>scopes,readRecord:async id=>({...of(id),continuationID:of(id).messageID,nativeContinuation:{messageID:of(id).messageID,prompt:{messageID:of(id).messageID}}}),
   captureNativeContinuationDispatch:async scope=>({prompt:{messageID:scope.messageID},recheck:async()=>{}})},
  deliverContinuation:async({scope})=>{if(scope.sessionID==='ses_waiting')throw Object.assign(Error(refusal),{code:refusal});deliveries.push(scope.sessionID);}});
 await owner.recoverContinuations({directory:'/project'});
 expect(deliveries).toEqual(['ses_live']);expect(reported).toEqual([{sessionID:'ses_waiting',directory:'/project',code:'native_recovered_input_fenced'}]);
 refusal='native_primary_owner_lost';await expect(owner.recoverContinuations({directory:'/project'})).rejects.toThrow(refusal);
});

it('requires private matched metadata and rechecks authority after its async read',async()=>{
 let revoked=false;
 const owner=createNativeSessionContextOwner({admissionOwner:{withPermit:async(_input,action)=>action(),recheckExecution:async()=>{if(revoked)throw Error('revoked');}},
  taskContext:{authorizeNativeTodoInvocation:async()=>{}},openCodeClient:{sessions:{get:async()=>({id:'ses_root',directory:'/project'})}},
  readSessionMetadata:async()=>{revoked=true;return {id:'ses_root',directory:'/project',metadata:{devryan:{todo:{sessionID:'ses_root',items:[todo],rev:9}}}};}});
 await expect(owner.tool({...invocation,tool:'todoread',input:{}})).rejects.toThrow('revoked');
 const missing=createNativeSessionContextOwner({admissionOwner:{withPermit:async(_input,action)=>action(),recheckExecution:async()=>{}},
  taskContext:{authorizeNativeTodoInvocation:async()=>{}},openCodeClient:{sessions:{get:async()=>({id:'ses_root',directory:'/project',metadata:{devryan:{todo:{sessionID:'ses_root',items:[todo]}}}})}}});
 await expect(missing.tool({...invocation,tool:'todoread',input:{}})).rejects.toThrow('native_todo_metadata_owner_required');
 const foreign=createNativeSessionContextOwner({admissionOwner:{withPermit:async(_input,action)=>action(),recheckExecution:async()=>{}},
  taskContext:{authorizeNativeTodoInvocation:async()=>{}},openCodeClient:{sessions:{get:async()=>({id:'ses_root',directory:'/project'})}},
  readSessionMetadata:async()=>({id:'ses_foreign',directory:'/project',metadata:{}})});
 await expect(foreign.tool({...invocation,tool:'todoread',input:{}})).rejects.toThrow('native_todo_metadata_scope_invalid');
});


it('checks the current constructor instance at both delayed TODO and startup recovery hello writes',async()=>{
 for(const action of ['continueTodos','recoverContinuations']){
  let instanceID='old-controller',hellos=0,reads=0,releaseHello,enterHello;
  const deferred=new Promise(resolve=>{releaseHello=resolve}),entered=new Promise(resolve=>{enterHello=resolve});
  const primaryRuntime={helloNative:async(input,owner)=>{enterHello();await deferred;await owner.authorize();expect(owner.isCurrent()).toBe(true);expect(input.instanceID).toBe(instanceID);hellos++;},readRecord:async()=>{reads++;return null;},pendingNativeContinuations:async()=>{reads++;return [];}};
  const options={instanceID,getInstanceID:()=>instanceID,primaryRuntime,deliverContinuation:async()=>{throw Error('unexpected_continuation');}};
  const old=createNativeSessionContextOwner(options),input={directory:'/project',sessionID:'ses_root'};
  const stale=expect(old[action](input)).rejects.toThrow('native_primary_continuation_controller_stale');
  await entered;instanceID='new-controller';releaseHello();await stale;
  expect({hellos,reads}).toEqual({hellos:0,reads:0});
  const current=createNativeSessionContextOwner({...options,instanceID});
  await current[action](input);expect({hellos,reads}).toEqual({hellos:1,reads:1});
 }
});

it('wakes an idle parent for recovered results without TODOs and preserves planning policy',async()=>{
 const calls=[];
 const task={taskId:'dvr_task_recovered',rootSessionId:'ses_root',directory:'/project',dispatchGroupId:'msg_user',kind:'collect'};
 const f=continuationFixture({getManagedRuntime:()=>({handleRpc:async({method,params})=>{
   calls.push({method,params});
   if(method==='list_provider_recovery_continuations')return {continuations:[task]};
   if(method==='claim_provider_recovery_continuation')return {claimed:true};
   if(method==='release_provider_recovery_continuation')return {released:true};
   if(method==='status')return {task,resultEnvelope:{envelopeId:'dvr_result_recovered',action:null}};
   throw Error('Unexpected RPC');
 }})});
 f.session.metadata.devryan.todo.items=[];
 f.assistant.parts=[{type:'text',text:'manualRecoveryRequired'}];
 f.user.info.metadata.devryanPlanMode=true;
 f.user.parts=[{type:'text',synthetic:true,text:'User has requested to enter plan mode. Do not modify files.'}];
 expect(await f.owner.continueTodos({sessionID:'ses_root',directory:'/project'})).toMatchObject({continued:true});
 expect(f.deliveries[0].prompt.parts.map(part=>part.text).join('\n')).toContain('Do not modify files.');
 expect(f.deliveries[0].prompt.parts[1].text).toContain('dvr_task_recovered');
 expect(calls.at(-1).method).toBe('release_provider_recovery_continuation');
});
it('does not wake a parent for another objective or an already delivered collection',async()=>{
 const task={taskId:'dvr_task_recovered',rootSessionId:'ses_root',directory:'/project',dispatchGroupId:'msg_foreign',kind:'collect'};
 const f=continuationFixture({getManagedRuntime:()=>({handleRpc:async()=>({continuations:[task]})})});
 f.session.metadata.devryan.todo.items=[];
 expect(await f.owner.continueTodos({sessionID:'ses_root',directory:'/project'})).toMatchObject({continued:false,reason:'todos_complete'});
 task.dispatchGroupId='msg_user';f.primary.collectionWake={taskId:task.taskId};
 expect(await f.owner.continueTodos({sessionID:'ses_root',directory:'/project'})).toMatchObject({continued:false,reason:'todos_complete'});
 expect(f.reservations()).toBe(0);
});

it('settles a missing root scan while leaving location and transport failures retryable',async()=>{
 for(const [tag,missing] of [['SessionNotFoundError',true],['LocationNotFoundError',false]]){
  const failure=Object.assign(new Error('not found'),{code:'opencode_not_found',tag});
  const f=continuationFixture({openCodeClient:{sessions:{get:async()=>{throw failure;}}}});
  const scan=f.owner.continueTodos({sessionID:'ses_root',directory:'/project'});
  if(missing)await expect(scan).resolves.toEqual({continued:false,reason:'session_missing'});
  else await expect(scan).rejects.toBe(failure);
  expect(f.reservations()).toBe(0);
 }
});

it('settles a pending continuation only after repeated missing-session proof',async()=>{
 let reads=0,settled=0,deliveries=0;
 const missing=Object.assign(new Error('missing'),{code:'opencode_not_found',tag:'SessionNotFoundError'});
 const primary={sessionID:'ses_root',directory:'/project',revision:4,continuationID:'msg_pending',nativeContinuation:{messageID:'msg_pending'}};
 const owner=createNativeSessionContextOwner({instanceID:'controller',getInstanceID:()=> 'controller',
  primaryRuntime:{helloNative:async()=>{},readRecord:async()=>primary,settleMissingNativeContinuation:async(input,proof)=>{
   expect(input).toEqual({sessionID:'ses_root',directory:'/project',messageID:'msg_pending',revision:4,instanceID:'controller'});
   await proof();await proof();settled++;}},
  openCodeClient:{sessions:{get:async()=>{reads++;throw missing;}}},deliverContinuation:async()=>{deliveries++;}});
 expect(await owner.continueTodos({sessionID:'ses_root',directory:'/project'})).toEqual({continued:false,reason:'session_missing'});
 expect({reads,settled,deliveries}).toEqual({reads:3,settled:1,deliveries:0});
});

it('watches durable result commits after idle and cancels the exact pending watcher on disposal',async()=>{
 const task={taskId:'dvr_task_late',rootSessionId:'ses_root',directory:'/project',dispatchGroupId:'msg_user',kind:'collect'};
 let ready=false,wake,watchCalls=0,aborted=0;
 const f=continuationFixture({getManagedRuntime:()=>({handleRpc:async({method},context)=>{
  if(method==='watch_result_commits'){
    watchCalls++;if(watchCalls===1)return {cursor:'initial'};
    return new Promise((resolve,reject)=>{
      const abort=()=>{aborted++;reject(Error('disposed'));};
      context.signal.addEventListener('abort',abort,{once:true});
      wake=()=>{context.signal.removeEventListener('abort',abort);resolve({cursor:'committed'});};
    });
  }
  if(method==='list_provider_recovery_continuations')return {continuations:ready?[task]:[]};
  if(method==='claim_provider_recovery_continuation')return {claimed:true};
  if(method==='release_provider_recovery_continuation')return {released:true};
  if(method==='status')return {task,resultEnvelope:{action:null,envelopeId:'dvr_result_late'}};
 }})});
 f.session.metadata.devryan.todo.items=[];
 f.owner.startResultWatch({directory:'/project'});f.owner.startResultWatch({directory:'/project'});
 while(!wake)await new Promise(resolve=>setImmediate(resolve));
 expect(f.reservations()).toBe(0);ready=true;wake();
 while(f.deliveries.length===0||watchCalls<3)await new Promise(resolve=>setImmediate(resolve));
 expect(f.reservations()).toBe(1);
 await f.owner.dispose();expect(aborted).toBe(1);expect(watchCalls).toBe(3);
});

it('collects late children from an earlier continuation only with host-bound original objective and native lineage',async()=>{
 for(const scenario of ['bound-earlier','legacy-current','legacy-original','legacy-earlier','foreign-objective','foreign-session','foreign-role','foreign-sequence','wrong-parent-proof']){
  const task={taskId:'dvr_task_late',rootSessionId:'ses_root',directory:'/project',dispatchGroupId:'msg_dispatch',kind:'collect',
   ...(['bound-earlier','foreign-objective','foreign-session','foreign-role','foreign-sequence','wrong-parent-proof'].includes(scenario)?{dispatchObjectiveId:scenario==='foreign-objective'?'msg_foreign':'msg_user'}:{})};
  const parentID=scenario==='legacy-current'?'msg_current':scenario==='legacy-original'?'msg_user':'msg_earlier';
  const source={info:{id:'msg_dispatch',sessionID:scenario==='foreign-session'?'ses_foreign':'ses_root',role:scenario==='foreign-role'?'user':'assistant',parentID},
   turnOwnership:{source:scenario==='foreign-sequence'?'display':'native-sequence',userMessageID:scenario==='wrong-parent-proof'?'msg_other':parentID},parts:[]};
  let f;
  f=continuationFixture({getManagedRuntime:()=>({handleRpc:async({method})=>{
   if(method==='list_provider_recovery_continuations')return {continuations:[task]};
   if(method==='claim_provider_recovery_continuation')return {claimed:true};
   if(method==='release_provider_recovery_continuation')return {released:true};
   if(method==='status')return {task,resultEnvelope:{envelopeId:'dvr_result_late',action:null}};
   throw Error('Unexpected RPC');
  }}),openCodeClient:{sessions:{get:async()=>({...f.session,metadata:undefined}),status:async()=>({}),
   message:async(_session,id)=>id==='msg_user'?f.user:id==='msg_dispatch'?source:f.assistant}}});
  f.primary.activeUserID='msg_current';f.assistant.info.parentID='msg_current';f.assistant.turnOwnership.userMessageID='msg_current';
  f.session.metadata.devryan.todo.items=[];
  const result=await f.owner.continueTodos({sessionID:'ses_root',directory:'/project'});
  const accepted=['bound-earlier','legacy-current','legacy-original'].includes(scenario);
  expect(result.continued,scenario).toBe(accepted);
  expect(f.reservations(),scenario).toBe(accepted?1:0);
 }
});

it('retries an unchanged result cursor after transient canonical scan failure and disposes without a poll loop',async()=>{
 const task={taskId:'dvr_task_retryread',rootSessionId:'ses_root',directory:'/project',dispatchGroupId:'msg_user',kind:'collect'};
 let watchCalls=0,statusReads=0,retryReady,releaseRetry;
 const pendingRetry=new Promise(resolve=>{retryReady=resolve;});
 let f;
 f=continuationFixture({onContinuationError:()=>{},getManagedRuntime:()=>({handleRpc:async({method},context)=>{
  if(method==='watch_result_commits'){
   watchCalls++;
   if(watchCalls===1)return {cursor:'same'};
   if(watchCalls===2){retryReady();return new Promise(resolve=>{releaseRetry=()=>resolve({cursor:'same'});});}
   return new Promise((resolve,reject)=>{context.signal.addEventListener('abort',()=>reject(Error('disposed')),{once:true});});
  }
  if(method==='list_provider_recovery_continuations')return {continuations:[task]};
  if(method==='claim_provider_recovery_continuation')return {claimed:true};
  if(method==='release_provider_recovery_continuation')return {released:true};
  if(method==='status')return {task,resultEnvelope:{envelopeId:'dvr_result_retryread',action:null}};
  throw Error('Unexpected RPC');
 }}),openCodeClient:{sessions:{get:async()=>({...f.session,metadata:undefined}),
  status:async()=>{statusReads++;if(statusReads===1)throw Error('transient canonical status unavailable');return {};},
  message:async(_session,id)=>id==='msg_user'?f.user:f.assistant}}});
 f.session.metadata.devryan.todo.items=[];
 f.owner.startResultWatch({directory:'/project'});
 await pendingRetry;
 expect(f.reservations()).toBe(0);
 releaseRetry();
 for(let index=0;index<100&&f.deliveries.length===0;index++)await new Promise(resolve=>setTimeout(resolve,1));
 expect(f.reservations()).toBe(1);
 expect(f.deliveries).toHaveLength(1);
 await f.owner.dispose();
 expect(watchCalls).toBe(2);
});

it('does not alternate duplicate wakes between two retained unacknowledged results',async()=>{
 const tasks=['a','b'].map(id=>({taskId:`dvr_task_${id}`,rootSessionId:'ses_root',directory:'/project',dispatchGroupId:'msg_user',kind:'collect'}));
 const f=continuationFixture({getManagedRuntime:()=>({handleRpc:async({method,params})=>{
  if(method==='list_provider_recovery_continuations')return {continuations:tasks};
  if(method==='claim_provider_recovery_continuation')return {claimed:true};
  if(method==='release_provider_recovery_continuation')return {released:true};
  if(method==='status')return {task:tasks.find(task=>task.taskId===params.taskId),resultEnvelope:{envelopeId:`dvr_result_${params.taskId}`,action:null}};
  throw Error('Unexpected RPC');
 }})});
 f.primary.cancellationGeneration=7;f.primary.collectionWakes=[];f.session.metadata.devryan.todo.items=[];
 for(const task of tasks){
  expect(await f.owner.continueTodos({sessionID:'ses_root',directory:'/project'})).toMatchObject({continued:true});
  const wake={taskId:task.taskId,envelopeId:`dvr_result_${task.taskId}`,messageID:f.primary.continuationID,reservedAt:1,generation:7};
  f.primary.collectionWake=wake;f.primary.collectionWakes.push(wake);
  delete f.primary.nativeContinuation;
  f.primary.activeUserID=f.primary.continuationID;
  f.assistant.info.parentID=f.primary.activeUserID;f.assistant.turnOwnership.userMessageID=f.primary.activeUserID;
 }
 for(let index=0;index<3;index++)expect(await f.owner.continueTodos({sessionID:'ses_root',directory:'/project'})).toMatchObject({continued:false,reason:'todos_complete'});
 expect(f.reservations()).toBe(2);expect(f.deliveries).toHaveLength(2);
});
