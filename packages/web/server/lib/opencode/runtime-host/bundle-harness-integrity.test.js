import {afterEach,expect,test} from 'vitest';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import {git} from '../../../../../harness-runtime/lib/session-changes-git.js';
import {openChangeStore,changeKey} from '../../../../../harness-runtime/lib/session-changes-store.js';
import {BUNDLE_REFERENCE_FIELDS,PER_FILE_RECORD,inspectBundleHarness} from './bundle-harness-integrity.js';
import { ledgerHosts } from '../../../../../harness-runtime/test/ledger-hosts.js';
import {sha256} from './bundle-migration-inventory.js';
import {createNativeProjectLocations} from './native-project-locations.js';
import {recoverAbandonedControlLeases} from './native-bundle-lease-recovery.js';
import {AGED_PROFILE_DEAD_OWNER_ID,AGED_PROFILE_SCENARIOS,AGED_PROFILE_SOURCE_BUNDLE_ID,agedFindingRows,agedNativeIdentity,recoverAgedCursorIntents,writeAgedProfile} from '../../../../../../scripts/opencode-v2-native/aged-profile-fixture.mjs';
import {initGitRepository} from '../../../../../../scripts/test-git-template.mjs';
import {MANAGED_NATIVE_JOB_PROOF_DIRECTORY,MANAGED_NATIVE_JOB_TOMBSTONE_PROMPT,compactManagedOrchestrationState,createManagedTaskRecord,
  createManagedTaskResultEnvelope,decodeLedgerSnapshot,decodeManagedNativeJobProofShard,encodeManagedNativeJobProofShard,managedNativeJobProofShard} from '@devryan/orchestration-runtime';

// The product's ledger: the session mutation host and its devryan-ledger process, closed after each test.
const ledgers = ledgerHosts();

const roots=[];
afterEach(async()=>{await ledgers.close();await Promise.all(roots.splice(0).map(root=>fs.rm(root,{recursive:true,force:true})));});
async function fixture({state='committed',acked=false,stage=true}={}) {
  const root=await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(),'bundle-removal-')));roots.push(root);
  const directory=path.join(root,'project'), web=path.join(root,'web');
  const storage=path.join(web,'harness','session-mutations',changeKey(directory)), gitDirectory=path.join(storage,'git');
  await fs.mkdir(storage,{recursive:true});await git(storage,['init','--bare','--quiet',gitDirectory]);
  const db=await openChangeStore(storage,gitDirectory),id='10000000-0000-4000-8000-000000000001';
  const member={id:'ses_removed',parentID:null,directory,generation:0};
  const intent={id,directory,rootSessionID:member.id,ownerID:'candidate',state,members:[member],removed:acked?[member.id]:[],
    dispositions:stage?[{sessionID:member.id,inboxIDs:['msg_disposed'],pendingIDs:[]}]:[]};
  const session={...member,pending:null,nativeAdmission:{revision:1,holds:[{id:'hold',ownerID:`native-removal:${id}`,removalID:id}],continuations:[]},
    ...(acked?{nativeRemoved:id}:{})};
  db.set('meta.json',{version:1,directory,sequence:1});
  db.set(`sessions/${changeKey(member.id)}.json`,session);
  db.set(`native-removals/${changeKey(id)}.json`,intent);
  db.set('operations/history.json',{scope:{sessionID:member.id,messageID:'msg_removed_history'}});
  await db.commit();
  return {web,db,intent,session,member,verify:options=>inspectBundleHarness(web,{sessionIDs:[],messageIDs:[],...options}),
    save:async()=>{db.set(`sessions/${changeKey(member.id)}.json`,session);db.set(`native-removals/${changeKey(id)}.json`,intent);await db.commit();}};
}
test('clone preserves the exact registered external project without changing its immutable baseline map',async()=>{
  const f=await fixture(), baseline=path.join(path.dirname(f.web),'original-empty-workspace');
  await fs.mkdir(baseline);await fs.mkdir(f.member.directory);
  const projectMap=[{sourceDirectory:baseline,targetDirectory:baseline,mode:'identity'}];
  const context={kind:'task',sessionID:f.member.id,directory:f.member.directory,model:'saved/model'};
  const contextRoot=path.join(f.web,'harness','context');await fs.mkdir(contextRoot,{recursive:true});
  const contextFile=path.join(contextRoot,`task_${sha256(`${f.member.id}:${f.member.directory}`)}.json`);
  await fs.writeFile(contextFile,JSON.stringify(context));
  await fs.writeFile(path.join(f.web,'settings.json'),JSON.stringify({projects:[{id:'external-qa-project',path:f.member.directory}]}));
  const before=await f.verify();
  const relocated=await f.verify({relocate:true,projectMap});
  expect(relocated.sessionReferences).toEqual(before.sessionReferences);
  expect(relocated.messageReferences).toEqual(before.messageReferences);
  expect(await f.db.get('meta.json')).toMatchObject({directory:f.member.directory});
  expect(JSON.parse(await fs.readFile(contextFile,'utf8'))).toEqual(context);
  expect(projectMap).toEqual([{sourceDirectory:baseline,targetDirectory:baseline,mode:'identity'}]);
});

test('native stream history retains every objective and predecessor reference through migration inspection',async()=>{
 const f=await fixture({state:'completed',acked:true});
 const directory=path.join(f.web,'harness','provider-stream');await fs.mkdir(directory,{recursive:true});
 const ids=['msg_objective','msg_source','msg_previous','msg_synthetic','msg_successor'];
 await fs.writeFile(path.join(directory,'history.json'),JSON.stringify({sessionID:'ses_live',directory:f.member.directory,
  objectiveID:ids[0],receipts:[{anchorID:ids[0],objectiveID:ids[0],sourceUserMessageID:ids[1],previousStepID:ids[2],
   userMessageID:ids[3],assistantMessageID:ids[4]}]}));
 await expect(f.verify({sessionIDs:['ses_live'],messageIDs:ids})).resolves.toBeDefined();
 for(const missing of ids) await expect(f.verify({sessionIDs:['ses_live'],messageIDs:ids.filter(id=>id!==missing)}))
  .rejects.toMatchObject({code:'bundle_message_reference_lost'});
});
test('cold resume and clone preserve a removed registered project history without granting its executable location',async()=>{
  const f=await fixture(),baseline=path.join(path.dirname(f.web),'baseline');
  await fs.mkdir(baseline);await fs.mkdir(f.member.directory);
  const projectMap=[{sourceDirectory:baseline,targetDirectory:baseline,mode:'identity'}],projects=[{path:f.member.directory}];
  await fs.writeFile(path.join(f.web,'settings.json'),JSON.stringify({projects}));
  const context={kind:'task',sessionID:f.member.id,directory:f.member.directory},contextRoot=path.join(f.web,'harness','context');
  await fs.mkdir(contextRoot,{recursive:true});const contextFile=path.join(contextRoot,`task_${sha256(`${f.member.id}:${f.member.directory}`)}.json`);
  await fs.writeFile(contextFile,JSON.stringify(context));
  const before=await f.verify();await f.verify({relocate:true,projectMap});
  await fs.rm(f.member.directory,{recursive:true});
  const preservedRefs={checkpointID:'checkpoint',refs:before.refs};
  expect((await f.verify({projectMap,preservedRefs})).sessionReferences).toEqual(before.sessionReferences);
  await f.verify({relocate:true,projectMap,preservedRefs});
  expect(await f.db.get('meta.json')).toMatchObject({directory:f.member.directory});
  expect(JSON.parse(await fs.readFile(contextFile,'utf8'))).toEqual(context);
  const launch={webDataDirectory:f.web,webConfigDirectory:f.web,opencodeConfigDirectory:f.web,global:{tmp:f.web,home:f.web}};
  const locations=createNativeProjectLocations({baseLocations:[{directory:baseline,readRoots:[baseline],protectedRoots:[f.web]}],launch,getRegisteredProjects:async()=>projects});
  expect((await locations()).map(row=>row.directory)).toEqual([baseline]);
  await fs.writeFile(path.join(f.web,'settings.json'),JSON.stringify({projects:[]}));
  await expect(f.verify({projectMap,preservedRefs})).rejects.toMatchObject({code:'bundle_harness_directory_unmapped'});
  await fs.writeFile(path.join(f.web,'settings.json'),JSON.stringify({projects}));await fs.symlink(baseline,f.member.directory);
  await expect(f.verify({projectMap,preservedRefs})).rejects.toMatchObject({code:'bundle_harness_registered_project_invalid'});
});
test('a profile with 200 registered projects is verified',async()=>{
  const f=await fixture(),root=path.dirname(f.web),baseline=path.join(root,'baseline');await fs.mkdir(baseline);
  const projects=[{path:f.member.directory},...Array.from({length:199},(_,index)=>({path:path.join(root,`project-${index}`)}))];
  await fs.writeFile(path.join(f.web,'settings.json'),JSON.stringify({projects}));
  await expect(f.verify({projectMap:[{sourceDirectory:baseline,targetDirectory:baseline,mode:'identity'}]})).resolves.toBeDefined();
});
test.each(['sibling','parent','protected','symlink'])('registered project identity cannot authorize an unmapped %s scope',async kind=>{
  const f=await fixture(),root=path.dirname(f.web),baseline=path.join(root,'baseline');await fs.mkdir(baseline);
  let registered=f.member.directory;
  if(kind==='sibling'){registered=registered+'-sibling';await fs.mkdir(registered);}
  if(kind==='parent')registered=root;
  if(kind==='protected')registered=f.web;
  if(kind==='symlink'){registered=registered+'-alias';await fs.symlink(f.member.directory,registered);}
  await fs.writeFile(path.join(f.web,'settings.json'),JSON.stringify({projects:[{path:registered}]}));
  await expect(f.verify({relocate:true,projectMap:[{sourceDirectory:baseline,targetDirectory:baseline,mode:'identity'}]}))
    .rejects.toMatchObject({code:kind==='protected'||kind==='symlink'?'bundle_harness_registered_project_invalid':'bundle_harness_directory_unmapped'});
});
test.each([{state:'committed',acked:false},{state:'committed',acked:true},{state:'completed',acked:true}])(
  'resume accepts exact durable $state removal with ACK=$acked',async options=>{
    const f=await fixture(options);
    expect((await f.verify()).sessionReferences).toEqual(['ses_removed']);
    expect((await f.verify()).messageReferences).toEqual(['msg_removed_history']);
  });
test.each([{state:'preparing',acked:false},{state:'committed',acked:false,stage:false}])(
  'missing native session remains corruption before committed staged disposal: $state/$stage',async options=>{
    const f=await fixture(options);await expect(f.verify()).rejects.toMatchObject({code:'bundle_session_reference_lost'});
  });
test.each(['tombstone-without-ack','ack-without-tombstone','wrong-hold','wrong-generation','missing-member','completed-without-ack'])(
  'inconsistent removal proof refuses: %s',async defect=>{
    const f=await fixture({acked:true});
    if(defect==='tombstone-without-ack')f.intent.removed=[];
    if(defect==='ack-without-tombstone')delete f.session.nativeRemoved;
    if(defect==='wrong-hold')f.session.nativeAdmission.holds[0].ownerID='other';
    if(defect==='wrong-generation')f.session.generation++;
    if(defect==='missing-member')f.intent.members=[];
    if(defect==='completed-without-ack'){f.intent.state='completed';f.intent.removed=[];delete f.session.nativeRemoved;}
    // A completed removal that no longer proves its session is reported, and the session it cannot excuse is lost.
    await f.save();await expect(f.verify()).rejects.toMatchObject({code:defect==='completed-without-ack'?'bundle_session_reference_lost':'bundle_native_removal_invalid'});
  });
test('a removed child session without a recorded directory is valid; a foreign directory is not',async()=>{
  const f=await fixture({acked:true});delete f.session.directory;await f.save();
  expect((await f.verify()).sessionReferences).toEqual(['ses_removed']);
  f.session.directory='/elsewhere';await f.save();await expect(f.verify()).rejects.toMatchObject({code:'bundle_native_removal_invalid'});
});
test.each([{messageID:'msg_gone_assistant'},{sessionID:'ses_gone',messageID:'msg_gone_assistant'}])(
  'a cancelled-call marker whose message or session is gone is reported, not refused: %o',async marker=>{
    const f=await fixture({acked:true});f.db.set('cancelled-calls/marker.json',marker);await f.db.commit();
    const result=await f.verify();
    expect(result.findings.map(row=>[row.code,row.key])).toEqual([
      ...marker.sessionID?[['bundle_session_reference_lost','cancelled-calls/marker.json']]:[],
      ['bundle_message_reference_lost','cancelled-calls/marker.json']]);
    expect(result.messageReferences).toEqual(['msg_removed_history']);
    // The same lost message on a record that is not a marker still refuses.
    f.db.set('operations/other.json',{messageID:'msg_gone_assistant'});await f.db.commit();
    await expect(f.verify()).rejects.toMatchObject({code:'bundle_message_reference_lost'});
  });
test('a finished task whose child session was removed is history, a lost reference is reported, an unfinished one still refuses',async()=>{
  const f=await fixture({acked:true}), ledger=path.join(f.web,'orchestration','ledger.json');
  const save=tasks=>fs.mkdir(path.dirname(ledger),{recursive:true}).then(()=>fs.writeFile(ledger,JSON.stringify({tasks})));
  // Cursor child results name `<user>_assistant` messages that only the removed child session held.
  const task={taskId:'dvr_task_1',status:'completed',childSessionId:'ses_removed',rootSessionId:'ses_removed',
    canonicalRefs:[{id:'msg_child_assistant',type:'message'},{id:'call-1',messageId:'msg_child_assistant',type:'tool'}]};
  await save([task]);
  expect((await f.verify()).findings).toEqual([]);
  await save([{...task,childSessionId:'ses_gone'}]);
  expect((await f.verify()).findings.map(row=>[row.code,row.ledger,row.key])).toEqual([
    ['bundle_session_reference_lost','orchestratio','tasks/dvr_task_1'],['bundle_message_reference_lost','orchestratio','tasks/dvr_task_1']]);
  await save([{...task,status:'queued',childSessionId:'ses_gone'}]);
  await expect(f.verify()).rejects.toMatchObject({code:'bundle_session_reference_lost'});
  await save([{...task,status:'queued'}]);
  expect((await f.verify()).findings).toEqual([]);
});
test('ACKed tombstone cannot authorize a native session that still exists',async()=>{
  const f=await fixture({acked:true});await expect(f.verify({sessionIDs:['ses_removed']})).rejects.toMatchObject({code:'bundle_native_removal_invalid'});
});
test('a valid removed member never exempts unrelated session or unscoped message references',async()=>{
  const f=await fixture();f.db.set('operations/unrelated.json',{scope:{sessionID:'ses_unknown'}});await f.db.commit();
  await expect(f.verify()).rejects.toMatchObject({code:'bundle_session_reference_lost'});
  f.db.remove('operations/unrelated.json');f.db.set('operations/unrelated-message.json',{messageID:'msg_unknown'});await f.db.commit();
  await expect(f.verify()).rejects.toMatchObject({code:'bundle_message_reference_lost'});
});
test('a shared missing message referenced by a live session still refuses',async()=>{
  const f=await fixture();f.db.set('operations/live.json',{scope:{sessionID:'ses_live',messageID:'msg_removed_history'}});await f.db.commit();
  await expect(f.verify({sessionIDs:['ses_live']})).rejects.toMatchObject({code:'bundle_message_reference_lost'});
});
test('staged message disposal cannot excuse a reference belonging to another live session',async()=>{
  const f=await fixture();f.db.set('operations/live.json',{scope:{sessionID:'ses_live',messageID:'msg_disposed'}});await f.db.commit();
  await expect(f.verify({sessionIDs:['ses_live']})).rejects.toMatchObject({code:'bundle_message_reference_lost'});
});
test('an absent parent with a still-present sealed child cannot be an owned leaf deletion',async()=>{
  const f=await fixture(), child={id:'ses_live_child',parentID:f.member.id,directory:f.member.directory,generation:0};
  f.intent.members.push(child);
  f.db.set(`sessions/${changeKey(child.id)}.json`,{...child,pending:null,nativeAdmission:structuredClone(f.session.nativeAdmission)});
  await f.save();
  await expect(f.verify({sessionIDs:[child.id]})).rejects.toMatchObject({code:'bundle_native_removal_invalid'});
});

test('queued shell notification uses only its exact immutable settled lease occurrence; discard has no cross-owner exception',async()=>{
 const f=await fixture(),directory=f.member.directory,sessionID='ses_shell',messageID='msg_notification',token='20000000-0000-4000-8000-000000000002';
 const storage=path.join(f.web,'harness','session-mutations',changeKey(directory)),viewDirectory=path.join(storage,'views',token,'worktree');
 await fs.mkdir(path.dirname(viewDirectory),{recursive:true});await fs.writeFile(path.join(path.dirname(viewDirectory),'termination.json'),JSON.stringify({terminated:true,confined:true,exitCode:0,cancelled:false}));
 const lease={token,directory,state:'published',executionKind:'process',generation:0,viewDirectory,scope:{sessionID,userMessageID:'msg_source',messageID:'msg_assistant',callID:'call_shell'},nativeShellJob:{jobID:'job_shell',command:'echo owned',notificationID:messageID,itemHash:'a'.repeat(64),itemDelivery:'steer'}};
 const leaseKey=`leases/${token}.json`;f.db.set(`sessions/${changeKey(sessionID)}.json`,{id:sessionID,directory,generation:0,pending:null});f.db.set(leaseKey,lease);await f.db.commit();
 const proof={id:messageID,sessionID,directory,itemProof:{type:'synthetic',delivery:'steer',hash:'a'.repeat(64)},inboxSha256:'b'.repeat(64),sessionSha256:'c'.repeat(64),sourceSha256:'d'.repeat(64)};
 const verify=proofs=>inspectBundleHarness(f.web,{sessionIDs:[sessionID],messageIDs:['msg_source','msg_assistant'],verifiedContinuations:proofs});
 await expect(verify([])).rejects.toMatchObject({code:'bundle_message_reference_lost'});await expect(verify([proof])).resolves.toBeDefined();
 for(const itemProof of [{...proof.itemProof,hash:'0'.repeat(64)},{...proof.itemProof,delivery:'queue'}])await expect(verify([{...proof,itemProof}])).rejects.toMatchObject({code:'bundle_message_reference_lost'});
 f.db.set(leaseKey,{...lease,generation:1});await f.db.commit();await expect(verify([proof])).rejects.toMatchObject({code:'bundle_message_reference_lost'});
 for(const changed of [{...lease,directory:undefined},{...lease,directory:path.join(directory,'foreign'),scope:{...lease.scope,directory}}]){
  f.db.set(leaseKey,changed);await f.db.commit();await expect(verify([proof])).rejects.toMatchObject({code:'bundle_message_reference_lost'});
 }
 f.db.set(leaseKey,{...lease,nativeShellJob:{...lease.nativeShellJob,deliveredID:'msg_foreign'}});await f.db.commit();await expect(verify([proof])).rejects.toMatchObject({code:'bundle_message_reference_lost'});
 f.db.set(leaseKey,{...lease,nativeShellJob:{...lease.nativeShellJob,deliveredID:messageID}});await f.db.commit();await expect(verify([proof])).resolves.toBeDefined();
 f.db.set(leaseKey,lease);await f.db.commit();await expect(inspectBundleHarness(f.web,{relocate:true,projectMap:[{sourceDirectory:directory,targetDirectory:directory}],sessionIDs:[sessionID],messageIDs:['msg_source','msg_assistant'],verifiedContinuations:[proof]})).rejects.toMatchObject({code:'bundle_message_reference_lost'});
 f.db.set(leaseKey,{...lease,extra:{notificationID:messageID}});await f.db.commit();await expect(verify([proof])).rejects.toMatchObject({code:'bundle_message_reference_lost'});
});

test('an unsettled lease or pending lease cleanup refuses as bundle_execution_unsettled',async()=>{
 const f=await fixture({state:'completed',acked:true}),token='30000000-0000-4000-8000-000000000003',key=`leases/${token}.json`;
 const lease={token,directory:f.member.directory,generation:0,preparation:'none',executionKind:'control',
  scope:{sessionID:'ses_control',userMessageID:'msg_user',messageID:'msg_assistant',callID:'call_control'}};
 const verify=()=>f.verify({sessionIDs:['ses_control'],messageIDs:['msg_user','msg_assistant']});
 for(const state of [{state:'preparing'},{state:'ready'},{state:'cancelled',cleanupPending:true},{state:'published',cleanupPending:true}]){
  f.db.set(key,{...lease,...state});await f.db.commit();await expect(verify()).rejects.toMatchObject({code:'bundle_execution_unsettled'});
 }
 f.db.set(key,{...lease,state:'cancelled',cleanupPending:false,cleaned:true});await f.db.commit();await expect(verify()).resolves.toBeDefined();
});

test('a ledger whose key listing exceeds 1 MiB inspects and relocates without buffering the listing',async()=>{
 const f=await fixture({state:'completed',acked:true});let names=0;
 const listingLimitBytes=32*1024,count=150,storeOptions={listingLimitBytes};
 for(let i=0;i<count;i++){const key=`files/${String(i).padStart(6,'0')}${'a'.repeat(250)}/x.json`;names+=key.length+1;f.db.set(key,{i});}
 await f.db.commit();expect(names).toBeGreaterThan(listingLimitBytes);
 expect((await f.verify({storeOptions})).sessionReferences).toEqual(['ses_removed']);
 const directory=f.member.directory,key=`files/${String(count-1).padStart(6,'0')}${'a'.repeat(250)}/x.json`;
 await f.verify({storeOptions,relocate:true,checkpointID:'checkpoint',projectMap:[{sourceDirectory:directory,targetDirectory:directory}]});
 const storage=path.join(f.web,'harness','session-mutations',changeKey(directory)),after=await openChangeStore(storage,path.join(storage,'git'));
 expect(await after.get(key)).toEqual({i:count-1});expect(await after.get('meta.json')).toMatchObject({directory});
},60_000);

test('settled evidence that names a deleted session is history; unsettled evidence still refuses',async()=>{
 const f=await fixture({acked:true}),records=path.join(f.web,'harness','evidence','records');
 await fs.mkdir(records,{recursive:true});
 const save=record=>fs.writeFile(path.join(records,'run.json'),JSON.stringify(record));
 await save({status:'complete',sessionID:'ses_gone',messageID:'msg_gone'});
 expect((await f.verify()).findings.map(row=>[row.code,row.ledger])).toEqual([['bundle_session_reference_lost','evidence'],['bundle_message_reference_lost','evidence']]);
 await save({status:'running',sessionID:'ses_gone',messageID:'msg_gone'});
 await expect(f.verify()).rejects.toMatchObject({code:'bundle_session_reference_lost'});
});

test('a cancelled shell run reports its undelivered notice instead of refusing launch',async()=>{
 const f=await fixture(),directory=f.member.directory,sessionID='ses_shell',token='40000000-0000-4000-8000-000000000004';
 const key=`leases/${token}.json`,scope={sessionID,userMessageID:'msg_source',messageID:'msg_assistant',callID:'call_shell'};
 const lease={token,directory,state:'cancelled',executionKind:'control',generation:0,preparation:'none',cleanupPending:false,cleaned:true,scope,
  nativeShellJob:{jobID:'job_shell',command:'npx vite',notificationID:'msg_never_delivered'}};
 f.db.set(`sessions/${changeKey(sessionID)}.json`,{id:sessionID,directory,generation:0,pending:null});f.db.set(key,lease);await f.db.commit();
 const verify=()=>inspectBundleHarness(f.web,{sessionIDs:[sessionID],messageIDs:['msg_source','msg_assistant']});
 expect((await verify()).findings.map(row=>row.code)).toContain('bundle_shell_notice_undelivered');
 // Once delivered, the notice is a real message and must exist.
 f.db.set(key,{...lease,nativeShellJob:{...lease.nativeShellJob,deliveredID:'msg_never_delivered'}});await f.db.commit();
 await expect(verify()).rejects.toMatchObject({code:'bundle_message_reference_lost'});
 // Accepted into an archived session's inbox, it never becomes a message;
 // a clone drops that row, so the lease reports it instead of refusing.
 const archived=()=>inspectBundleHarness(f.web,{sessionIDs:[sessionID],messageIDs:['msg_source','msg_assistant'],archivedSessionIDs:[sessionID]});
 expect((await archived()).findings.map(row=>row.code)).toContain('bundle_shell_notice_undelivered');
 f.db.set(key,{...lease,nativeShellJob:{...lease.nativeShellJob,deliveredID:'msg_other'}});await f.db.commit();
 await expect(archived()).rejects.toMatchObject({code:'bundle_message_reference_lost'});
 // A published (not cancelled) run without a verified queued notice still refuses.
 f.db.set(key,{...lease,state:'published'});await f.db.commit();
 await expect(verify()).rejects.toMatchObject({code:'bundle_message_reference_lost'});
});

test('settled history that names a missing message is reported, unsettled work still refuses, and a copy may miss only what its source missed',async()=>{
 const f=await fixture({state:'completed',acked:true}),directory=f.member.directory,sessionID='ses_live',missing='msg_missing',scope={sessionID,userMessageID:missing,messageID:missing,callID:'call_live'};
 const sessionKey=`sessions/${changeKey(sessionID)}.json`,session={id:sessionID,directory,parentID:null,generation:0,pending:null};
 const settled={[`prompts/${changeKey(`${sessionID}\0${missing}`)}.json`]:{sessionID,messageID:missing,sequence:1,origins:{},fingerprint:'a'.repeat(64),candidateHash:'b'.repeat(64)},
  'leases/settled.json':{token:'settled',scope,directory,state:'published',executionKind:'control',cleanupPending:false},
  [`transactions/${changeKey('tx')}.json`]:{id:'tx',rootSessionID:sessionID,state:'committed',targets:[{id:sessionID,targetMessageID:missing}]},
  'operations/settled.json':{id:'settled',scope,active:true},[`calls/${changeKey('settled')}.json`]:{token:'settled',effectScope:scope}};
 f.db.set(sessionKey,session);await f.db.commit();
 const verify=(lost,sessionIDs=[sessionID])=>f.verify({sessionIDs,messageIDs:[],lost});
 const refused=code=>expect(verify('report')).rejects.toMatchObject({code});
 for(const [key,record] of Object.entries(settled)){
  f.db.set(key,record);await f.db.commit();
  await expect(verify()).rejects.toMatchObject({code:'bundle_message_reference_lost'});
  const result=await verify('report');expect(result.lost).toEqual({sessions:[],messages:[missing]});
  expect(result.findings).toEqual([{code:'bundle_message_reference_lost',ledger:changeKey(directory).slice(0,12),key}]);
  await expect(verify(result.lost)).resolves.toMatchObject({lost:result.lost});
  await expect(verify({sessions:[],messages:[]})).rejects.toMatchObject({code:'bundle_message_reference_lost',detail:{key}});
  f.db.remove(key);await f.db.commit();
 }
 f.db.set('operations/settled.json',settled['operations/settled.json']);await f.db.commit();
 // One session of several is gone: reported. None of them exists: another database, refused.
 f.db.set('operations/other.json',{id:'other',scope:{...scope,sessionID:'ses_other'},active:true});await f.db.commit();
 expect((await verify('report',['ses_other'])).lost).toEqual({sessions:[sessionID],messages:[missing]});
 await expect(verify('report',['ses_foreign'])).rejects.toMatchObject({code:'bundle_session_reference_lost'});
 await expect(verify('report',[])).rejects.toMatchObject({code:'bundle_session_reference_lost'});
 await expect(verify({sessions:[],messages:[missing]},['ses_other'])).rejects.toMatchObject({code:'bundle_session_reference_lost'});
 f.db.remove('operations/settled.json');f.db.remove('operations/other.json');await f.db.commit();
 // Stop drops the notice of the background command it cancels, and the notice of one that ended by itself is never
 // delivered in this version: both are quiet. A notice that was delivered and is gone is a loss.
 const noticed={...settled['leases/settled.json'],scope:{...scope,userMessageID:'msg_kept',messageID:'msg_kept'},nativeShellJob:{jobID:'sh_1',command:'sleep 2',notificationID:missing}};
 for(const [record,code] of [[{...noticed,state:'cancelled',nativeShellJob:{...noticed.nativeShellJob,deliveredID:missing}},'bundle_shell_notice_undelivered'],[noticed,'bundle_shell_notice_undelivered'],
  [{...noticed,nativeShellJob:{...noticed.nativeShellJob,deliveredID:missing}},'bundle_message_reference_lost']]){
  f.db.set('leases/settled.json',record);await f.db.commit();
  expect((await f.verify({sessionIDs:[sessionID],messageIDs:['msg_kept'],lost:'report'})).findings.map(row=>row.code)).toEqual([code]);
 }
 // Anything else that is missing in the same record stays visible.
 f.db.set('leases/settled.json',{...noticed,scope:{...scope,userMessageID:'msg_gone_too',messageID:'msg_kept'}});await f.db.commit();
 expect((await f.verify({sessionIDs:[sessionID],messageIDs:['msg_kept'],lost:'report'})).findings.map(row=>row.code)).toContain('bundle_message_reference_lost');
 f.db.remove('leases/settled.json');await f.db.commit();
 for(const [key,record,code] of [['leases/settled.json',{...settled['leases/settled.json'],cleanupPending:true},'bundle_execution_unsettled'],
  ['leases/settled.json',{...settled['leases/settled.json'],state:'ready'},'bundle_execution_unsettled'],
  [`transactions/${changeKey('tx')}.json`,{...settled[`transactions/${changeKey('tx')}.json`],state:'prepared'},'migration_revert_pending'],
  ['operations/settled.json',{id:'settled',scope},'bundle_message_reference_lost']]){
  f.db.set(key,record);await f.db.commit();await refused(code);f.db.remove(key);await f.db.commit();
 }
 f.db.set(sessionKey,{...session,pending:'tx'});await f.db.commit();await refused('migration_revert_pending');
});

test('per-file ledger records, which startup inspection does not read, never carry a session or message reference',async()=>{
  const root=await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(),'bundle-per-file-')));roots.push(root);
  const directory=path.join(root,'project'),web=path.join(root,'web');
  await fs.mkdir(path.join(directory,'src'),{recursive:true});await git(directory,['init','--quiet']);
  for(let index=0;index<8;index+=1)await fs.writeFile(path.join(directory,'src',`f${index}.txt`),`line ${index}\n`);
  const runtime=ledgers.create({directory:path.join(web,'harness','session-mutations')});
  const edit=async(sessionID,userMessageID,callID,change)=>{
    const lease=await runtime.begin({directory,sessionID,userMessageID,messageID:`${userMessageID}-assistant`,callID});
    await runtime.claimLease({directory,token:lease.token,kind:'process'});
    await change(lease.viewDirectory);
    await fs.writeFile(path.join(path.dirname(lease.viewDirectory),'termination.json'),JSON.stringify({terminated:true,confined:true,exitCode:0,cancelled:false}),{flag:'wx',mode:0o600});
    await runtime.finish({directory,token:lease.token});
    await runtime.cleanupLease({directory,token:lease.token});
  };
  await edit('ses_a','msg_a1','call_a1',view=>fs.appendFile(path.join(view,'src','f0.txt'),'edited\n'));
  await edit('ses_b','msg_b1','call_b1',async view=>{await fs.rm(path.join(view,'src','f1.txt'));await fs.writeFile(path.join(view,'src','new.txt'),'new\n');});
  const revert=await runtime.prepareRevert({directory,sessionID:'ses_a',messageID:'msg_a1'});
  await runtime.settleRevert({directory,transactionID:revert.id,commit:true});
  await runtime.drain();
  const storage=path.join(web,'harness','session-mutations',changeKey(await fs.realpath(directory)));
  const db=await openChangeStore(storage,path.join(storage,'git')),fields=new Set(BUNDLE_REFERENCE_FIELDS);
  const named=(value,route)=>{
    if(Array.isArray(value))return value.flatMap((item,index)=>named(item,`${route}.${index}`));
    if(!value||typeof value!=='object')return [];
    return Object.entries(value).flatMap(([key,item])=>[...(fields.has(key)?[`${route}.${key}`]:[]),...named(item,`${route}.${key}`)]);
  };
  let perFile=0;const found=[];
  for await(const {key,value} of db.records()){if(!PER_FILE_RECORD.test(key))continue;perFile+=1;found.push(...named(value,key));}
  expect(perFile).toBeGreaterThan(20);
  expect(found).toEqual([]);
  // The skipped records change nothing the inspection reports.
  const inspected=await inspectBundleHarness(web,{});
  expect(inspected.sessionReferences).toEqual(expect.arrayContaining(['ses_a','ses_b']));
});

test('only the exact committed empty revert and a later persisted user prove a clipped prompt',async()=>{
  const f=await fixture({state:'completed',acked:true});
  const id='ses_live',oldID='msg_old',nextID='msg_next',txID='10000000-0000-4000-8000-000000000012';
  const oldKey=`prompts/${changeKey(`${id}\0${oldID}`)}.json`,nextKey=`prompts/${changeKey(`${id}\0${nextID}`)}.json`;
  const txKey=`transactions/${changeKey(txID)}.json`;
  const old={sessionID:id,messageID:oldID,sequence:1,origins:{},fingerprint:'a'.repeat(64),candidateHash:'b'.repeat(64),reverted:true};
  const next={sessionID:id,messageID:nextID,sequence:3,origins:{},fingerprint:'c'.repeat(64),candidateHash:'d'.repeat(64)};
  const tx={id:txID,rootSessionID:id,boundarySequence:1,state:'committed',phase:'committed',scope:'tree',members:[id],
    targets:[{id,targetMessageID:oldID}],redo:false,boundaries:[{id,revert:null}],
    result:{files:[],sessions:[{id,targetMessageID:oldID}],redoAvailable:true}};
  f.db.set(`sessions/${changeKey(id)}.json`,{id,directory:f.member.directory,parentID:null});
  f.db.set(oldKey,old);f.db.set(nextKey,next);f.db.set(txKey,tx);await f.db.commit();
  const nativeUsers=[{id:nextID,sessionID:id,fingerprint:next.fingerprint}];
  const verify=options=>f.verify({sessionIDs:[id],messageIDs:[nextID],nativeUsers,...options});
  await expect(verify()).resolves.toBeDefined();
  for(const users of [[],[{...nativeUsers[0],sessionID:'ses_foreign'}],[{...nativeUsers[0],fingerprint:'0'.repeat(64)}]])
    await expect(verify({nativeUsers:users})).rejects.toMatchObject({code:'bundle_message_reference_lost'});
  for(const modified of [{...tx,boundarySequence:2},{...tx,redo:true},{...tx,state:'cancelled'},
    {...tx,result:{...tx.result,files:[{path:'x'}]}},{...tx,boundaries:[{id,revert:{messageID:'msg_other'}}]}]){
    f.db.set(txKey,modified);await f.db.commit();await expect(verify()).rejects.toMatchObject({code:'bundle_message_reference_lost'});
  }
  f.db.set(txKey,tx);f.db.set(oldKey,{...old,reverted:false});await f.db.commit();
  await expect(verify()).rejects.toMatchObject({code:'bundle_message_reference_lost'});
  f.db.set(oldKey,old);f.db.set(nextKey,{...next,provisional:true});await f.db.commit();
  await expect(verify()).rejects.toMatchObject({code:'bundle_harness_record_invalid'});
  f.db.set(nextKey,next);f.db.set('operations/foreign.json',{scope:{sessionID:id,messageID:oldID}});await f.db.commit();
  await expect(verify()).rejects.toMatchObject({code:'bundle_message_reference_lost'});
});

test('completed native discard excuses only its exact prompt and payload in its owning session',async()=>{
 const f=await fixture({state:'completed',acked:true}),id='ses_live',messageID='msg_discarded';
 const key=`prompts/${changeKey(`${id}\0${messageID}`)}.json`,sessionKey=`sessions/${changeKey(id)}.json`;
 const prompt={sessionID:id,messageID,sequence:2,origins:{},fingerprint:'a'.repeat(64),candidateHash:'b'.repeat(64)};
 f.db.set(sessionKey,{id,directory:f.member.directory,parentID:null,generation:0,pending:null});f.db.set(key,prompt);await f.db.commit();
 const proof={id:messageID,sessionID:id,directory:f.member.directory,payloadHash:prompt.candidateHash};
 const verify=verifiedCancellations=>f.verify({sessionIDs:[id],messageIDs:[],verifiedCancellations});
 await expect(verify([proof])).resolves.toBeDefined();
 for(const bad of [[],[{...proof,sessionID:'ses_foreign'}],[{...proof,directory:'/elsewhere'}],[{...proof,payloadHash:'0'.repeat(64)}]])
  await expect(verify(bad)).rejects.toMatchObject({code:'bundle_message_reference_lost'});
 f.db.set('operations/foreign.json',{scope:{sessionID:id,messageID}});await f.db.commit();
 await expect(verify([proof])).rejects.toMatchObject({code:'bundle_message_reference_lost'});
});

test('clipped edited turn requires the exact committed operation, call and published lease',async()=>{
 const f=await fixture({state:'completed',acked:true}),id='ses_edit',user='msg_edit',assistant='msg_writer',next='msg_after',call='call_write';
 const txID='10000000-0000-4000-8000-000000000042',opID='10000000-0000-4000-8000-000000000043',token='10000000-0000-4000-8000-000000000044';
 const promptKey=`prompts/${changeKey(`${id}\0${user}`)}.json`,nextKey=`prompts/${changeKey(`${id}\0${next}`)}.json`;
 const txKey=`transactions/${changeKey(txID)}.json`,opKey=`operations/${changeKey(opID)}.json`,leaseKey=`leases/${changeKey(token)}.json`,callKey=`calls/${changeKey(`${id}\0${call}`)}.json`;
 const scope={sessionID:id,userMessageID:user,messageID:assistant,callID:call};
 const old={sessionID:id,messageID:user,sequence:2,origins:{},fingerprint:'a'.repeat(64),candidateHash:'b'.repeat(64),reverted:true};
 const newer={sessionID:id,messageID:next,sequence:5,origins:{},fingerprint:'c'.repeat(64),candidateHash:'d'.repeat(64)};
 const tx={id:txID,rootSessionID:id,boundarySequence:2,state:'committed',phase:'committed',scope:'tree',members:[id],targets:[{id,targetMessageID:user}],redo:false,boundaries:[{id,revert:null}],result:{files:[{path:'edit',status:'modified'}],sessions:[{id,targetMessageID:user}],redoAvailable:true}};
 const op={id:opID,scope,sequence:3,promptSequence:2,active:false,files:['file']};
 const lease={token,scope,promptSequence:2,state:'published',cleanupPending:false,result:{operationID:opID,sequence:3}};
 const pointer={token,effect:{tool:'devryan_task',effect:'control'},effectScope:scope};
 f.db.set(`sessions/${changeKey(id)}.json`,{id,directory:f.member.directory,parentID:null});
 f.db.set(promptKey,old);f.db.set(nextKey,newer);f.db.set(txKey,tx);f.db.set(opKey,op);f.db.set(leaseKey,lease);f.db.set(callKey,pointer);
 await f.db.setList(`transactions/${txID}/operations`,[opID]);await f.db.commit();
 const verify=()=>f.verify({sessionIDs:[id],messageIDs:[next],nativeUsers:[{id:next,sessionID:id,fingerprint:newer.fingerprint}]});
 await expect(verify()).resolves.toBeDefined();
 const child='ses_child',childUser='msg_child',childAssistant='msg_child_assistant',childCall='call_child',childOpID='10000000-0000-4000-8000-000000000045',childToken='10000000-0000-4000-8000-000000000046';
 const childScope={sessionID:child,userMessageID:childUser,messageID:childAssistant,callID:childCall};
 const childOp={id:childOpID,scope:childScope,sequence:5,promptSequence:4,origins:{[id]:2},active:false,files:['child-file']};
 const childLease={token:childToken,scope:childScope,promptSequence:4,state:'published',cleanupPending:false,result:{operationID:childOpID,sequence:5}};
 const targets=[...tx.targets,{id:child,targetMessageID:childUser}],tree={...tx,members:[id,child],targets,boundaries:[...tx.boundaries,{id:child,revert:null}],result:{...tx.result,sessions:targets}};
 const childSessionKey=`sessions/${changeKey(child)}.json`,childOpKey=`operations/${changeKey(childOpID)}.json`;
 f.db.set(childSessionKey,{id:child,directory:f.member.directory,parentID:id});
 f.db.set(`prompts/${changeKey(`${child}\0${childUser}`)}.json`,{sessionID:child,messageID:childUser,sequence:4,origins:{[id]:2},fingerprint:'e'.repeat(64),candidateHash:'f'.repeat(64),reverted:true});
 f.db.set(childOpKey,childOp);f.db.set(`leases/${changeKey(childToken)}.json`,childLease);f.db.set(`calls/${changeKey(`${child}\0${childCall}`)}.json`,{token:childToken});
 f.db.set(txKey,tree);await f.db.setList(`transactions/${txID}/operations`,[opID,childOpID]);await f.db.commit();
 const verifyTree=()=>f.verify({sessionIDs:[id,child],messageIDs:[next,childUser,childAssistant],nativeUsers:[{id:next,sessionID:id,fingerprint:newer.fingerprint}]});
 await expect(verifyTree()).resolves.toBeDefined();
 f.db.set(childSessionKey,{id:child,directory:f.member.directory,parentID:'ses_foreign'});await f.db.commit();await expect(verifyTree()).rejects.toMatchObject({code:'bundle_message_reference_lost'});
 f.db.set(childSessionKey,{id:child,directory:f.member.directory,parentID:id});f.db.set(childOpKey,{...childOp,origins:{[id]:1}});await f.db.commit();await expect(verifyTree()).rejects.toMatchObject({code:'bundle_message_reference_lost'});
 f.db.set(childOpKey,childOp);f.db.set(txKey,tx);await f.db.setList(`transactions/${txID}/operations`,[opID]);await f.db.commit();
 f.db.remove(childSessionKey);f.db.remove(childOpKey);f.db.remove(`prompts/${changeKey(`${child}\0${childUser}`)}.json`);f.db.remove(`leases/${changeKey(childToken)}.json`);f.db.remove(`calls/${changeKey(`${child}\0${childCall}`)}.json`);await f.db.commit();
 for(const [key,bad] of [[opKey,{...op,active:true}],[opKey,{...op,scope:{...scope,userMessageID:'msg_foreign'}}],
  [leaseKey,{...lease,state:'cancelled'}],[leaseKey,{...lease,result:{operationID:'other',sequence:3}}],
  [callKey,{token:'foreign'}],[callKey,{...pointer,effectScope:{...scope,messageID:'msg_foreign'}}],[txKey,{...tx,state:'cancelled'}]]){
  f.db.set(key,bad);await f.db.commit();await expect(verify()).rejects.toMatchObject({code:'bundle_message_reference_lost'});
  f.db.set(key,key===opKey?op:key===leaseKey?lease:key===callKey?pointer:tx);await f.db.commit();
 }
 f.db.set('operations/unrelated.json',{scope:{sessionID:id,messageID:assistant}});await f.db.commit();
 await expect(verify()).rejects.toMatchObject({code:'bundle_message_reference_lost'});
});

test('a revert transaction belongs to its target sessions, so their completed removal excuses it',async()=>{
  const f=await fixture({state:'completed',acked:true}),child='ses_removed_child',txID='10000000-0000-4000-8000-000000000031';
  const childRemoval='10000000-0000-4000-8000-000000000032',member={id:child,parentID:null,directory:f.member.directory,generation:0};
  f.db.set(`sessions/${changeKey(child)}.json`,{...member,pending:null,nativeRemoved:childRemoval,
    nativeAdmission:{revision:1,holds:[{id:'hold',ownerID:`native-removal:${childRemoval}`,removalID:childRemoval}],continuations:[]}});
  f.db.set(`native-removals/${changeKey(childRemoval)}.json`,{id:childRemoval,directory:f.member.directory,rootSessionID:child,ownerID:'candidate',
    state:'completed',members:[member],removed:[child],dispositions:[{sessionID:child,inboxIDs:[],pendingIDs:[]}]});
  const targets=[{id:f.member.id,targetMessageID:'msg_root_target'},{id:child,targetMessageID:'msg_child_target'}];
  const txKey=`transactions/${changeKey(txID)}.json`;
  // The shape a cancelled tree revert leaves behind (2026-11-02 lockout).
  f.db.set(txKey,{id:txID,rootSessionID:f.member.id,boundarySequence:1,state:'cancelled',phase:'cancelled',scope:'tree',
    targets,members:[f.member.id,child],redo:false,result:{sessions:targets}});
  await f.db.commit();
  await expect(f.verify()).resolves.toBeDefined();
  // While either session is live its missing message still refuses, naming the record.
  f.db.remove(`native-removals/${changeKey(childRemoval)}.json`);
  f.db.set(`sessions/${changeKey(child)}.json`,{...member,pending:null});await f.db.commit();
  await expect(f.verify({sessionIDs:[child]})).rejects.toMatchObject({code:'bundle_message_reference_lost',
    detail:{ledger:changeKey(f.member.directory).slice(0,12),key:txKey}});
});

test('deleting every session after real edits and reverts never refuses startup inspection',async()=>{
  const root=await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(),'bundle-removed-all-')));roots.push(root);
  const directory=path.join(root,'project'),web=path.join(root,'web');
  await fs.mkdir(path.join(directory,'src'),{recursive:true});await git(directory,['init','--quiet']);
  for(let index=0;index<4;index+=1)await fs.writeFile(path.join(directory,'src',`f${index}.txt`),`line ${index}\n`);
  const runtime=ledgers.create({directory:path.join(web,'harness','session-mutations')});
  const edit=async(sessionID,userMessageID,callID,file)=>{
    await runtime.registerPrompt({directory,sessionID,userMessageID});
    const lease=await runtime.begin({directory,sessionID,userMessageID,messageID:`${userMessageID}-assistant`,callID});
    await runtime.claimLease({directory,token:lease.token,kind:'process'});
    await fs.appendFile(path.join(lease.viewDirectory,'src',file),'edited\n');
    await fs.writeFile(path.join(path.dirname(lease.viewDirectory),'termination.json'),JSON.stringify({terminated:true,confined:true,exitCode:0,cancelled:false}),{flag:'wx',mode:0o600});
    await runtime.finish({directory,token:lease.token});
    await runtime.cleanupLease({directory,token:lease.token});
  };
  await edit('ses_a','msg_a1','call_a1','f0.txt');await edit('ses_a','msg_a2','call_a2','f1.txt');
  await edit('ses_b','msg_b1','call_b1','f2.txt');await edit('ses_b','msg_b2','call_b2','f3.txt');
  const committed=await runtime.prepareRevert({directory,sessionID:'ses_a',messageID:'msg_a2'});
  await runtime.settleRevert({directory,transactionID:committed.id,commit:true});
  const cancelled=await runtime.prepareRevert({directory,sessionID:'ses_b',messageID:'msg_b2'});
  await runtime.settleRevert({directory,transactionID:cancelled.id,commit:false});
  for(const sessionID of ['ses_a','ses_b']){
    const ownerID='removal-owner',intent=await runtime.beginNativeRemoval({directory,rootSessionID:sessionID,ownerID});
    const members=[{id:sessionID,parentID:null,directory}];
    await runtime.prepareNativeRemovalMembers({directory,intentID:intent.id,ownerID,members});
    await runtime.commitNativeRemoval({directory,intentID:intent.id,ownerID,members});
    const input={directory,intentID:intent.id,ownerID,sessionID,inboxIDs:[],pendingIDs:[]};
    await runtime.stageNativeRemovalMember(input);await runtime.acknowledgeNativeRemoval(input);
    await runtime.completeNativeRemoval({directory,intentID:intent.id,ownerID});
  }
  await runtime.drain();
  const storage=path.join(web,'harness','session-mutations',changeKey(await fs.realpath(directory)));
  const db=await openChangeStore(storage,path.join(storage,'git')),kinds=new Set();
  for await(const {key} of db.records())kinds.add(key.split('/')[0]);
  expect([...kinds]).toEqual(expect.arrayContaining(['transactions','leases','operations','calls','prompts','sessions','native-removals']));
  // OpenCode no longer has any session or message: every reference left is history of a removed session.
  await expect(inspectBundleHarness(web,{sessionIDs:[],messageIDs:[]})).resolves.toBeDefined();
},60_000);

// A released native-job proof shard beside the ledger, as the scheduler writes it.
const nativeProofLedger=(directory,{root='ses_removed',child='ses_removed',index=1}={})=>{
  const task={...createManagedTaskRecord({idempotencyKey:`native-${index}`,rootSessionId:root,parentTaskId:null,directory,mode:'orchestrator',
    providerId:'openai',modelId:'fixture',agent:'fixer',variant:null,label:'Native',prompt:'Fix.',taskId:`dvr_task_native_${index}`,sequence:index,
    createdAt:1,timeoutAt:null,attempt:1,priorTaskId:null,executionKind:'start',executionBackend:'native-job'}),
    childSessionId:child,leaseToken:`dvr_lease_${index}`,status:'failed',startedAt:1,finishedAt:2,failureReason:'failed',partial:true,
    recoverablePreview:'Partial.',canonicalRefs:[{type:'message',id:`msg_child_${index}`}],
    nativeJobSegments:[{jobID:`dvr_job_${index}`,notificationID:`msg_notice_${index}`,messageID:`msg_prompt_${index}`,state:'accepted',completion:'done'}]};
  const envelope={...createManagedTaskResultEnvelope(task,{sequence:index,createdAt:2,resumable:true}),action:'abandon',acknowledgedAt:2};
  return compactManagedOrchestrationState({version:1,tasks:[task],resultEnvelopes:[envelope]},{now:30*24*60*60*1000});
};
const writeProofShard=async(web,compacted)=>{
  const [task]=compacted.state.tasks,[envelope]=compacted.state.resultEnvelopes,shard=managedNativeJobProofShard(task.taskId);
  const file=path.join(web,'orchestration',MANAGED_NATIVE_JOB_PROOF_DIRECTORY,`${shard}.json`);
  await fs.mkdir(path.dirname(file),{recursive:true});await fs.writeFile(file,encodeManagedNativeJobProofShard(shard,[{task,envelope}]));
  return {task,envelope,shard,file};
};
test('a released native-job proof is finished history: a removed session resolves, a lost one is a finding, a ledger copy wins',async()=>{
  const f=await fixture({acked:true});
  const proof=await writeProofShard(f.web,nativeProofLedger(f.member.directory));
  expect(proof.task.prompt).toBe(MANAGED_NATIVE_JOB_TOMBSTONE_PROMPT);
  // Deleting every session leaves nothing unresolved.
  expect((await f.verify()).findings).toEqual([]);
  const lost=await writeProofShard(f.web,nativeProofLedger(f.member.directory,{child:'ses_gone'}));
  expect((await f.verify()).findings.map(row=>[row.code,row.ledger,row.key])).toEqual([
    ['bundle_session_reference_lost','orchestratio',`native-job-proofs/${lost.task.taskId}`]]);
  // While the ledger still holds the task, its record is the one inspected.
  const ledger=path.join(f.web,'orchestration','ledger.json');
  await fs.writeFile(ledger,JSON.stringify({tasks:[{taskId:lost.task.taskId,status:'failed',childSessionId:'ses_removed',rootSessionId:'ses_removed'}]}));
  expect((await f.verify()).findings).toEqual([]);
  await fs.writeFile(lost.file,'{broken');
  await expect(f.verify()).rejects.toMatchObject({code:'bundle_native_job_proof_invalid'});
  await fs.writeFile(lost.file,JSON.stringify({version:1,shard:lost.shard,tasks:[{taskId:lost.task.taskId}],resultEnvelopes:[]}));
  await expect(f.verify()).rejects.toMatchObject({code:'bundle_native_job_proof_invalid'});
});
test('relocation moves ledger records, their envelopes and released proofs together and keeps every document decodable',async()=>{
  const root=await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(),'bundle-proof-relocation-')));roots.push(root);
  const web=path.join(root,'web'),source=path.join(root,'source'),target=path.join(root,'target');
  const proof=await writeProofShard(web,nativeProofLedger(source,{root:'ses_root',child:'ses_child',index:1}));
  const live=nativeProofLedger(source,{root:'ses_root',child:'ses_child',index:2});
  const kept={...live.state.tasks[0],prompt:'Kept whole.'},keptEnvelope=live.state.resultEnvelopes[0];
  const ledger=path.join(web,'orchestration','ledger.json');
  await fs.writeFile(ledger,JSON.stringify({version:1,tasks:[kept],resultEnvelopes:[keptEnvelope]}));
  await inspectBundleHarness(web,{relocate:true,projectMap:[{sourceDirectory:source,targetDirectory:target}],sessionIDs:['ses_root','ses_child'],messageIDs:[]});
  const savedLedger=decodeLedgerSnapshot(JSON.parse(await fs.readFile(ledger,'utf8')));
  expect(savedLedger.tasks.map(task=>task.directory)).toEqual([target]);
  expect(savedLedger.resultEnvelopes.map(envelope=>envelope.directory)).toEqual([target]);
  const [moved]=decodeManagedNativeJobProofShard(JSON.parse(await fs.readFile(proof.file,'utf8')),proof.shard);
  expect(moved.task).toEqual({...proof.task,directory:target});
  expect(moved.envelope).toEqual({...proof.envelope,directory:target});
});

// Aged-profile corpus (scripts/opencode-v2-native/aged-profile-fixture.mjs):
// each shape that locked users out, written by the product's own writers,
// through the strict gate, cold startup recovery, resume inspection and the
// clone's relocation. A profile upgrades with its documented findings.
const agedProfile=async scenarios=>{
  const root=await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(),'bundle-aged-')));roots.push(root);
  const directory=path.join(root,'project'),web=path.join(root,'web');
  await initGitRepository(directory);
  // The bulk scenario crosses no threshold here; runtime-bundle.test.js measures the sealed documents.
  return {web,directory,profile:await writeAgedProfile({webDataDirectory:web,directory,scenarios,files:32})};
};
const agedGates=async({web,profile},{strictRefusal})=>{
  const ids=agedNativeIdentity(profile),expected=profile.expected;
  // Before cold recovery, in-flight leftovers refuse the strict gate, naming their code.
  if(strictRefusal)await expect(inspectBundleHarness(web,ids)).rejects.toMatchObject({code:strictRefusal});
  // Cold startup recovery with no live owner (the bundle is not running). The
  // execution launcher's owner probe is stood in for: the claimed lease's owner
  // is dead (runtime-bundle.test.js runs the real probe).
  expect(await recoverAbandonedControlLeases({launch:{webDataDirectory:web},assertOwnerAbsent:async()=>{},
    verifyArtifacts:async()=>({controller:undefined}),ownerLost:async({id})=>id===AGED_PROFILE_DEAD_OWNER_ID}))
    .toEqual({status:strictRefusal?'recovered':'clean'});
  const ledger=async()=>{const storage=path.join(web,'harness','session-mutations',changeKey(profile.directory));return openChangeStore(storage,path.join(storage,'git'));};
  if(expected.settledLeases.length||expected.cancelledReverts.length){
    const store=await ledger();
    for(const {key,...state} of expected.settledLeases)expect(await store.get(key)).toMatchObject({...state,cleaned:true,cleanupPending:false});
    for(const {key,sessionKey} of expected.cancelledReverts){
      expect(await store.get(key)).toMatchObject({state:'cancelled',phase:'cancelled'});expect(await store.get(sessionKey)).toMatchObject({pending:null});}
  }
  // One row per record: a missing or extra finding for any single record fails.
  const findings=agedFindingRows(expected.findings);
  expect(agedFindingRows((await inspectBundleHarness(web,ids)).findings)).toEqual(findings);
  // The clone relocates every record into the candidate and inspects it again.
  await inspectBundleHarness(web,{...ids,relocate:true,projectMap:[{sourceDirectory:profile.directory,targetDirectory:profile.directory}]});
  expect(agedFindingRows((await inspectBundleHarness(web,ids)).findings)).toEqual(findings);
  // A cloned bundle's owner adopts the Cursor intents of the bundle it came from.
  expect(await recoverAgedCursorIntents({webDataDirectory:web,directory:profile.directory,ownerID:'aged-candidate',sourceOwnerID:AGED_PROFILE_SOURCE_BUNDLE_ID}))
    .toEqual({settled:expected.cursorIntents,isolated:[],remaining:[]});
};
test.each(AGED_PROFILE_SCENARIOS.map(scenario=>[scenario.name,scenario]))('aged profile %s upgrades with its documented outcome',async(name,scenario)=>{
  const aged=await agedProfile([name]);
  expect(aged.profile.expected.findings.map(row=>row.code).sort()).toEqual([...scenario.outcome.findings].sort());
  expect(aged.profile.expected.copyFindings.map(row=>row.code).every(code=>scenario.outcome.copyFindings.includes(code))).toBe(true);
  await agedGates(aged,{strictRefusal:scenario.outcome.strictRefusal});
},60_000);

