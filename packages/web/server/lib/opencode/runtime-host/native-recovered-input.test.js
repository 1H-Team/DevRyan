import fs from 'node:fs/promises';
import path from 'node:path';
import {execFileSync} from 'node:child_process';
import os from 'node:os';
import {afterEach,expect,test} from 'vitest';
import {resolveSqliteDriver} from '../sqlite-driver.js';
import {readRecoveredNativeInputs,createNativeRecoveredInputOwner,recoveredInputHash,nativeInputCancellation,recoverAcceptedPromptBoundary} from './native-recovered-input.js';
import { ledgerHosts } from '@devryan/harness-runtime/test/ledger-hosts.js';
import {changeKey,openChangeStore} from '@devryan/harness-runtime/lib/session-changes-store.js';
import {createSessionRevertCoordinator} from '@devryan/harness-runtime/lib/session-revert-coordinator.js';
import {verifyBundleRecoveredInputs} from './bundle-recovered-inputs.js';
import {verifiedNativeUserCancellations} from './native-input-cancellation.js';
import {inspectBundleHarness} from './bundle-harness-integrity.js';
import {nativeShellCompletionFingerprint} from './native-shell-completion.js';
import {assertBundlePendingInput,sha256} from './bundle-migration-inventory.js';
import {createNativeAdmissionOwner} from './native-admission-owner.js';
import {createOpenCodeClient} from '../opencode-client/index.js';
import {createOpenCodeAdmission} from '../v2/admission.js';
import {NATIVE_MANAGED_JOB_COMPLETION} from './native-managed-job-input.js';

// The product's ledger: the session mutation host and its devryan-ledger process, closed after each test.
const ledgers = ledgerHosts();
const roots=[];afterEach(async()=>{await ledgers.close();for(const {root,db} of roots.splice(0)){db.close();await fs.rm(root,{recursive:true,force:true});}});
async function fixture(){
 const root=await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(),'recovered-input-'))),file=path.join(root,'native.db');await fs.writeFile(file,'');const db=resolveSqliteDriver().open(file);roots.push({root,db});
 db.exec(`CREATE TABLE session_v2(id TEXT PRIMARY KEY,directory TEXT,parent_id TEXT,agent TEXT,model TEXT,permission TEXT,revert TEXT,time_archived INTEGER);
 CREATE TABLE session_inbox(id TEXT PRIMARY KEY,session_id TEXT,type TEXT,payload TEXT,delivery TEXT,enqueued_seq INTEGER,time_created INTEGER);
 CREATE TABLE session_pending(id TEXT); CREATE TABLE session_message(id TEXT PRIMARY KEY,session_id TEXT,type TEXT,seq INTEGER,data TEXT);
 CREATE TABLE event(id TEXT,aggregate_id TEXT,seq INTEGER,created INTEGER,type TEXT,data TEXT);`);
 const sessionID='ses_recovered',messageID='msg_original',directory=root;
 db.prepare('INSERT INTO session_v2 VALUES(?,?,?,?,?,?,?,?)').run(sessionID,directory,null,'build',JSON.stringify({providerID:'devryan-smoke',id:'smoke-write',variant:'default'}),'[]',null,null);
 const add=(id=messageID,text='retained input',seq=1)=>{db.prepare('INSERT INTO session_inbox VALUES(?,?,?,?,?,?,?)').run(id,sessionID,'user',JSON.stringify({text}),'queue',seq,100);};add();
 const message=(id,type,seq,content)=>db.prepare('INSERT INTO session_message VALUES(?,?,?,?,?)').run(id,sessionID,type,seq,JSON.stringify({time:{created:100},...content}));
 const sql={all:(query,params=[])=>db.prepare(query).all(...params)};
 let record={version:1,revision:1,sessionID,directory,anchorID:messageID,providerID:'devryan-smoke',modelID:'smoke-write',agent:'build',variant:'default',tools:{read:true},owner:null,executionGeneration:2,state:'needs_attention',attemptCount:0,guardedIDs:[],createdAt:1,updatedAt:1,cancellationGeneration:1,stepID:null,recoveryID:null};
 const primaryRuntime={readRecord:async()=>structuredClone(record),nativeStartupRecords:async()=>record?[structuredClone(record)]:[],
  adoptRecoveredInput:async input=>{record={...record,revision:record.revision+1,state:input.messageID===record.recoveryID?'recovery_reserved':'observing',instanceID:input.instanceID,owner:input.owner,recoveredInput:{inputID:input.messageID,payloadHash:input.payloadHash,enqueuedSeq:input.enqueuedSeq,delivery:input.delivery,phase:'adopted'}};return structuredClone(record);},
  requestRecoveredInputDiscard:async input=>{record={...record,revision:record.revision+1,recoveredInputDispositions:[...record.recoveredInputDispositions??[],{inputID:input.messageID,payloadHash:input.payloadHash,enqueuedSeq:input.enqueuedSeq,type:input.type,delivery:input.delivery,phase:'requested'}]};},
  settleRecoveredInputDiscard:async input=>{record={...record,revision:record.revision+1,...[record.anchorID,record.recoveryID,record.continuationID].includes(input.messageID)?{state:'cancelled'}:{},recoveredInputDispositions:record.recoveredInputDispositions.map(item=>item.inputID===input.messageID?{...item,phase:'cancelled',eventID:input.eventID,eventSeq:input.eventSeq}:item)};return record;}};
 let revoked=false,calls=0,loseAck=false;
 const owner=(overrides={})=>createNativeRecoveredInputOwner({databasePath:file,primaryRuntime,captureAuthorization:async()=>async()=>{if(revoked)throw Object.assign(new Error('forbidden'),{statusCode:403});},readiness:()=>{},withSessionLock:async(_id,action)=>action(),...overrides,runOwned:async({action,input,recheck})=>{await recheck();calls++;
  if(action==='discard'){db.prepare('DELETE FROM session_inbox WHERE id=?').run(input.messageID);db.prepare('INSERT INTO event VALUES(?,?,?,?,?,?)').run('evt_cancel:recovered-input',input.sessionID+':recovered-input-cancellation',100,100,'devryan.recovered-input.cancelled@1',JSON.stringify({version:1,sessionID:input.sessionID,inboxID:input.messageID,enqueuedSeq:input.enqueuedSeq,type:input.type,delivery:input.delivery,payloadHash:input.payloadHash,instanceID:'fixture-epoch',nativeEvent:{id:'evt_cancel',type:'session.inbox.cancelled',version:1,aggregateID:input.sessionID,seq:100}}));if(loseAck)throw Object.assign(new Error('ack_lost'),{statusCode:503});}}});
 const scope=snapshot=>({revision:snapshot.revision,messageID:snapshot.inputs[0].messageID,payloadHash:snapshot.inputs[0].payloadHash});
 const write=async()=>{const dir=path.join(root,'harness','provider-recovery');await fs.mkdir(dir,{recursive:true});await fs.writeFile(path.join(dir,sha256(sessionID)+'.json'),JSON.stringify({version:1,key:sha256(sessionID),record}));};
 return {primaryRuntime,root,file,db,sql,sessionID,messageID,add,message,owner,scope,write,record:()=>record,setRecord:value=>{record=value;},setRevoked:()=>{revoked=true;},loseAck:()=>{loseAck=true;},calls:()=>calls};
}
test('bundle inspection binds queued prompt records to exact canonical input and rejects malformed reservations',async()=>{
 const f=await fixture(),storage=path.join(f.root,'harness','session-mutations'),runtime=ledgers.create({directory:storage});
 const fingerprint='e'.repeat(64),item={type:'user',delivery:'queue',payload:{text:'retained input',metadata:{devryan:{admission:{v:1,fingerprint}}}}};
 f.db.prepare('UPDATE session_inbox SET payload=?').run(JSON.stringify(item.payload));await f.write();
 await runtime.registerNativeSession({directory:f.root,sessionID:f.sessionID});
 const scope={directory:f.root,sessionID:f.sessionID,userMessageID:f.messageID,parentID:null,fingerprint,candidateHash:recoveredInputHash(item)};
 await runtime.reservePromptBoundary(scope);
 const verify=proof=>inspectBundleHarness(f.root,{sessionIDs:[f.sessionID],messageIDs:[],verifiedContinuations:proof});
 f.db.prepare('DELETE FROM session_inbox').run();
 await fs.rm(path.join(f.root,'harness','provider-recovery',`${sha256(f.sessionID)}.json`));
 await expect(verify([])).resolves.toBeDefined();
 f.db.prepare('INSERT INTO session_inbox VALUES(?,?,?,?,?,?,?)').run(f.messageID,f.sessionID,'user',JSON.stringify(item.payload),'queue',1,100);
 await f.write();const proofs=await verifyBundleRecoveredInputs(f.sql,f.root);
 await expect(verify(proofs)).resolves.toBeDefined();
 await runtime.registerPrompt({...scope,proof:true});
 await expect(verify(proofs)).resolves.toBeDefined();
 for(const proof of [{...proofs[0],admissionFingerprint:'0'.repeat(64)}, {...proofs[0],itemProof:{...proofs[0].itemProof,hash:'0'.repeat(64)}},
  {...proofs[0],sessionID:'ses_foreign'}, {...proofs[0],directory:'/foreign'}]) {
  await expect(verify([proof])).rejects.toMatchObject({code:'bundle_message_reference_lost'});
 }
 const root=path.join(storage,changeKey(f.root)),db=await openChangeStore(root,path.join(root,'git'));
 const key=`prompts/${changeKey(`${f.sessionID}\0${f.messageID}`)}.json`,saved=await db.get(key);
 for(const invalid of [{...saved,provisional:true,parentID:null,candidateHash:'invalid'},
  {...saved,provisional:true,parentID:null,origins:{ses_foreign:1}},
  {...saved,provisional:true,parentID:'ses_foreign'}, {...saved,provisional:'yes',parentID:null}]) {
  db.set(key,invalid);await db.commit();await expect(verify(proofs)).rejects.toMatchObject({code:'bundle_harness_record_invalid'});
 }
});

test('a committed inbox input recovers its reserved zero-edit boundary after restart',async()=>{
 const f=await fixture(),storage=path.join(f.root,'ledger'),fingerprint='a'.repeat(64);
 const item={type:'user',delivery:'queue',payload:{text:'retained input',metadata:{devryan:{admission:{v:1,fingerprint}}}}};
 const candidateHash=recoveredInputHash(item), scope={directory:f.root,sessionID:f.sessionID,userMessageID:f.messageID,parentID:null,fingerprint,candidateHash};
 const runtime=ledgers.create({directory:storage});
 await runtime.registerNativeSession({directory:f.root,sessionID:f.sessionID});
 f.db.prepare('DELETE FROM session_inbox').run();
 const reserved=await runtime.reservePromptBoundary(scope);
 await expect(runtime.prepareRevert({directory:f.root,sessionID:f.sessionID,messageID:f.messageID})).rejects.toMatchObject({code:'mutation_history_unavailable'});
 await expect(recoverAcceptedPromptBoundary({runtime,databasePath:f.file,...scope})).rejects.toMatchObject({code:'mutation_history_unavailable'});
 f.db.prepare('INSERT INTO session_inbox VALUES(?,?,?,?,?,?,?)').run(f.messageID,f.sessionID,'user',JSON.stringify({...item.payload,text:'forged'}),'queue',1,100);
 await expect(recoverAcceptedPromptBoundary({runtime,databasePath:f.file,...scope})).rejects.toMatchObject({code:'capture_identity_mismatch'});
 f.db.prepare('UPDATE session_inbox SET payload=?').run(JSON.stringify(item.payload));
 const reopened=ledgers.create({directory:storage});
 expect(await recoverAcceptedPromptBoundary({runtime:reopened,databasePath:f.file,...scope})).toBe(true);
 expect(await reopened.registerPrompt({...scope,proof:true})).toEqual(reserved);
 const tx=await reopened.prepareRevert({directory:f.root,sessionID:f.sessionID,messageID:f.messageID});
 expect((await reopened.settleRevert({directory:f.root,transactionID:tx.id,commit:true})).files).toEqual([]);
 const redo=await reopened.prepareRedo({directory:f.root,sessionID:f.sessionID});
 expect((await reopened.settleRevert({directory:f.root,transactionID:redo.id,commit:true})).files).toEqual([]);
 await reopened.registerPrompt({directory:f.root,sessionID:f.sessionID,userMessageID:'msg_next'});
});

test('Stop between native inbox commit and acknowledgement recovers the preflight boundary',async()=>{
 const f=await fixture(),storage=path.join(f.root,'stop-ledger'),runtime=ledgers.create({directory:storage});
 const fingerprint='b'.repeat(64);let allowed=true;
 const native=createNativeAdmissionOwner({runtime,directory:f.root,ownerID:'test-owner',getSession:async()=>({id:f.sessionID,directory:f.root}),
  authorizeOperation:async()=>{},captureWebAuthorization:async()=>async()=>{if(!allowed)throw Object.assign(Error('stopped'),{code:'revoked'});},
  reservePromptBoundary:input=>runtime.reservePromptBoundary(input),registerAcceptedPrompt:input=>runtime.registerPrompt(input)});
 f.db.prepare('DELETE FROM session_inbox').run();
 try {
  await native.withAcceptedOperation({sessionID:f.sessionID,messageID:f.messageID,fingerprint,
   metadata:{devryan:{admission:{fingerprint}}},request:{text:'retained input',delivery:'queue'}},async()=>{
   const permit=JSON.parse(native.requestHeaders()['x-devryan-native-permit']);
   const metadata=await native.handleRpc('native.admission.sealPrompt',{permit,input:{sessionID:f.sessionID,messageID:f.messageID,prompt:{text:'retained input'},delivery:'queue'}});
   const item={id:f.messageID,sessionID:f.sessionID,type:'user',delivery:'queue',payload:{text:'retained input',metadata}};
   await native.handleRpc('native.admission.verifyAccepted',{permit,accepted:{item,phase:'preflight'}});
   f.db.prepare('INSERT INTO session_inbox VALUES(?,?,?,?,?,?,?)').run(f.messageID,f.sessionID,'user',JSON.stringify(item.payload),'queue',1,100);
   allowed=false;
   await expect(native.handleRpc('native.admission.verifyAccepted',{permit,accepted:{item,phase:'committed'}})).rejects.toMatchObject({code:'revoked'});
  });
 } finally {native.dispose();}
 const reopened=ledgers.create({directory:storage});
 let session={id:f.sessionID,directory:f.root};
 const coordinator=createSessionRevertCoordinator({runtime:reopened,directory:path.join(f.root,'coordinator'),
  executions:{isConfined:async()=>true,cancelAndWait:async({sessions})=>({terminated:true,sessions})},
  conversation:{capabilities:async()=>({conversationOnlyRevert:1}),get:async()=>session,
   recoverPromptBoundary:input=>recoverAcceptedPromptBoundary({runtime:reopened,databasePath:f.file,...input,userMessageID:input.messageID}),
   revert:async input=>(session={...session,revert:{messageID:input.messageID,fileRestore:false}}),unrevert:async()=>{session={id:f.sessionID,directory:f.root};return session;}}});
 expect((await coordinator.revert({directory:f.root,sessionID:f.sessionID,messageID:f.messageID})).reverted.files).toEqual([]);
 await reopened.registerPrompt({directory:f.root,sessionID:f.sessionID,userMessageID:'msg_next'});
});

test('recovered reserved sequence includes later published operations in Revert',async()=>{
 const f=await fixture(),directory=path.join(f.root,'project'),storage=path.join(f.root,'ordered-ledger');await fs.mkdir(directory);
 f.db.prepare('UPDATE session_v2 SET directory=?').run(directory);
 const runtime=ledgers.create({directory:storage}),fingerprint='c'.repeat(64);
 await runtime.registerNativeSession({directory,sessionID:f.sessionID});
 const item={type:'user',delivery:'queue',payload:{text:'retained input',metadata:{devryan:{admission:{v:1,fingerprint}}}}};
 f.db.prepare('UPDATE session_inbox SET payload=?').run(JSON.stringify(item.payload));
 const scope={directory,sessionID:f.sessionID,userMessageID:f.messageID,parentID:null,fingerprint,candidateHash:recoveredInputHash(item)};
 await runtime.reservePromptBoundary(scope);await fs.writeFile(path.join(directory,'x'),'before');
 const later=await runtime.begin({directory,sessionID:f.sessionID,userMessageID:'msg_later',messageID:'msg_assistant',callID:'call_later'});
 await fs.writeFile(path.join(later.viewDirectory,'x'),'after');await runtime.finish({directory,token:later.token});
 expect(await recoverAcceptedPromptBoundary({runtime,databasePath:f.file,...scope})).toBe(true);
 const tx=await runtime.prepareRevert({directory,sessionID:f.sessionID,messageID:f.messageID});
 await runtime.settleRevert({directory,transactionID:tx.id,commit:true});
 expect(await fs.readFile(path.join(directory,'x'),'utf8')).toBe('before');
});

test('a promoted native user row proves the same reserved prompt after restart',async()=>{
 const f=await fixture(),storage=path.join(f.root,'promoted-ledger'),runtime=ledgers.create({directory:storage});
 const fingerprint='d'.repeat(64),item={type:'user',delivery:'queue',payload:{text:'retained input',metadata:{devryan:{admission:{v:1,fingerprint}}}}};
 await runtime.registerNativeSession({directory:f.root,sessionID:f.sessionID});
 const scope={directory:f.root,sessionID:f.sessionID,userMessageID:f.messageID,parentID:null,fingerprint,candidateHash:recoveredInputHash(item)};
 await runtime.reservePromptBoundary(scope);f.db.prepare('DELETE FROM session_inbox').run();
 f.message(f.messageID,'user',1,item.payload);
 const reopened=ledgers.create({directory:storage});
 expect(await recoverAcceptedPromptBoundary({runtime:reopened,databasePath:f.file,...scope})).toBe(true);
 expect((await reopened.prepareRevert({directory:f.root,sessionID:f.sessionID,messageID:f.messageID})).boundarySequence).toBe(1);
});

test('initial queued crash is inspectable, fenced, explicitly same-ID adopted and reconstructed',async()=>{
 const f=await fixture(),owner=f.owner();expect(await owner.install('epoch1')).toEqual([f.sessionID]);const snapshot=await owner.snapshot(f.sessionID);
 expect(snapshot.inputs[0]).toMatchObject({messageID:f.messageID,canResume:true,canDiscard:true,preview:'retained input'});
 expect(await owner.details(f.sessionID,f.scope(snapshot))).toMatchObject({text:'retained input',files:[],agents:[]});
 for(const operation of ['admission.prompt','admission.command','session.compact','inbox.queue','inbox.steer','session.synthetic','execution.wake','store.claim'])expect(()=>owner.assertOperation({sessionID:f.sessionID,operation})).toThrow('native_recovered_input_fenced');
 expect(owner.assertOperation({sessionID:f.sessionID,operation:'session.abort'})).toBeUndefined();await owner.action(f.sessionID,'resume-input',f.scope(snapshot),{owner:null});expect(f.calls()).toBe(1);expect((await owner.snapshot(f.sessionID)).state).toBe('resuming');
 await expect(owner.action(f.sessionID,'resume-input',f.scope(snapshot),{owner:null})).rejects.toMatchObject({statusCode:409});const replacement=f.owner();await replacement.install('epoch2');expect((await replacement.snapshot(f.sessionID)).inputs[0].messageID).toBe(f.messageID);
});
test('archived queued input survives restart fenced and cannot resume until unarchived',async()=>{
 const f=await fixture(),owner=f.owner();await owner.install('epoch1');
 f.db.prepare('UPDATE session_v2 SET time_archived=? WHERE id=?').run(123,f.sessionID);
 const replacement=f.owner();expect(await replacement.install('epoch2')).toEqual([f.sessionID]);
 const archived=await replacement.snapshot(f.sessionID);
 expect(archived.inputs[0]).toMatchObject({messageID:f.messageID,canResume:false,reason:'archived_session'});
 for(const operation of ['admission.prompt','inbox.queue','store.claim'])expect(()=>replacement.assertOperation({sessionID:f.sessionID,operation})).toThrow('native_recovered_input_fenced');
 await expect(replacement.action(f.sessionID,'resume-input',f.scope(archived),{owner:null})).rejects.toMatchObject({code:'native_recovered_input_unsupported'});
 const proofs=await verifyBundleRecoveredInputs(f.sql,f.root);expect(proofs).toHaveLength(1);
 expect(()=>assertBundlePendingInput(f.sql,proofs)).not.toThrow();
 f.db.prepare('UPDATE session_v2 SET time_archived=NULL WHERE id=?').run(f.sessionID);
 const unarchived=await replacement.snapshot(f.sessionID);expect(unarchived.inputs[0].canResume).toBe(true);
 await expect(replacement.action(f.sessionID,'resume-input',f.scope(archived),{owner:null})).rejects.toMatchObject({code:'recovery_revision_conflict'});
 f.db.prepare('UPDATE session_v2 SET time_archived=? WHERE id=?').run(-1,f.sessionID);
 expect(()=>readRecoveredNativeInputs(f.sql)).toThrow('native_recovered_input_invalid');
});
test('queued input on a reverted session never stops the start: retained, fenced, discardable, not resumable while the revert stands',async()=>{
 const f=await fixture(),revert=JSON.stringify({messageID:'msg_earlier'});f.db.prepare('UPDATE session_v2 SET revert=? WHERE id=?').run(revert,f.sessionID);
 const queued=()=>f.sql.all('SELECT * FROM session_inbox'),before=queued();
 const proofs=await verifyBundleRecoveredInputs(f.sql,f.root);expect(proofs).toHaveLength(1);expect(()=>assertBundlePendingInput(f.sql,proofs)).not.toThrow();
 const owner=f.owner();expect(await owner.install('epoch1')).toEqual([f.sessionID]);const reverted=await owner.snapshot(f.sessionID);
 expect(reverted).toMatchObject({state:'paused',inputs:[{messageID:f.messageID,preview:'retained input',canResume:false,canDiscard:true,reason:'reverted_session'}]});
 for(const operation of ['admission.prompt','inbox.queue','execution.wake','store.claim'])expect(()=>owner.assertOperation({sessionID:f.sessionID,operation})).toThrow('native_recovered_input_fenced');
 await expect(owner.action(f.sessionID,'resume-input',f.scope(reverted),{owner:null})).rejects.toMatchObject({code:'native_recovered_input_unsupported'});
 // Nor does a continuation of DevRyan's own run it.
 await expect(owner.automatic({sessionID:f.sessionID,messageID:f.messageID,expectedItem:{type:'user',delivery:'queue',payload:{text:'retained input'}}},f.record(),async()=>{},async()=>'ran')).rejects.toMatchObject({code:'native_recovered_input_fenced'});
 expect(f.calls()).toBe(0);expect(queued()).toEqual(before);
 f.db.prepare('UPDATE session_v2 SET revert=NULL WHERE id=?').run(f.sessionID);
 const cleared=await owner.snapshot(f.sessionID);expect(cleared.inputs[0]).toMatchObject({canResume:true,reason:null});
 await expect(owner.action(f.sessionID,'resume-input',f.scope(reverted),{owner:null})).rejects.toMatchObject({code:'recovery_revision_conflict'});
 f.db.prepare('UPDATE session_v2 SET revert=? WHERE id=?').run(revert,f.sessionID);
 await owner.action(f.sessionID,'discard-input',f.scope(await owner.snapshot(f.sessionID)),{owner:null});
 expect(queued()).toEqual([]);expect(await owner.snapshot(f.sessionID)).toBeUndefined();
});
test.each(['queued','promoted'])('archive preserves %s recovered input and its execution fence',async location=>{
 const f=await fixture();
 if(location==='promoted'){f.db.prepare('DELETE FROM session_inbox').run();f.message(f.messageID,'user',1,{text:'retained input'});}
 const recovered=f.owner();await recovered.install('epoch');const before=await recovered.snapshot(f.sessionID);
 let owner,admission,allowed=true,metadata={unrelated:'preserved',devryan:{custom:'preserved'}};
 const client=createOpenCodeClient({getRuntime:()=>({generation:2,baseUrl:'http://fixture.invalid',epoch:1}),getAdmission:()=>admission,
  getAuthHeaders:()=>owner.requestHeaders(),withNativeWebOperation:(spec,action)=>owner.withWebOperation(spec,action),
  fetchImpl:async(_url,options)=>{
   if(options.method==='PATCH'){
    const body=JSON.parse(options.body),permit=JSON.parse(options.headers['x-devryan-native-permit']);
    await expect(owner.handleRpc('native.admission.authorize',{operation:'session.setMetadata',sessionID:f.sessionID,existingPermit:permit,
     input:{sessionID:f.sessionID,metadata:{...body.metadata,unrelated:'changed'}}})).rejects.toMatchObject({code:'native_web_payload_changed'});
    await owner.handleRpc('native.admission.authorize',{operation:'session.setMetadata',sessionID:f.sessionID,existingPermit:permit,input:{sessionID:f.sessionID,metadata:body.metadata}});
    await expect(owner.handleRpc('native.admission.authorize',{operation:'inbox.queue',sessionID:f.sessionID,existingPermit:permit})).rejects.toMatchObject({code:'native_recovered_input_fenced'});
    metadata=body.metadata;
   }
   return Response.json({data:{id:f.sessionID,location:{directory:f.root},metadata,time:{created:1,updated:1}}});
  }});
 admission=createOpenCodeAdmission({getRuntime:()=>({generation:2,baseUrl:'http://fixture.invalid',epoch:1})},{client});
 owner=createNativeAdmissionOwner({directory:f.root,ownerID:'fixture',getSession:id=>client.sessions.get(id),
  authorizeOperation:async()=>{throw new Error('Unscoped operation forbidden');},
  readSessionMetadata:async()=>({id:f.sessionID,directory:f.root,metadata:structuredClone(metadata)}),
  runtime:{registerNativeSession:async()=>{},nativeAdmissionState:async()=>({held:false,revision:0})},
  captureWebAuthorization:async()=>async()=>{if(!allowed)throw Object.assign(new Error('revoked'),{code:'revoked'});},
  assertRecoveredInputOperation:(request,entry)=>recovered.assertOperation(request,entry)});
 try{
  expect((await client.sessions.archive(f.sessionID,123,{directory:f.root})).time.archived).toBe(123);
  expect(metadata).toEqual({unrelated:'preserved',devryan:{custom:'preserved',archive:{sessionID:f.sessionID,at:123}}});
  expect((await recovered.snapshot(f.sessionID)).inputs).toEqual(before.inputs);
  expect((await client.sessions.archive(f.sessionID,null,{directory:f.root})).time.archived??null).toBeNull();
  const spec={operation:'sessions.archive',method:'PATCH',path:`/api/session/${f.sessionID}`,directory:f.root};
  await expect(owner.withWebOperation({...spec,body:{metadata:{devryan:{archive:{sessionID:f.sessionID,at:123}}}}},async()=>{})).rejects.toMatchObject({code:'native_archive_scope_invalid'});
  await expect(owner.withWebOperation({...spec,body:{title:'renamed',metadata}},async()=>{})).rejects.toMatchObject({code:'native_archive_scope_invalid'});
  expect(()=>recovered.assertOperation({sessionID:f.sessionID,operation:'session.setMetadata'})).toThrow('native_recovered_input_fenced');
  expect(()=>recovered.assertOperation({sessionID:f.sessionID,operation:'web.operation'})).toThrow('native_recovered_input_fenced');
  expect(()=>recovered.assertOperation({sessionID:f.sessionID,operation:'execution.wake'})).toThrow('native_recovered_input_fenced');
  allowed=false;await expect(client.sessions.archive(f.sessionID,456,{directory:f.root})).rejects.toMatchObject({code:'revoked'});
  expect((await recovered.snapshot(f.sessionID)).inputs).toEqual(before.inputs);
 }finally{owner.dispose();}
});
test('ordinary resumed operations acquire their recovered grant before checking the admission entry',async()=>{
 const f=await fixture(),recovered=f.owner();await recovered.install('epoch');
 const owner=createNativeAdmissionOwner({directory:f.root,ownerID:'fixture',getSession:async()=>({id:f.sessionID,directory:f.root}),
  authorizeOperation:async()=>{},runtime:{registerNativeSession:async()=>{},nativeAdmissionState:async()=>({held:false,revision:0})},
  captureWebAuthorization:async()=>async()=>{},assertRecoveredInputOperation:(request,entry)=>recovered.assertOperation(request,entry)});
 try{
  await recovered.automatic({sessionID:f.sessionID,messageID:f.messageID,expectedItem:{type:'user',delivery:'queue',payload:{text:'retained input'}}},f.record(),async()=>{},async()=>{
   await owner.withWebOperation({operation:'sessions.rename',method:'PATCH',path:`/api/session/${f.sessionID}`,directory:f.root,body:{title:'Resumed input'}},async()=>{
    const permit=JSON.parse(owner.requestHeaders()['x-devryan-native-permit']);
    await owner.handleRpc('native.admission.authorize',{operation:'session.rename',sessionID:f.sessionID,existingPermit:permit,input:{sessionID:f.sessionID,title:'Resumed input'}});
   });
  });
 }finally{owner.dispose();}
});
test('details project retained skill and file attachments to the renderer contract',async()=>{
 const f=await fixture(),hashed='devryan-539ddc37a961e3aceadfc7bbb540b8e7';
 f.db.prepare('UPDATE session_inbox SET payload=?').run(JSON.stringify({text:'use /superpowers',
  files:[{data:'aGk=',mime:'text/plain',source:{type:'inline'},name:'note.txt'},{data:'',mime:'image/png',source:{type:'uri',uri:'https://fixture.invalid/a.png'}}],
  skills:[{id:hashed,name:'Superpowers',text:'full reviewed skill body',mention:{start:4,end:16,text:'/superpowers'}}]}));
 const owner=f.owner();await owner.install('epoch');const snapshot=await owner.snapshot(f.sessionID);
 const details=await owner.details(f.sessionID,f.scope(snapshot));
 expect(details.files).toEqual([{uri:'data:text/plain;base64,aGk=',name:'note.txt',mime:'text/plain'},{uri:'https://fixture.invalid/a.png',mime:'image/png'}]);
 expect(details.skills).toEqual([{id:hashed,name:'Superpowers'}]);
});
test('stale hash, revision and revoked principal never dispatch',async()=>{
 const f=await fixture(),owner=f.owner();await owner.install('epoch');const scope=f.scope(await owner.snapshot(f.sessionID));await expect(owner.action(f.sessionID,'resume-input',{...scope,payloadHash:'0'.repeat(64)},{owner:null})).rejects.toMatchObject({statusCode:409});
 f.db.prepare('UPDATE session_inbox SET payload=?').run(JSON.stringify({text:'changed'}));await expect(owner.action(f.sessionID,'resume-input',scope,{owner:null})).rejects.toMatchObject({statusCode:409});const fresh=f.scope(await owner.snapshot(f.sessionID));f.setRevoked();await expect(owner.action(f.sessionID,'resume-input',fresh,{owner:null})).rejects.toMatchObject({statusCode:403});expect(f.calls()).toBe(0);
});
test('competing inputs remain retained and lost cancel ACK reconciles by exact event on replacement',async()=>{
 const f=await fixture();f.add('msg_competitor','other accepted input',2);const owner=f.owner();await owner.install('epoch');const snapshot=await owner.snapshot(f.sessionID);expect(snapshot.inputs).toHaveLength(2);expect(snapshot.inputs.every(item=>!item.canResume&&item.canDiscard)).toBe(true);
 f.loseAck();await expect(owner.action(f.sessionID,'discard-input',f.scope(snapshot),{owner:null})).rejects.toMatchObject({statusCode:503});expect(f.record().recoveredInputDispositions[0].phase).toBe('requested');const replacement=f.owner();await replacement.install('next');expect(f.record().recoveredInputDispositions[0].phase).toBe('cancelled');expect((await replacement.snapshot(f.sessionID)).inputs.map(item=>item.messageID)).toEqual(['msg_competitor']);expect(f.calls()).toBe(1);
});
test('unknown started incomplete work is inspect-only; only typed authoritative completion settles',async()=>{
 const f=await fixture();f.db.prepare('DELETE FROM session_inbox').run();f.message(f.messageID,'user',1,{text:'retained input'});f.message('msg_assistant','assistant',2,{agent:'build',model:{providerID:'devryan-smoke',id:'smoke-write',variant:'default'},content:[]});const owner=f.owner();await owner.install('epoch');expect((await owner.snapshot(f.sessionID)).inputs[0]).toMatchObject({canResume:false,canDiscard:false,reason:'incomplete_assistant'});
 const data={time:{created:100,completed:101},agent:'build',model:{providerID:'devryan-smoke',id:'smoke-write',variant:'default'},content:[],finish:'stop'};f.db.prepare('UPDATE session_message SET data=? WHERE id=?').run(JSON.stringify(data),'msg_assistant');const replacement=f.owner();expect(await replacement.install('next')).toEqual([]);
 f.db.prepare('UPDATE session_message SET data=? WHERE id=?').run(JSON.stringify({...data,time:{created:100,completed:'yes'}}),'msg_assistant');expect(()=>readRecoveredNativeInputs(f.sql,[f.messageID])).toThrow();
});
test('automatic continuation compares encoded payload and refuses a competing batch before publish',async()=>{
 const f=await fixture(),owner=f.owner();await owner.install('epoch');await expect(owner.automatic({sessionID:f.sessionID,messageID:f.messageID,expectedItem:{type:'user',delivery:'queue',payload:{text:'changed'}}},f.record(),async()=>{},async()=>{})).rejects.toMatchObject({statusCode:409});const expectedItem={type:'user',delivery:'queue',payload:{text:'retained input'}};await owner.automatic({sessionID:f.sessionID,messageID:f.messageID,expectedItem},f.record(),async()=>{},async()=>{});const grant=owner.assertOperation({sessionID:f.sessionID,operation:'store.claim'});
 await expect(owner.beforePublish({events:[{type:'session.inbox.delivered',data:{sessionID:f.sessionID,inboxID:f.messageID}}],pending:[{id:f.messageID,sessionID:f.sessionID,payloadHash:recoveredInputHash(expectedItem)},{id:'msg_foreign',sessionID:f.sessionID,payloadHash:recoveredInputHash(expectedItem)}],grant:{recoveredInputGrant:grant}})).rejects.toMatchObject({statusCode:409});
});
test('private bundle proofs are occurrence-scoped and cancellation-pinned; default guard remains strict',async()=>{
 const f=await fixture();await f.write();const proofs=await verifyBundleRecoveredInputs(f.sql,f.root);expect(()=>assertBundlePendingInput(f.sql,proofs)).not.toThrow();expect(()=>assertBundlePendingInput(f.sql)).toThrow('migration_pending_input_unsupported');await expect(inspectBundleHarness(f.root,{sessionIDs:[f.sessionID],messageIDs:[],verifiedContinuations:proofs})).resolves.toBeDefined();
 f.setRecord({...f.record(),foreign:{anchorID:f.messageID}});await f.write();const borrowed=await verifyBundleRecoveredInputs(f.sql,f.root);await expect(inspectBundleHarness(f.root,{sessionIDs:[f.sessionID],messageIDs:[],verifiedContinuations:borrowed})).rejects.toMatchObject({code:'bundle_message_reference_lost'});
 f.setRecord({...f.record(),foreign:undefined});const owner=f.owner();await owner.install('epoch');await owner.action(f.sessionID,'discard-input',f.scope(await owner.snapshot(f.sessionID)),{owner:null});await f.write();const cancelled=await verifyBundleRecoveredInputs(f.sql,f.root);expect(cancelled[0].cancellation.eventID).toBe('evt_cancel');await expect(inspectBundleHarness(f.root,{sessionIDs:[f.sessionID],messageIDs:[],verifiedContinuations:cancelled})).resolves.toBeDefined();f.db.prepare('DELETE FROM event').run();expect(nativeInputCancellation(f.sql,{messageID:f.messageID,sessionID:f.sessionID,enqueuedSeq:1})).toBeNull();expect(()=>assertBundlePendingInput(f.sql,cancelled)).toThrow('migration_pending_input_unsupported');
});

test('settled adoption history and harmless notices do not consume the startup backlog bound',async()=>{
 const f=await fixture(),records=[];
 // Seed the history in one transaction instead of syncing every fixture row.
 f.db.exec('BEGIN');for(let index=0;index<140;index++){
  const sessionID='ses_history'+index,userID='msg_history'+index,assistantID='msg_done'+index;
  f.db.prepare('INSERT INTO session_v2 VALUES(?,?,?,?,?,?,?,?)').run(sessionID,f.root,null,'build',null,'[]',null,null);
  for(const [id,type,seq,data] of [[userID,'user',1,{time:{created:1},text:'done'}],[assistantID,'assistant',2,{time:{created:1,completed:2},agent:'build',model:{providerID:'devryan-smoke',id:'smoke-write'},content:[],finish:'stop'}]])f.db.prepare('INSERT INTO session_message VALUES(?,?,?,?,?)').run(id,sessionID,type,seq,JSON.stringify(data));
  records.push({...f.record(),sessionID,anchorID:userID,stepID:assistantID,recoveredInput:{inputID:userID,payloadHash:'a'.repeat(64),enqueuedSeq:1,delivery:'queue',phase:'adopted'}});
  f.message('msg_notice'+index,'synthetic',index+10,{text:'status',metadata:{devryan:{v:1,origin:'interview',statusOnly:true}}});
 }
 f.db.exec('COMMIT');
 f.primaryRuntime.nativeStartupRecords=async()=>[...records,f.record()];const owner=f.owner();expect(await owner.install('epoch')).toEqual([f.sessionID]);expect((await owner.snapshot(f.sessionID)).inputs).toHaveLength(1);
});
test('refresh is scoped to the affected session while unrelated live queues keep working',async()=>{
 const f=await fixture(),owner=f.owner();await owner.install('epoch');f.db.prepare('INSERT INTO session_v2 VALUES(?,?,?,?,?,?,?,?)').run('ses_live',f.root,null,'build',null,'[]',null,null);
 for(let index=0;index<140;index++)f.db.prepare('INSERT INTO session_inbox VALUES(?,?,?,?,?,?,?)').run('msg_live'+index,'ses_live','user',JSON.stringify({text:'normal live input'}),'queue',index+1,100);
 expect((await owner.snapshot(f.sessionID)).inputs[0].messageID).toBe(f.messageID);expect(owner.assertOperation({sessionID:'ses_live',operation:'inbox.steer'})).toBeUndefined();
});
test('restored shell grant compares immutable owner item hash without persisted native events',async()=>{
 const f=await fixture(),text='owned shell result',receipt={token:'receipt-token',jobID:'job_original',command:'owned command',exitCode:0};
 const item={type:'synthetic',delivery:'queue',payload:{text,description:receipt.command,metadata:{source:'shell',jobID:receipt.jobID,shellID:receipt.jobID,state:'completed',exit:0,devryan:{v:1,origin:'native_shell',planMode:false,admission:{v:1,fingerprint:nativeShellCompletionFingerprint({sessionID:f.sessionID,messageID:f.messageID,token:receipt.token,text})}}}}};
 f.db.prepare('UPDATE session_inbox SET type=?,payload=?').run(item.type,JSON.stringify(item.payload));expect(f.db.prepare('SELECT * FROM event').all()).toEqual([]);const owner=f.owner();await owner.install('epoch');
 // Nothing to decide, so nothing to press: a waiting notice shows no card, and no action reaches it.
 expect(await owner.snapshot(f.sessionID)).toBeUndefined();await expect(owner.action(f.sessionID,'discard-input',{messageID:f.messageID,payloadHash:recoveredInputHash(item),revision:'0'.repeat(64)},{owner:null})).rejects.toMatchObject({statusCode:409});expect(f.calls()).toBe(0);
 await expect(owner.automatic({sessionID:f.sessionID,messageID:f.messageID,shellReceipt:{...receipt,itemDelivery:'queue',itemHash:'0'.repeat(64)}},null,async()=>{},async()=>{})).rejects.toMatchObject({statusCode:409});
 expect(owner.hasCurrentGrant(f.sessionID,'epoch')).toBe(false);
 await expect(owner.automatic({sessionID:f.sessionID,messageID:f.messageID,shellReceipt:{...receipt,itemDelivery:'queue',itemHash:recoveredInputHash(item)}},null,async()=>{},async()=>{
  expect(owner.hasCurrentGrant(f.sessionID,'epoch')).toBe(true);
  expect(owner.hasCurrentGrant('ses_unknown','epoch')).toBe(false);
  expect(owner.hasCurrentGrant(f.sessionID,'stale')).toBe(false);
 })).resolves.toBeUndefined();
 await owner.install('replacement');expect(owner.hasCurrentGrant(f.sessionID,'epoch')).toBe(false);expect(owner.hasCurrentGrant(f.sessionID,'replacement')).toBe(false);
 const replacement=f.owner();f.db.prepare('DELETE FROM session_inbox').run();f.message(f.messageID,'synthetic',2,item.payload);await replacement.install('next');const promotedItem={...item,delivery:'steer'};
 await expect(replacement.automatic({sessionID:f.sessionID,messageID:f.messageID,shellReceipt:{...receipt,itemDelivery:'steer',itemHash:recoveredInputHash(promotedItem)}},null,async()=>{},async()=>{})).resolves.toBeUndefined();
 expect(replacement.hasCurrentGrant(f.sessionID,'next')).toBe(true);
 f.message('msg_consumed','assistant',3,{time:{created:101,completed:102},agent:'build',model:{providerID:'devryan-smoke',id:'smoke-write',variant:'default'},content:[],finish:'stop'});
 await replacement.published(f.sessionID);expect(replacement.hasCurrentGrant(f.sessionID,'next')).toBe(false);
});
const waiting=(f,id,type,payload,seq)=>f.db.prepare('INSERT INTO session_inbox VALUES(?,?,?,?,?,?,?)').run(id,f.sessionID,type,JSON.stringify(payload),'queue',seq,100);
const notice={text:'command ended',metadata:{source:'shell'}};
test('a notice or a compaction in the history, or a waiting notice, never holds a session',async()=>{
 const f=await fixture();f.db.prepare('DELETE FROM session_inbox').run();
 f.message('msg_done','user',1,{text:'earlier'});f.message('msg_reply','assistant',2,{time:{created:100,completed:101},agent:'build',model:{providerID:'devryan-smoke',id:'smoke-write',variant:'default'},content:[],finish:'stop'});
 f.message('msg_notice','synthetic',3,notice);f.message('msg_cut','compaction',4,{status:'running',reason:'manual',summary:'',recent:''});waiting(f,'msg_waiting','synthetic',notice,5);waiting(f,'msg_waiting2','synthetic',notice,6);
 const free=async owner=>{
  expect(owner.has(f.sessionID)).toBe(false);expect(await owner.snapshot(f.sessionID)).toBeUndefined();
  for(const operation of ['admission.prompt','inbox.queue','execution.wake','store.claim','session.compact'])expect(owner.assertOperation({sessionID:f.sessionID,operation})).toBeUndefined();
 };
 const owner=f.owner();await owner.install('epoch');await free(owner);
 // The next prompt takes both waiting notices along and is not itself taken for retained input.
 waiting(f,'msg_new','user',{text:'next'},7);await owner.published(f.sessionID);await free(owner);
 await expect(owner.beforePublish({events:['msg_waiting','msg_waiting2','msg_new'].map(inboxID=>({type:'session.inbox.delivered',data:{sessionID:f.sessionID,inboxID}})),pending:[],grant:{}})).resolves.toEqual([]);
 // A prompt that is itself retained holds the session as before.
 const replacement=f.owner();await replacement.install('next');expect((await replacement.snapshot(f.sessionID)).inputs.map(input=>input.messageID)).toEqual(['msg_new']);
 expect(()=>replacement.assertOperation({sessionID:f.sessionID,operation:'admission.prompt'})).toThrow('native_recovered_input_fenced');
});
// The model was never asked about these: the previous process ended after the notices reached the history.
test.each([[0,false],[1,false],[3,false],[2,true]])('%s unanswered notices (stopped: %s) never refuse the start or the next prompt',async(count,stopped)=>{
 const f=await fixture(),runtime=ledgers.create({directory:path.join(f.root,'ledger')}),wakes=[];f.db.prepare('DELETE FROM session_inbox').run();
 execFileSync('git',['init','--quiet',f.root]);await runtime.registerNativeSession({directory:f.root,sessionID:f.sessionID});
 const scope={directory:f.root,sessionID:f.sessionID,userMessageID:'msg_user',messageID:'msg_reply',kind:'process'};
 f.message('msg_user','user',1,{text:'run them'});f.message('msg_reply','assistant',2,{time:{created:100,completed:101},agent:'build',model:{providerID:'devryan-smoke',id:'smoke-write',variant:'default'},content:[],finish:'stop'});
 for(let index=0;index<count;index++){
  const callID='call_'+index,jobID='sh_'+index,notificationID='msg_notice'+index,lease=await runtime.begin({...scope,callID});
  await runtime.claimLease({directory:f.root,token:lease.token,kind:'process'});await runtime.bindNativeShellJob({...scope,token:lease.token,callID,jobID,command:'sleep 10'});
  const text='ended '+index,payload={text,description:'sleep 10',metadata:{source:'shell',jobID,shellID:jobID,state:'completed',exit:0,devryan:{v:1,origin:'native_shell',planMode:false,admission:{v:1,fingerprint:nativeShellCompletionFingerprint({sessionID:f.sessionID,messageID:notificationID,token:lease.token,text})}}}};
  await runtime.bindNativeShellNotification({...scope,jobID,notificationID,itemHash:recoveredInputHash({type:'synthetic',delivery:'queue',payload}),itemDelivery:'queue'});
  await runtime.finish({directory:f.root,token:lease.token});await runtime.acknowledgeNativeShellCompletion({...scope,jobID,notificationID});
  await runtime.deferNativeContinuation({...scope,operation:'shell.complete:'+jobID});f.message(notificationID,'synthetic',3+index,payload);
 }
 f.setRecord({...f.record(),state:stopped?'cancelled':'completed',reason:stopped?'stop':null,anchorID:'msg_user',stepID:'msg_reply'});
 const recovered=f.owner();await recovered.install('epoch');
 const owner=createNativeAdmissionOwner({runtime,directory:f.root,ownerID:'fixture',getSession:async()=>({id:f.sessionID,directory:f.root}),authorizeOperation:async()=>{},withSessionLock:async(_id,action)=>action(),
  readQueuedPrimaryRecord:async()=>f.record(),assertRecoveredInputOperation:(request,entry)=>recovered.assertOperation(request,entry),withRecoveredShellGrant:(input,authorize,action)=>recovered.automatic(input,null,authorize,action),isUnansweredNotice:input=>recovered.isUnansweredNotice(input),
  getShellJobReceipt:async input=>({lease:await runtime.nativeShellJob(input),receipt:{terminated:true,confined:true,exitCode:0}}),onContinuation:async input=>{wakes.push(input.messageID);return {kind:'registered',messageID:input.messageID};}});
 try{
  const ids=Array.from({length:count},(_,index)=>'msg_notice'+index),owed=()=>runtime.nativeContinuations({directory:f.root,sessionID:f.sessionID});
  // They are in the history, so no start asks the model about them, however often it happens; they go with the next prompt.
  for(let start=0;start<2;start++)await owner.recoverShellContinuations({directory:f.root});
  expect(wakes).toEqual([]);expect(await owed()).toHaveLength(count);
  // A hold that is released asks nothing either, and is really released.
  await owner.handleRpc('native.admission.hold',{sessionID:f.sessionID});await owner.handleRpc('native.admission.releaseHold',{sessionID:f.sessionID});
  expect(wakes).toEqual([]);expect((await runtime.nativeAdmissionState({directory:f.root,sessionID:f.sessionID})).held).toBe(false);
  expect(recovered.has(f.sessionID)).toBe(false);for(const operation of ['admission.prompt','session.prompt'])expect(recovered.assertOperation({sessionID:f.sessionID,operation})).toBeUndefined();
  // The next prompt's step names them, once each; that settles every one, and the start after it has nothing left.
  f.message('msg_next','user',20,{text:'next'});f.message('msg_answer','assistant',21,{time:{created:200},agent:'build',model:{providerID:'devryan-smoke',id:'smoke-write',variant:'default'},content:[]});
  await owner.acknowledgeStartedContinuation({sessionID:f.sessionID,userMessageID:'msg_next',assistantMessageID:'msg_answer',consumedUserMessageIDs:[...ids,'msg_next']});
  expect(await owed()).toEqual([]);
  for(const [index,id] of ids.entries())expect((await runtime.nativeShellJob({directory:f.root,sessionID:f.sessionID,jobID:'sh_'+index})).nativeShellJob).toMatchObject({deliveredID:id,continuedID:id,continuedAssistantID:'msg_answer'});
  await owner.recoverShellContinuations({directory:f.root});expect(wakes).toEqual([]);
 }finally{owner.dispose();}
});
test('only a notice that is in the history without an answer after it counts as unanswered',async()=>{
 const f=await fixture(),owner=f.owner(),ask=(messageID,sessionID=f.sessionID)=>owner.isUnansweredNotice({sessionID,messageID});waiting(f,'msg_waiting','synthetic',notice,2);
 f.message('msg_first','synthetic',3,notice);f.message('msg_reply','assistant',4,{content:[]});f.message('msg_second','synthetic',5,notice);f.message('msg_user','user',6,{text:'next'});
 expect(['msg_waiting','msg_first','msg_second','msg_user','msg_gone'].map(id=>ask(id))).toEqual([false,false,true,false,false]);expect(ask('msg_second','ses_other')).toBe(false);
});
test('a retained prompt with a waiting notice can be resumed, and takes the notice along',async()=>{
 const f=await fixture();waiting(f,'msg_waiting','synthetic',notice,2);const owner=f.owner();await owner.install('epoch');
 const snapshot=await owner.snapshot(f.sessionID);expect(snapshot.inputs).toHaveLength(1);expect(snapshot.inputs[0]).toMatchObject({messageID:f.messageID,canResume:true,canDiscard:true,reason:null});
 await owner.automatic({sessionID:f.sessionID,messageID:f.messageID,expectedItem:{type:'user',delivery:'queue',payload:{text:'retained input'}}},f.record(),async()=>{},async()=>{
  const grant=owner.assertOperation({sessionID:f.sessionID,operation:'store.claim'}),row={id:f.messageID,sessionID:f.sessionID,payloadHash:recoveredInputHash({type:'user',delivery:'queue',payload:{text:'retained input'}})};
  const publish=(events,pending)=>owner.beforePublish({events:events.map(inboxID=>({type:'session.inbox.delivered',data:{sessionID:f.sessionID,inboxID}})),pending,grant:{recoveredInputGrant:grant}});
  await expect(publish([f.messageID,'msg_waiting'],[row,{id:'msg_waiting',sessionID:f.sessionID,payloadHash:'x'}])).resolves.toEqual([]);
  await expect(publish([f.messageID,'msg_foreign'],[row])).rejects.toMatchObject({statusCode:409});
 });
});
test('a start that ended after the notices moved ahead leaves the prompt to the person, exactly as accepted',async()=>{
 const f=await fixture(),accepted=recoveredInputHash({type:'user',delivery:'queue',payload:{text:'retained input'}});f.message('msg_moved','synthetic',2,notice);
 const owner=f.owner();await owner.install('epoch');const snapshot=await owner.snapshot(f.sessionID);
 expect(snapshot.inputs).toMatchObject([{messageID:f.messageID,payloadHash:accepted,delivery:'queue',canResume:true,canDiscard:true,reason:null}]);
 for(const operation of ['execution.wake','store.claim','admission.prompt'])expect(()=>owner.assertOperation({sessionID:f.sessionID,operation})).toThrow('native_recovered_input_fenced');
 await owner.action(f.sessionID,'discard-input',f.scope(snapshot),{owner:null});
 // The prompt is gone; the notice alone in the history holds nothing and is no input of its own.
 expect(owner.has(f.sessionID)).toBe(false);expect(await owner.snapshot(f.sessionID)).toBeUndefined();
 expect(owner.assertOperation({sessionID:f.sessionID,operation:'admission.prompt'})).toBeUndefined();
});
test('a compaction that still waits holds the session until the person discards it',async()=>{
 const f=await fixture();f.db.prepare('DELETE FROM session_inbox').run();waiting(f,'msg_compact','compaction',{},2);const owner=f.owner();await owner.install('epoch');
 const snapshot=await owner.snapshot(f.sessionID);expect(snapshot.inputs).toMatchObject([{messageID:'msg_compact',type:'compaction',canResume:false,canDiscard:true}]);
 expect(()=>owner.assertOperation({sessionID:f.sessionID,operation:'admission.prompt'})).toThrow('native_recovered_input_fenced');
 await owner.action(f.sessionID,'discard-input',f.scope(snapshot),{owner:null});
 expect(await owner.snapshot(f.sessionID)).toBeUndefined();expect(owner.assertOperation({sessionID:f.sessionID,operation:'admission.prompt'})).toBeUndefined();
});
test('cancel PRE publication rechecks fresh principal and old Step cannot consume pending reservation',async()=>{
 const f=await fixture(),owner=f.owner();await owner.install('epoch');const hash=(await owner.snapshot(f.sessionID)).inputs[0].payloadHash;
 await expect(owner.beforePublish({events:[{type:'session.inbox.cancelled',data:{sessionID:f.sessionID,inboxID:f.messageID}}],pending:[{id:f.messageID,sessionID:f.sessionID,payloadHash:hash}],grant:{recoveredInputCancellation:{messageID:f.messageID,payloadHash:hash},reauthorize:async()=>{throw Error('revoked');}}})).rejects.toThrow('revoked');
 const record={...f.record(),stepID:'msg_oldStep',continuationID:f.messageID,nativeContinuation:{messageID:f.messageID}};f.setRecord(record);const item={type:'user',delivery:'queue',payload:{text:'retained input'}};
 await owner.automatic({sessionID:f.sessionID,messageID:f.messageID,expectedItem:item},record,async()=>{},async()=>{});const grant=owner.assertOperation({sessionID:f.sessionID,operation:'store.claim'});f.setRecord({...record,nativeContinuation:undefined});
 await expect(owner.beforePublish({events:[{type:'session.inbox.delivered',data:{sessionID:f.sessionID,inboxID:f.messageID}}],pending:[{id:f.messageID,sessionID:f.sessionID,payloadHash:hash}],grant:{recoveredInputGrant:grant}})).rejects.toMatchObject({statusCode:409});
});
test('discard-only historical guarded reference retains proof and unrelated later events do not expire it',async()=>{
 const f=await fixture();f.add('msg_latest','latest original',2);f.setRecord({...f.record(),anchorID:'msg_latest',guardedIDs:[f.messageID]});const owner=f.owner();await owner.install('epoch');const snapshot=await owner.snapshot(f.sessionID);expect(snapshot.inputs[0].canResume).toBe(false);await owner.action(f.sessionID,'discard-input',f.scope(snapshot),{owner:null});
 expect(f.record().recoveredInputDispositions[0].phase).toBe('cancelled');expect(f.record().state).toBe('needs_attention');
 for(let index=0;index<140;index++)f.db.prepare('INSERT INTO event VALUES(?,?,?,?,?,?)').run('evt_later'+index,f.sessionID,index+200,100,'session.inbox.cancelled',JSON.stringify({sessionID:f.sessionID,inboxID:'msg_other'+index}));
 await f.write();const proofs=await verifyBundleRecoveredInputs(f.sql,f.root);expect(proofs.find(proof=>proof.id===f.messageID).paths).toEqual(['record.guardedIDs.0']);
 await expect(inspectBundleHarness(f.root,{sessionIDs:[f.sessionID],messageIDs:[],verifiedContinuations:proofs})).resolves.toBeDefined();
});

test('cancellation receipts bind accepted row and real event identity, and pin exact receipt bytes',async()=>{
 const f=await fixture(),owner=f.owner();await owner.install('epoch');await owner.action(f.sessionID,'discard-input',f.scope(await owner.snapshot(f.sessionID)),{owner:null});await f.write();
 const input={messageID:f.messageID,sessionID:f.sessionID,...f.record().recoveredInputDispositions[0]};
 const row=f.db.prepare('SELECT * FROM event').get(),data=JSON.parse(row.data),proofs=await verifyBundleRecoveredInputs(f.sql,f.root);
 expect(nativeInputCancellation(f.sql,input)).toMatchObject({eventID:'evt_cancel',seq:100});
 expect(verifiedNativeUserCancellations(f.sql)).toEqual([{id:f.messageID,sessionID:f.sessionID,directory:f.root,payloadHash:input.payloadHash}]);
 for(const change of [{enqueuedSeq:2},{payloadHash:'0'.repeat(64)},{delivery:'steer'},{type:'synthetic'},{nativeEvent:{...data.nativeEvent,seq:99}},{nativeEvent:{...data.nativeEvent,aggregateID:'ses_foreign'}}]){
  f.db.prepare('UPDATE event SET data=?').run(JSON.stringify({...data,...change}));expect(nativeInputCancellation(f.sql,input)).toBeNull();
  if(change.type==='synthetic'||change.nativeEvent)expect(verifiedNativeUserCancellations(f.sql)).toEqual([]);
 }
 f.db.prepare('UPDATE event SET data=?').run(JSON.stringify({...data,instanceID:'another-live-instance'}));expect(()=>assertBundlePendingInput(f.sql,proofs)).toThrow('migration_pending_input_unsupported');
 f.db.prepare('UPDATE event SET data=?').run(row.data);f.add(f.messageID,'reused ID',101);expect(nativeInputCancellation(f.sql,input)).toBeNull();expect(verifiedNativeUserCancellations(f.sql)).toEqual([]);
});

test('queued and cancelled fallback prompt aliases use only the exact validated owning occurrence',async()=>{
 const f=await fixture(),original=f.record(),execution={providerID:'saved',modelID:'read-only',agent:original.agent,variant:'default'};
 f.message('msg_anchor','user',1,{text:'original request'});f.message('msg_failed','assistant',2,{time:{created:100,completed:101},agent:original.agent,model:{providerID:original.providerID,id:original.modelID,variant:original.variant},content:[],finish:'stop'});
 f.db.prepare('UPDATE session_inbox SET enqueued_seq=? WHERE id=?').run(3,f.messageID);
 f.setRecord({...original,anchorID:'msg_anchor',stepID:'msg_failed',failedID:'msg_failed',requestedAt:100,instanceID:'fixture',recoveryID:f.messageID,attemptCount:1,guardedIDs:[f.messageID],
  nativeFallback:{stepID:'msg_failed',userMessageID:'msg_anchor',tried:['devryan-smoke/smoke-write'],exhaustion:0,execution},recoveryExecution:execution,
  recoveryPrompt:{messageID:f.messageID,agent:original.agent,model:{providerID:execution.providerID,modelID:execution.modelID},variant:execution.variant,parts:[{type:'text',text:'retained input'}],tools:{read:true,'*':false}}});
 await f.write();const canonical=['msg_anchor','msg_failed'],proofs=await verifyBundleRecoveredInputs(f.sql,f.root);
 await expect(inspectBundleHarness(f.root,{sessionIDs:[f.sessionID],messageIDs:canonical,verifiedContinuations:proofs})).resolves.toBeDefined();
 expect(proofs[0].paths).toEqual(['record.recoveryID','record.recoveryPrompt.messageID','record.guardedIDs.0']);
 expect(()=>assertBundlePendingInput(f.sql)).toThrow('migration_pending_input_unsupported');await expect(verifyBundleRecoveredInputs(f.sql,f.root,{cancelledOnly:true})).rejects.toMatchObject({code:'migration_pending_input_unsupported'});
 const valid=structuredClone(f.record());f.setRecord({...valid,recoveryPrompt:{...valid.recoveryPrompt,messageID:'msg_foreign'}});await f.write();await expect(verifyBundleRecoveredInputs(f.sql,f.root)).rejects.toMatchObject({code:'migration_pending_input_unsupported'});
 f.setRecord({...valid,recoveryExecution:undefined});await f.write();const unowned=await verifyBundleRecoveredInputs(f.sql,f.root);await expect(inspectBundleHarness(f.root,{sessionIDs:[f.sessionID],messageIDs:canonical,verifiedContinuations:unowned})).rejects.toMatchObject({code:'bundle_message_reference_lost'});
 f.setRecord({...valid,foreign:{recoveryPrompt:{messageID:f.messageID}}});await f.write();const borrowed=await verifyBundleRecoveredInputs(f.sql,f.root);await expect(inspectBundleHarness(f.root,{sessionIDs:[f.sessionID],messageIDs:canonical,verifiedContinuations:borrowed})).rejects.toMatchObject({code:'bundle_message_reference_lost'});
 f.setRecord(valid);await f.write();const context=path.join(f.root,'harness','context','borrow.json');await fs.mkdir(path.dirname(context),{recursive:true});await fs.writeFile(context,JSON.stringify({sessionID:f.sessionID,recoveryPrompt:{messageID:f.messageID}}));
 await expect(inspectBundleHarness(f.root,{sessionIDs:[f.sessionID],messageIDs:canonical,verifiedContinuations:await verifyBundleRecoveredInputs(f.sql,f.root)})).rejects.toMatchObject({code:'bundle_message_reference_lost'});await fs.rm(context);
 const owner=f.owner();await owner.install('epoch');await owner.action(f.sessionID,'discard-input',f.scope(await owner.snapshot(f.sessionID)),{owner:null});await f.write();
 const cancelled=await verifyBundleRecoveredInputs(f.sql,f.root,{cancelledOnly:true});expect(cancelled[0].cancellation.eventID).toBe('evt_cancel');expect(cancelled[0].paths).toEqual(['record.recoveryID','record.recoveryPrompt.messageID','record.guardedIDs.0']);
 await expect(inspectBundleHarness(f.root,{sessionIDs:[f.sessionID],messageIDs:canonical,verifiedContinuations:cancelled})).resolves.toBeDefined();expect(()=>assertBundlePendingInput(f.sql,cancelled)).not.toThrow();
});

 test('live fallback status proof spans durable adoption, preserves same-ID promotion and expires with its epoch',async()=>{
 const f=await fixture(),original=f.record(),execution={providerID:original.providerID,modelID:original.modelID,agent:original.agent,variant:original.variant};
 f.setRecord({...original,anchorID:'msg_anchor',stepID:'msg_failed',instanceID:'old',attemptCount:1,recoveryID:f.messageID,guardedIDs:[f.messageID],recoveryExecution:execution,
  recoveryPrompt:{messageID:f.messageID,agent:original.agent,model:{providerID:execution.providerID,modelID:execution.modelID},variant:execution.variant,parts:[{type:'text',text:'retained input'}],tools:{read:true,'*':false}}});
 const owner=f.owner();await owner.install('epoch');const scope=f.scope(await owner.snapshot(f.sessionID));
 expect(await owner.isRecoveryDispatchPending(f.record(),{itemHash:scope.payloadHash})).toBe(false);
 const old=f.record();f.setRecord({...old,instanceID:'epoch',state:'recovering'});
 expect(await owner.isRecoveryDispatchPending(f.record(),{itemHash:scope.payloadHash})).toBe(true);
 expect(await owner.isRecoveryDispatchPending(f.record(),{itemHash:'0'.repeat(64)})).toBe(false);
 // A background command's notice that waits beside it is no second input; another prompt is.
 waiting(f,'msg_waiting','synthetic',notice,9);
 expect(await owner.isRecoveryDispatchPending(f.record(),{itemHash:scope.payloadHash})).toBe(true);
 waiting(f,'msg_other','user',{text:'another prompt'},10);
 expect(await owner.isRecoveryDispatchPending(f.record(),{itemHash:scope.payloadHash})).toBe(false);
 f.db.exec("DELETE FROM session_inbox WHERE id IN ('msg_waiting','msg_other')");
 f.db.prepare('UPDATE session_inbox SET payload=? WHERE id=?').run(JSON.stringify({text:'changed'}),f.messageID);
 expect(await owner.isRecoveryDispatchPending(f.record(),{itemHash:scope.payloadHash})).toBe(false);
 f.db.prepare('UPDATE session_inbox SET payload=? WHERE id=?').run(JSON.stringify({text:'retained input'}),f.messageID);f.setRecord(old);
 const entered=Promise.withResolvers(),gate=Promise.withResolvers(),adopt=f.primaryRuntime.adoptRecoveredInput;
 f.primaryRuntime.adoptRecoveredInput=async input=>{const record=await adopt(input);entered.resolve();await gate.promise;return record;};
 const action=owner.action(f.sessionID,'resume-input',scope,{owner:'fresh'});await entered.promise;
 expect(await owner.isRecoveryDispatchPending(f.record())).toBe(true);expect(f.calls()).toBe(0);
 gate.resolve();await action;expect(f.calls()).toBe(1);
 const adopted=f.record();
 for(const change of [{owner:'foreign'},{tools:{read:false}},{cancellationGeneration:2},{recoveryExecution:{...execution,modelID:'foreign'}}]){
  f.setRecord({...adopted,...change});expect(await owner.isRecoveryDispatchPending(f.record())).toBe(false);
 }
 f.setRecord(adopted);
 f.db.prepare('UPDATE session_v2 SET model=? WHERE id=?').run(JSON.stringify({providerID:execution.providerID,id:'changed',variant:'default'}),f.sessionID);
 expect(await owner.isRecoveryDispatchPending(f.record())).toBe(false);
 f.db.prepare('UPDATE session_v2 SET model=? WHERE id=?').run(JSON.stringify({providerID:execution.providerID,id:execution.modelID,variant:'default'}),f.sessionID);
 f.db.prepare('DELETE FROM session_inbox WHERE id=?').run(f.messageID);f.message(f.messageID,'user',2,{text:'retained input'});
 expect(await owner.isRecoveryDispatchPending(f.record())).toBe(true);
 f.message('msg_idle','idle',3,{outcome:'failed'});expect(await owner.isRecoveryDispatchPending(f.record())).toBe(false);
 f.setRecord({...f.record(),cancellationGeneration:2});expect(await owner.isRecoveryDispatchPending(f.record())).toBe(false);
 const replacement=f.owner();await replacement.install('replacement');expect(await replacement.isRecoveryDispatchPending(f.record(),{itemHash:scope.payloadHash})).toBe(false);
});
 test('failed adoption removes its preinstalled grant and a changed queued payload cannot retain status',async()=>{
 const f=await fixture(),owner=f.owner();await owner.install('epoch');const scope=f.scope(await owner.snapshot(f.sessionID));
 f.primaryRuntime.adoptRecoveredInput=async()=>{throw new Error('write_failed');};
 await expect(owner.action(f.sessionID,'resume-input',scope,{owner:null})).rejects.toThrow('write_failed');
 expect((await owner.snapshot(f.sessionID)).state).toBe('paused');expect(f.calls()).toBe(0);
});

test.each(['queued','promoted'])('authorized deletion disposes %s recovered input while execution stays fenced',async location=>{
 const f=await fixture();
 if(location==='promoted'){f.db.prepare('DELETE FROM session_inbox').run();f.message(f.messageID,'user',1,{text:'retained input'});}
 const recovered=f.owner();await recovered.install('epoch');
 const {createNativeSessionRemoval}=await import('./native-session-removal.js');
 const runtime=ledgers.create({directory:path.join(f.root,'ledger')});
 let allowed=true,exists=true;
 const owner=createNativeAdmissionOwner({directory:f.root,ownerID:'bundle',runtime,
  getSession:async()=>({id:f.sessionID,parentID:null,directory:f.root}),withSessionLock:async(_id,action)=>action(),
  authorizeOperation:async()=>{throw Error('unscoped');},
  captureWebAuthorization:async()=>async()=>{if(!allowed)throw Object.assign(Error('revoked'),{code:'revoked'});},
  assertRecoveredInputOperation:(request,entry)=>recovered.assertOperation(request,entry)});
 const authorize=(operation,sessionID,permit,input)=>owner.handleRpc('native.admission.authorize',{operation,sessionID,existingPermit:permit,...input?{input}:{}});
 const removal=createNativeSessionRemoval({runtime,admissionOwner:owner,ownerID:'bundle',
  cancelManaged:async input=>({[input.phase==='fence'?'fenced':'settled']:true,sessions:input.sessions}),
  cancelAndWait:async input=>({terminated:true,sessions:input.sessions}),
  inspectRemovalOwned:async({sessionID,permit})=>{await authorize('removal.inspect',sessionID,permit);return {
   members:exists?[{id:sessionID,parentID:null,directory:f.root}]:[],states:[{sessionID,exists,active:false,claimed:false,pendingIDs:[],inboxIDs:exists?[f.messageID]:[]}]};},
  removeLeafOwned:async({sessionID,permit,intentID})=>{
   await authorize('removal.delete',sessionID,permit,{intentID});
   await expect(authorize('execution.wake',sessionID,permit)).rejects.toMatchObject({code:'native_recovered_input_fenced'});
   f.db.prepare('DELETE FROM session_inbox WHERE session_id=?').run(sessionID);
   f.db.prepare('DELETE FROM session_message WHERE session_id=?').run(sessionID);
   f.db.prepare('DELETE FROM session_v2 WHERE id=?').run(sessionID);exists=false;return {removed:true,sessionID};}});
 const remove=()=>owner.withWebOperation({operation:'sessions.remove',method:'DELETE',path:`/api/session/${f.sessionID}`,directory:f.root},()=>removal.remove({sessionID:f.sessionID,directory:f.root}));
 try{
  allowed=false;await expect(remove()).rejects.toMatchObject({code:'revoked'});expect(exists).toBe(true);
  allowed=true;await expect(remove()).resolves.toBe(true);
  expect(f.db.prepare('SELECT count(*) AS count FROM session_inbox').get().count).toBe(0);
  expect(f.calls()).toBe(0);expect(await runtime.nativeRemovals({directory:f.root})).toEqual([]);
 }finally{owner.dispose();}
});


test('recovery reads retained compaction fields while rejecting unrecognized stored fields',async()=>{
 const f=await fixture();
 const data={status:'completed',reason:'auto',summary:'Retained summary',recent:'Retained recent text'};
 f.message('msg_compact','compaction',1,data);
 expect(()=>readRecoveredNativeInputs(f.sql)).not.toThrow();
 f.db.prepare('UPDATE session_message SET data=? WHERE id=?').run(JSON.stringify({time:{created:100},...data,unrecognized:true}),'msg_compact');
 expect(()=>readRecoveredNativeInputs(f.sql)).toThrow();
});

test('verified terminal managed completion hands off only its promoted input and permits fresh same-child work without replay',async()=>{
 const f=await fixture(),rootSessionId='ses_managed_parent';
 f.db.prepare('INSERT INTO session_v2 VALUES(?,?,?,?,?,?,?,?)').run(rootSessionId,f.root,null,'build',JSON.stringify({providerID:'devryan-smoke',id:'smoke-write'}),'[]',null,null);
 f.db.prepare('UPDATE session_v2 SET parent_id=? WHERE id=?').run(rootSessionId,f.sessionID);
 f.db.prepare('DELETE FROM session_inbox').run();f.message(f.messageID,'user',1,{text:'retained input'});
 const proof={taskId:'dvr_task_terminal',leaseToken:'lease_terminal',rootSessionId,directory:f.root,sessionID:f.sessionID,
  providerId:'devryan-smoke',modelId:'smoke-write',agent:'build',variant:null,messageID:f.messageID,jobID:'dvr_job_terminal',notificationID:'msg_terminal_notice',envelopeID:'dvr_result_terminal'};
 let done=[];
 const recovered=f.owner({readManagedJobDispositions:async()=>done});await recovered.install('first-controller');
 expect((await recovered.snapshot(f.sessionID)).inputs[0].messageID).toBe(f.messageID);
 let task={owner:'devryan',taskId:proof.taskId,leaseToken:proof.leaseToken,rootSessionId,directory:f.root,childSessionId:f.sessionID,
  providerId:proof.providerId,modelId:proof.modelId,agent:proof.agent,variant:null,status:'interrupted',dispatchCallId:'call_parent'};
 let currentIdentity={jobID:proof.jobID,messageID:proof.messageID,notificationID:proof.notificationID};
 let terminal=true;
 const native=createNativeAdmissionOwner({directory:f.root,ownerID:'fixture',getSession:async id=>{const row=f.db.prepare('SELECT * FROM session_v2 WHERE id=?').get(id);return row&&{id:row.id,directory:row.directory,parentID:row.parent_id};},
  runtime:{registerNativeSession:async()=>{},nativeAdmissionState:async()=>({revision:1,held:false,reverting:false}),
   capturedSessionState:async()=>({captured:true,pending:false,generation:1}),leaseForCall:async()=>({directory:f.root,generation:1,executionKind:'control',preparation:'none',state:'published',scope:{sessionID:rootSessionId,callID:'call_parent'}})},
  authorizeOperation:async()=>{throw Error('unowned');},verifyManagedTaskDispatch:async()=>({...task,status:terminal?'interrupted':'running'}),
  verifyNativeJobSegment:async input=>{
   if(input.phase==='acknowledge'&&(!terminal||input.envelopeID!==proof.envelopeID)||input.phase!=='acknowledge'&&terminal)throw Error('exact terminal grant required');
   return {task:{...task,status:terminal?'interrupted':'running'},segment:currentIdentity,envelopeID:proof.envelopeID};},
  assertRecoveredInputOperation:(request,entry)=>recovered.assertOperation(request,entry),
  retireManagedJobInput:(input,recheck)=>recovered.retireManagedCompletion(input,recheck)});
 try{
  const request={operation:'job.managed.acknowledge',sessionID:f.sessionID,input:proof};
  expect(()=>recovered.assertOperation(request,{managedJob:{phase:'acknowledge'},request,permit:{sessionID:f.sessionID}})).toThrow('native_recovered_input_fenced');
  await expect(native.withManagedJobOperation('acknowledge',{...proof,envelopeID:'dvr_result_foreign'},async()=>{})).rejects.toThrow('exact terminal grant required');
  await native.withManagedJobOperation('acknowledge',proof,async permit=>{
   expect(await native.handleRpc('native.admission.authorize',{...request,existingPermit:permit})).toEqual(permit);
   await expect(native.handleRpc('native.admission.authorize',{operation:'execution.resume',sessionID:f.sessionID,existingPermit:permit})).rejects.toThrow();
  });
  expect(await recovered.snapshot(f.sessionID)).toBeUndefined();
  expect(f.db.prepare('SELECT id FROM session_message WHERE id=?').get(f.messageID)?.id).toBe(f.messageID);
  terminal=false;task={...task,taskId:'dvr_task_followup',leaseToken:'lease_followup'};
  currentIdentity={jobID:'dvr_job_followup',messageID:'msg_followup',notificationID:'msg_followup_notice'};
  const {envelopeID:_envelopeID,...original}=proof,fresh={...original,taskId:task.taskId,leaseToken:task.leaseToken,...currentIdentity};
  await native.withManagedJobOperation('prepare',fresh,async permit=>expect(await native.handleRpc('native.admission.authorize',{
   operation:'job.managed.prepare',sessionID:f.sessionID,input:fresh,existingPermit:permit})).toEqual(permit));
  // Durable scheduler completion is the startup handoff proof; no native history is rewritten.
  done=[proof];const replacement=f.owner({readManagedJobDispositions:async()=>done});await replacement.install('second-controller');
  expect(await replacement.snapshot(f.sessionID)).toBeUndefined();expect(replacement.assertOperation({operation:'store.claim',sessionID:f.sessionID})).toBeUndefined();
  expect(f.calls()).toBe(0);
  f.add('msg_unrelated');await replacement.install('third-controller');
  expect((await replacement.snapshot(f.sessionID)).inputs.map(input=>input.messageID)).toEqual(['msg_unrelated']);
  expect(()=>replacement.assertOperation({operation:'store.claim',sessionID:f.sessionID})).toThrow('native_recovered_input_fenced');
  const unproven=f.owner();await unproven.install('unproven-controller');expect(()=>unproven.assertOperation({operation:'store.claim',sessionID:f.sessionID})).toThrow('native_recovered_input_fenced');
 }finally{native.dispose();}
});

test('terminal managed queued cleanup requires the constructor proof and exact original cancellation witness',async()=>{
 const f=await fixture(),rootSessionId='ses_managed_parent';f.db.prepare('UPDATE session_v2 SET parent_id=? WHERE id=?').run(rootSessionId,f.sessionID);
 const owner=f.owner();await owner.install('controller');
 const input={taskId:'dvr_task_terminal',leaseToken:'lease_terminal',rootSessionId,directory:f.root,sessionID:f.sessionID,
  providerId:'devryan-smoke',modelId:'smoke-write',agent:'build',variant:null,messageID:f.messageID,jobID:'dvr_job_terminal',notificationID:'msg_terminal_notice',envelopeID:'dvr_result_terminal'};
 const request={operation:'job.managed.acknowledge',sessionID:f.sessionID,input};
 const grant={request,managedJob:{phase:'acknowledge'},permit:{sessionID:f.sessionID},[NATIVE_MANAGED_JOB_COMPLETION]:input,reauthorize:async()=>{}};
 const queued=readRecoveredNativeInputs(f.sql)[0],pending=[{id:f.messageID,sessionID:f.sessionID,payloadHash:queued.payloadHash,enqueuedSeq:queued.enqueuedSeq}];
 expect(owner.assertOperation(request,grant)).toBeUndefined();
 await expect(owner.beforePublish({events:[{type:'session.inbox.delivered',data:{sessionID:f.sessionID,inboxID:f.messageID}}],pending,grant})).rejects.toThrow('native_recovered_input_fenced');
 await expect(owner.beforePublish({events:[{type:'session.inbox.cancelled',data:{sessionID:f.sessionID,inboxID:f.messageID}}],pending:[{...pending[0],payloadHash:'0'.repeat(64)}],grant})).rejects.toThrow('recovery_revision_conflict');
 await expect(owner.beforePublish({events:[{type:'session.inbox.cancelled',data:{sessionID:f.sessionID,inboxID:f.messageID}}],pending,grant})).resolves.toEqual([{sessionID:f.sessionID,inboxID:f.messageID}]);
 await expect(owner.retireManagedCompletion(input,async()=>{})).rejects.toThrow('native_managed_job_input_pending');
 f.db.prepare('DELETE FROM session_inbox WHERE id=?').run(f.messageID);
 await owner.retireManagedCompletion(input,async()=>{});expect(await owner.snapshot(f.sessionID)).toBeUndefined();
});

// A session of its own beside the fixture's one: rows as OpenCode stores them.
const extraSession=f=>{
 const session=(id,fields={})=>f.db.prepare('INSERT INTO session_v2 VALUES(?,?,?,?,?,?,?,?)').run(id,f.root,null,'build',JSON.stringify({providerID:'devryan-smoke',id:'smoke-write',variant:'default'}),'[]',null,fields.archived??null);
 const queue=(sessionID,id,seq,payload={text:id},type='user')=>f.db.prepare('INSERT INTO session_inbox VALUES(?,?,?,?,?,?,?)').run(id,sessionID,type,JSON.stringify(payload),'queue',seq,100);
 const say=(sessionID,id,seq,type,content)=>f.db.prepare('INSERT INTO session_message VALUES(?,?,?,?,?)').run(id,sessionID,type,seq,JSON.stringify({time:{created:100},...content}));
 // Just over a limit, each written by one statement: 17 replies of 1 MiB, or 10,001 short ones.
 const rows=(sessionID,count,text)=>f.db.prepare(`WITH RECURSIVE n(at) AS (SELECT 0 UNION ALL SELECT at+1 FROM n WHERE at<?)
  INSERT INTO session_message SELECT ?||at,?,'assistant',at-20000,json_set(?,'$.content[0].text',${text}) FROM n`).run(count-1,`msg_long${sessionID.slice(4)}`,sessionID,
  JSON.stringify({time:{created:100,completed:101},agent:'build',model:{providerID:'devryan-smoke',id:'smoke-write'},content:[{type:'text',text:''}],finish:'stop'}));
 const long=sessionID=>rows(sessionID,17,"replace(hex(zeroblob(524288)),'0','x')"),many=sessionID=>rows(sessionID,10_001,"'said'");
 return {session,queue,say,long,many};
};
test('what is wrong in one session blocks that session, and every other one works',async()=>{
 const f=await fixture(),x=extraSession(f);f.db.exec('BEGIN');
 x.session('ses_long');x.many('ses_long');x.queue('ses_long','msg_waits',50,{text:'after a long talk'});
 x.session('ses_cut');x.many('ses_cut');x.say('ses_cut','msg_asked',60,'user',{text:'and then?'});x.say('ses_cut','msg_halfway',61,'assistant',{agent:'build',model:{providerID:'devryan-smoke',id:'smoke-write'},content:[]});
 x.session('ses_image');x.queue('ses_image','msg_image',1,{text:'see this',files:[{data:'A'.repeat(4*1024*1024),mime:'image/png',name:'shot.png',source:{type:'inline'}}]});
 x.session('ses_many');for(let at=0;at<130;at++)x.queue('ses_many',`msg_many${at}`,at);
 x.session('ses_damaged');x.queue('ses_damaged','msg_damaged',1,{text:7});
 x.session('ses_notice');x.long('ses_notice');x.queue('ses_notice','msg_notice',50,{text:'Command completed',metadata:{source:'shell'}},'synthetic');f.db.exec('COMMIT');
 const owner=f.owner(),held=await owner.install('epoch');
 expect([...held].sort()).toEqual(['ses_cut','ses_damaged','ses_image','ses_long','ses_many','ses_notice',f.sessionID].sort());
 const reasons=async id=>(await owner.snapshot(id))?.inputs.map(input=>[input.messageID,input.location,input.reason,input.canResume,input.canDiscard]);
 expect(await reasons('ses_long')).toEqual([['msg_waits','queued','session_too_large',false,true]]);
 expect(await reasons('ses_cut')).toEqual([['msg_asked','promoted','session_too_large',false,false]]);
 expect(await reasons('ses_image')).toEqual([['msg_image','queued','input_too_large',false,true]]);
 expect((await reasons('ses_many')).length).toBe(130);expect((await reasons('ses_many'))[129]).toEqual(['msg_many129','queued','too_many_inputs',false,true]);
 expect(await reasons('ses_damaged')).toEqual([['msg_damaged','queued','damaged_input',false,false]]);
 // The healthy one can still run; a notice holds nothing, however long the talk is.
 expect((await owner.snapshot(f.sessionID)).inputs[0]).toMatchObject({canResume:true,reason:null});
 expect(owner.has('ses_notice')).toBe(false);expect(()=>owner.assertOperation({operation:'session.prompt',sessionID:'ses_notice'})).not.toThrow();
 for(const id of ['ses_long','ses_cut','ses_image','ses_many','ses_damaged']){
  expect(()=>owner.assertOperation({operation:'session.prompt',sessionID:id})).toThrow('native_recovered_input_fenced');
  expect(()=>owner.assertOperation({operation:'execution.wake',sessionID:id})).toThrow('native_recovered_input_fenced');
  await expect(owner.automatic({sessionID:id,messageID:'msg_auto',expectedItem:{}},null,async()=>{},async()=>{throw Error('ran');})).rejects.toMatchObject({code:'native_recovered_input_fenced'});
  const {revision,inputs:[input]}=await owner.snapshot(id);
  await expect(owner.action(id,'resume-input',{revision,messageID:input.messageID,payloadHash:input.payloadHash},{owner:null})).rejects.toMatchObject({code:'native_recovered_input_unsupported'});
 }
 // The person can read the large prompt, and the start accepts every one of these rows.
 const image=await owner.snapshot('ses_image');expect(image.inputs[0]).toMatchObject({preview:'see this',attachmentCount:1});
 expect((await owner.details('ses_image',{revision:image.revision,messageID:'msg_image',payloadHash:image.inputs[0].payloadHash}))).toMatchObject({text:'see this',files:[{name:'shot.png'}]});
 const proofs=await verifyBundleRecoveredInputs(f.sql,f.root);expect(proofs.length).toBe(135);expect(()=>assertBundlePendingInput(f.sql,proofs)).not.toThrow();
 // A discard frees the session, also when nobody read its transcript.
 for(const [id,messageID] of [['ses_long','msg_waits'],['ses_image','msg_image']]){
  f.db.prepare("DELETE FROM event").run();const snapshot=await owner.snapshot(id),input=snapshot.inputs[0];
  await owner.action(id,'discard-input',{revision:snapshot.revision,messageID,payloadHash:input.payloadHash},{owner:null});
  expect(owner.has(id)).toBe(false);expect(()=>owner.assertOperation({operation:'session.prompt',sessionID:id})).not.toThrow();
  expect(verifiedNativeUserCancellations(f.sql)).toMatchObject([{id:messageID,sessionID:id}]);
 }
});

test('more retained sessions than the controller takes are fenced, not refused, and those with something to discard come first',async()=>{
 const f=await fixture(),x=extraSession(f);
 f.db.exec('BEGIN');for(let at=0;at<150;at++){const id=`ses_a${String(at).padStart(3,'0')}`;x.session(id);if(at<20)x.say(id,`msg_said${at}`,1,'user',{text:'said'});else x.queue(id,`msg_queued${at}`,1);}f.db.exec('COMMIT');
 const owner=f.owner(),held=await owner.install('epoch');expect(held.length).toBe(128);
 expect(held.every(id=>id===f.sessionID||Number(id.slice(5))>=20)).toBe(true);
 const rest=[f.sessionID,...Array.from({length:150},(_,at)=>`ses_a${String(at).padStart(3,'0')}`)].filter(id=>!held.includes(id));expect(rest.length).toBe(23);
 for(const id of rest){
  expect((await owner.snapshot(id)).inputs[0]).toMatchObject({canResume:false,canDiscard:false,reason:'too_many_sessions'});
  expect(()=>owner.assertOperation({operation:'session.prompt',sessionID:id})).toThrow('native_recovered_input_fenced');
 }
 expect((await verifyBundleRecoveredInputs(f.sql,f.root)).length).toBe(131);
});

test('a missing session row and an unfinished migration still refuse the start',async()=>{
 const f=await fixture(),x=extraSession(f);x.queue('ses_nowhere','msg_nowhere',1);
 await expect(f.owner().install('epoch')).rejects.toMatchObject({code:'native_recovered_input_invalid'});
 f.db.prepare("DELETE FROM session_inbox WHERE id='msg_nowhere'").run();f.db.prepare("INSERT INTO session_pending VALUES('msg_old')").run();
 await expect(f.owner().install('epoch')).rejects.toMatchObject({code:'migration_pending_input_unsupported'});
});
