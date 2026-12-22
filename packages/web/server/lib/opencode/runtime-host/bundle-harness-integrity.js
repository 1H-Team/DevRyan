import fs from 'node:fs/promises';
import path from 'node:path';
import { readBundleRecoveryEnvelope } from './bundle-owned-continuations.js';
import { git } from '../../../../../harness-runtime/lib/session-changes-git.js';
import { openLedgerReader, changeKey } from '../../../../../harness-runtime/lib/ledger-plumbing-reader.js';
import { isRebootRecoveredLease } from '../../../../../harness-runtime/lib/session-reboot-recovery.js';
import { isTerminalManagedTaskStatus, validateManagedTaskRecord } from '../../../../../orchestration-runtime/contract.js';
import { bundleFailure, containsPath, isRecord, readBundleJSON, saveBundleJSON, sha256, canonicalJSON } from './bundle-migration-inventory.js';
import { readBundleNativeJobProofs } from './bundle-native-job-proofs.js';
import { recoveredInputHash } from './native-recovered-input-hash.js';

export const PER_FILE_RECORD=/^(?:files|revisions|runs|bases)\//;
const entries = async directory => fs.readdir(directory,{withFileTypes:true}).catch(error => {
  if (error.code === 'ENOENT') return []; throw error;
});
const keyForTransaction = id => typeof id === 'string' && /^[a-f0-9-]{36}$/.test(id) ? `transactions/${changeKey(id)}.json` : null;
// Every phase the revert coordinator resumes; anything else is not its transaction.
const REVERT_PHASES = new Set(['prepared','stopped','conversation','files','restoring']);
const sessionFields = new Set(['sessionID','sessionId','rootSessionId','parentSessionId','childSessionId','sourceSessionId']);
const messageFields = new Set(['messageID','messageId','userMessageID','assistantMessageID','anchorID','objectiveID','sourceUserMessageID','previousStepID','activeUserID','stepID','failedID','recoveryID','continuationID','sourceMessageId','targetMessageID','boundaryMessageID','notificationID','turnID']);
/** Field names the inspection collects as session and message references. */
export const BUNDLE_REFERENCE_FIELDS=Object.freeze([...sessionFields,...messageFields]);
// A revert transaction names each member session by `id` in its targets,
// result sessions and boundaries; those entries belong to that session.
const TRANSACTION_MEMBER_ROUTE=/^(?:targets|result\.sessions|boundaries)\.\d+$/;
const collectMessage=(collected,id,owner)=>{
  collected.messages.add(id);
  const scopes=collected.messageScopes.get(id) ?? new Set();
  scopes.add(typeof owner==='string' ? owner : null); collected.messageScopes.set(id,scopes);
  if(collected.at&&!collected.messageSources?.has(id))(collected.messageSources??=new Map()).set(id,collected.at);
};
const references = (value, collected, sessionID=null, exception, route=[], transaction=false) => {
  if (Array.isArray(value)) { for (const [index,item] of value.entries()) {
    if(route.join('.')==='record.guardedIDs'&&typeof item==='string'){
      if(!exception?.some(proof=>proof.id===item&&proof.sessionID===sessionID&&proof.paths?.includes([...route,index].join('.'))))collectMessage(collected,item,sessionID);
    }else references(item,collected,sessionID,exception,[...route,String(index)],transaction);
  } return; }
  if (!isRecord(value)) return;
  const member=transaction&&typeof value.id==='string'&&TRANSACTION_MEMBER_ROUTE.test(route.join('.')) ? value.id : undefined;
  const owner = value.sessionID ?? value.sessionId ?? value.scope?.sessionID ?? member ?? sessionID;
  for (const [key,item] of Object.entries(value)) {
    if (typeof item === 'string' && sessionFields.has(key)) { collected.sessions.add(item); if(collected.at&&!collected.sessionSources?.has(item))(collected.sessionSources??=new Map()).set(item,collected.at); }
    if (typeof item === 'string' && messageFields.has(key) && !exception?.some(proof=>item===proof.id&&owner===proof.sessionID
      && (proof.paths??['record.continuationID','record.nativeContinuation.messageID','record.nativeContinuation.prompt.messageID']).includes([...route,key].join('.'))))
      collectMessage(collected,item,owner);
    if (!['input','output','body','request','metadata','text','parts'].includes(key)) references(item,collected,owner,exception,[...route,key],transaction);
  }
};
// A native delete may commit before its Node ACK. The existing durable intent
// and staged disposition permit startup recovery; a missing row alone does not.
// A `completed` removal is history: a defect in it is reported through `report`
// and it keeps excusing only the references it can still prove.
const removedReferences = async (db,directory,sessionIDs,report) => {
  const sessions=new Set(), messages=new Set();
  const invalid=()=>{throw bundleFailure('bundle_native_removal_invalid');};
  const ids=value=>Array.isArray(value) && value.every(id=>typeof id==='string' && id.length>0)
    && new Set(value).size===value.length;
  for await (const {key,value:intent} of db.entries('native-removals')) {
    if (!isRecord(intent) || typeof intent.id!=='string' || key!==`native-removals/${changeKey(intent.id)}.json`
      || intent.directory!==directory || typeof intent.ownerID!=='string' || !intent.ownerID
      || !['preparing','committed','completed'].includes(intent.state)) invalid();
    if (intent.state==='preparing') {
      if (sessionIDs && intent.members?.some(member=>!sessionIDs.includes(member.id))) throw bundleFailure('bundle_session_reference_lost');
      continue;
    }
    const defect=()=>{if(intent.state!=='completed'||!report)invalid();report('bundle_native_removal_invalid',key);};
    if (!Array.isArray(intent.members) || !intent.members.length || intent.members.length>10000
      || !ids(intent.members.map(member=>member?.id)) || !ids(intent.removed) || !Array.isArray(intent.dispositions)
      || !ids(intent.dispositions.map(row=>row?.sessionID))) { defect(); continue; }
    const members=new Map(intent.members.map(member=>[member.id,member]));
    if (!members.has(intent.rootSessionID) || intent.removed.some(id=>!members.has(id))
      || intent.dispositions.some(row=>!members.has(row.sessionID) || !ids(row.inboxIDs) || !ids(row.pendingIDs))
      || intent.state==='completed' && intent.removed.length!==members.size) { defect(); continue; }
    for (const member of intent.members) {
      if (member.directory!==directory || !Number.isInteger(member.generation) || member.generation<0) defect();
      if (sessionIDs && !sessionIDs.includes(member.id)
        && intent.members.some(child=>child.parentID===member.id && sessionIDs.includes(child.id))) invalid();
      const seen=new Set();
      for(let current=member;current.id!==intent.rootSessionID;current=members.get(current.parentID)) {
        if(seen.has(current.id) || !members.has(current.parentID)) { defect(); break; } seen.add(current.id);
      }
      const session=await db.get(`sessions/${changeKey(member.id)}.json`), acked=intent.removed.includes(member.id);
      const disposition=intent.dispositions.find(row=>row.sessionID===member.id);
      // A child session registered by its parent's call carries no directory until it is next touched.
      if (!session || session.id!==member.id || session.directory!==undefined&&session.directory!==directory || session.generation!==member.generation
        || (session.parentID ?? null)!==(member.parentID ?? null) || session.pending
        || !session.nativeAdmission?.holds?.some(hold=>hold.removalID===intent.id && hold.ownerID===`native-removal:${intent.id}`)
        || (acked ? session.nativeRemoved!==intent.id || !disposition || session.nativeAdmission.continuations?.length
          : session.nativeRemoved!==undefined && session.nativeRemoved!==null)) defect();
      if (acked && sessionIDs?.includes(member.id)) invalid();
      if (sessionIDs && !sessionIDs.includes(member.id) && !disposition) throw bundleFailure('bundle_session_reference_lost');
      if (sessionIDs && !sessionIDs.includes(member.id) && disposition) {
        sessions.add(member.id);
        for(const id of [...disposition.inboxIDs,...disposition.pendingIDs]) messages.add(id);
      }
    }
  }
  return {sessions,messages};
};
const mapDirectory = async (directory,maps,getRegistered) => {
  if (typeof directory !== 'string') return directory;
  const mapping = maps.find(row => containsPath(row.sourceDirectory,directory));
  if (mapping) return path.join(mapping.targetDirectory,path.relative(mapping.sourceDirectory,directory));
  if (maps.some(row => containsPath(row.targetDirectory,directory))) return directory;
  if ((await getRegistered()).has(directory)) return directory;
  throw bundleFailure('bundle_harness_directory_unmapped');
};
const relocateRecord = async (record,maps,owned,getRegistered) => {
  if (Array.isArray(record)) return Promise.all(record.map(item=>relocateRecord(item,maps,owned,getRegistered)));
  if (record===null || typeof record!=='object') return record;
  if (!isRecord(record)) throw bundleFailure('bundle_harness_record_invalid');
  const next = structuredClone(record);
  for (const field of ['directory','projectDirectory']) if (typeof next[field] === 'string') next[field] = await mapDirectory(next[field],maps,getRegistered);
  for (const field of ['viewDirectory','workingDirectory','auxiliaryDirectory']) if (typeof next[field]==='string') {
    if (!owned || !containsPath(owned.source,next[field])) throw bundleFailure('bundle_execution_path_unknown');
    next[field]=path.join(owned.target,path.relative(owned.source,next[field]));
  }
  for (const [key,item] of Object.entries(next)) if (!['input','output','body','request','metadata','text','parts'].includes(key)
    && (Array.isArray(item) || isRecord(item))) next[key]=await relocateRecord(item,maps,owned,getRegistered);
  return next;
};
// Copied settings own additional projects; identity preservation never grants
// their parent, siblings, or an arbitrary directory found in a harness record.
const registeredIdentityDirectories=async(readJSON,webDataDirectory,sourceWebDataDirectory,maps)=>{
  let settings;
  try {settings=await readJSON(path.join(webDataDirectory,'settings.json'));}
  catch(error){if(error.code==='ENOENT')return new Set();throw error;}
  const projects=settings?.projects??[];
  if(!Array.isArray(projects)||projects.length>128)throw bundleFailure('bundle_harness_registered_project_invalid');
  const protectedRoots=[webDataDirectory,sourceWebDataDirectory,
    ...[webDataDirectory,sourceWebDataDirectory].filter(directory=>path.basename(directory)==='web-data').map(directory=>path.dirname(directory))];
  const registered=new Set();
  for(const project of projects){
    const directory=project?.path;
    if(typeof directory!=='string'||!path.isAbsolute(directory)||path.resolve(directory)!==directory||/[\u0000-\u001f]/.test(directory))throw bundleFailure('bundle_harness_registered_project_invalid');
    if(maps.some(row=>containsPath(row.sourceDirectory,directory)||containsPath(row.targetDirectory,directory)))continue;
    if(protectedRoots.some(root=>containsPath(root,directory)))throw bundleFailure('bundle_harness_registered_project_invalid');
    const stat=await fs.lstat(directory).catch(error=>{if(error.code==='ENOENT')return undefined;throw error;});
    if(stat&&(!stat.isDirectory()||stat.isSymbolicLink()||await fs.realpath(directory)!==directory))throw bundleFailure('bundle_harness_registered_project_invalid');
    registered.add(directory);
  }
  return registered;
};
// Ledger history that no longer runs, holds or decides anything. Refusing the
// start over a message it names brings that message back to nobody.
const settledRecord=(key,record)=>{
  if(!isRecord(record))return false;
  switch(key.slice(0,key.indexOf('/'))){
    case 'prompts': return record.provisional===undefined;
    case 'leases': return ['published','cancelled'].includes(record.state)&&!record.cleanupPending;
    case 'transactions': return ['committed','cancelled'].includes(record.state);
    case 'operations': return typeof record.active==='boolean';
    case 'calls': return true;
    case 'sessions': return !record.pending;
    default: return false;
  }
};
// Undefined for a row OpenCode itself could not read: no lease confirms it.
const itemHash=item=>{try{return recoveredInputHash(item);}catch{return undefined;}};
/** Reads/reconciles the existing stores; it never creates an execution ledger.
 * `lost` says what a settled record may name that no longer exists: nothing (absent),
 * `'report'` for a bundle that starts from its own state, or, for a fresh copy, the
 * `lost` set its source returned: a copy may miss only what its source missed.
 * `unfinished` accepts an undo or redo, or a file publication, that was cut off: only for the
 * selected bundle at a start, where its own coordinator finishes it or rolls it back.
 * `shellNotices` are waiting rows a clone leaves behind: each needs the settled lease of its command. */
export async function inspectBundleHarness(webDataDirectory,{projectMap=[],relocate=false,checkpointID='checkpoint',sessionIDs,messageIDs,
  sourceWebDataDirectory=webDataDirectory,preservedRefs,verifiedContinuations=[],nativeUsers=[],verifiedCancellations=[],archivedSessionIDs=[],shellNotices=[],lost,unfinished=false}={}) {
  const collected = {sessions:new Set(),messages:new Set(),messageScopes:new Map(),messageSources:new Map(),sessionSources:new Map(),at:null}, refs = [];
  // Refuse only in-flight or foreign state. A defect in a terminal record or a
  // stray entry is a finding: identifiers only, reported by the caller. Moving
  // records to another directory still needs every one of them to be exact.
  const findings=[],strict=relocate&&projectMap.some(row=>row.sourceDirectory!==row.targetDirectory);
  const recordDetail=at=>at?{ledger:String(at.ledger).slice(0,12),key:String(at.key).replace(/[^A-Za-z0-9._/-]/g,'_').slice(0,160)}:undefined;
  const finding=(code,ledger,key)=>{
    if(strict)throw bundleFailure(code);
    const row={code,...recordDetail({ledger,key})};
    if(findings.length<256&&!findings.some(item=>item.code===row.code&&item.ledger===row.ledger&&item.key===row.key))findings.push(row);
  };
  const removed={sessions:new Set(),messages:new Set()}, verifiedFiles=new Set(),shellPins=[],tombstones=[],leftNotices=new Set(),leftWakes=[];
  const storage = path.join(webDataDirectory,'harness','session-mutations');
  const storesToInspect=await entries(storage);
  let registered;
  const getRegistered=()=>registered??=registeredIdentityDirectories(readBundleJSON,webDataDirectory,sourceWebDataDirectory,projectMap);
  for (const entry of storesToInspect) {
    if (!entry.isDirectory() || !/^[a-f0-9]{64}$/.test(entry.name)) { finding('bundle_harness_layout_invalid','session-mutations',entry.name); continue; }
    const root = path.join(storage,entry.name), gitDirectory = path.join(root,'git');
    const before = (await git(root,['--git-dir',gitDirectory,'for-each-ref','--format=%(refname) %(objectname)'])).toString().trim().split('\n').filter(Boolean);
    const db = await openLedgerReader(root,gitDirectory);
    if (!db.exists) throw bundleFailure('bundle_materialization_pending');
    if (await db.get('materialization.json')) {
      // The ledger finishes it before it does anything else in this project.
      if (!unfinished || relocate) throw bundleFailure('bundle_materialization_pending');
      finding('bundle_materialization_pending',entry.name,'materialization.json');
    }
    const meta = await db.get('meta.json');
    if (!meta || meta.version !== 1 || changeKey(meta.directory) !== entry.name) throw bundleFailure('bundle_harness_layout_invalid');
    const disposed=await removedReferences(db,meta.directory,sessionIDs,(code,key)=>finding(code,entry.name,key));
    for(const id of disposed.sessions) removed.sessions.add(id);
    for(const id of disposed.messages) removed.messages.add(id);
    const target=relocate?await mapDirectory(meta.directory,projectMap,getRegistered):meta.directory,
      targetRoot=path.join(storage,changeKey(target)), owned={source:path.join(sourceWebDataDirectory,'harness','session-mutations',entry.name),target:targetRoot};
    for (const ref of before) {
      const [name,oid] = ref.split(' ');
      refs.push({directory:meta.directory,ref:name,oid});
      if (relocate && /^refs\/devryan\/(state|leases\/[a-f0-9-]{36})$/.test(name)) {
        if (!/^[a-zA-Z0-9_-]{1,128}$/.test(checkpointID)) throw bundleFailure('bundle_checkpoint_invalid');
        await git(root,['--git-dir',gitDirectory,'update-ref',`refs/devryan/migration/${checkpointID}/${name.slice('refs/devryan/'.length)}`,oid]);
      }
    }
    const stores = [{store:db,ref:'refs/devryan/state'}];
    if (relocate) for (const ref of before) {
      const name = ref.split(' ')[0];
      if (/^refs\/devryan\/leases\/[a-f0-9-]{36}$/.test(name)) stores.push({store:await openLedgerReader(root,gitDirectory,{ref:name}),ref:name});
    }
    for (const {store,ref} of stores) {
      // Native history may clip reverted turns when a later user turn commits.
      // Excuse only reference paths bound to the durable revert, selected
      // operations, their leases and the persisted later user.
      const clipped = new Map(), undone=new Set();
      if(lost&&!relocate)for await(const {value:prompt} of store.entries('prompts'))
        if(isRecord(prompt)&&prompt.reverted===true&&prompt.provisional===undefined)undone.add(canonicalJSON([prompt.sessionID,prompt.messageID]));
      if(!relocate && messageIDs) for(const proof of verifiedCancellations){
        if(!containsPath(meta.directory,proof.directory)||messageIDs.includes(proof.id))continue;
        const key=`prompts/${changeKey(`${proof.sessionID}\0${proof.id}`)}.json`,prompt=await store.get(key);
        const session=await store.get(`sessions/${changeKey(proof.sessionID)}.json`);
        if(session?.id===proof.sessionID&&session.directory===proof.directory&&prompt?.sessionID===proof.sessionID&&prompt.messageID===proof.id&&prompt.provisional!==true
          &&prompt.candidateHash===proof.payloadHash&&/^[a-f0-9]{64}$/.test(prompt.fingerprint??''))
          clipped.set(key,[{id:proof.id,sessionID:proof.sessionID,paths:['messageID']}]);
      }
      if (!relocate && messageIDs && nativeUsers.length) {
        const prompts = [];
        for await (const row of store.entries('prompts')) prompts.push(row);
        for await (const { key: transactionKey, value: tx } of store.entries('transactions')) {
          if (!tx || tx.kind !== undefined || tx.state !== 'committed' || tx.phase !== 'committed' || tx.redo !== false
            || !['tree','session'].includes(tx.scope) || !Number.isSafeInteger(tx.boundarySequence)
            || keyForTransaction(tx.id) !== transactionKey || !Array.isArray(tx.members) || !tx.members.includes(tx.rootSessionID)
            || new Set(tx.members).size!==tx.members.length || !Array.isArray(tx.targets) || !tx.targets.length
            || new Set(tx.targets.map(target=>target?.id)).size!==tx.targets.length
            || tx.targets.some(target=>!tx.members.includes(target?.id)||typeof target.targetMessageID!=='string')
            || !Array.isArray(tx.boundaries) || tx.boundaries.length!==tx.targets.length
            || tx.boundaries.some((boundary,index)=>boundary?.id!==tx.targets[index].id||boundary.revert!==null)
            || !Array.isArray(tx.result?.files) || !Array.isArray(tx.result?.sessions)
            || tx.result.redoAvailable !== true || canonicalJSON(tx.result.sessions)!==canonicalJSON(tx.targets)) continue;
          const targetIndex=tx.targets.findIndex(target=>target.id===tx.rootSessionID);
          if(targetIndex<0)continue;
          let membershipValid=true;
          for(const id of tx.members){
            const seen=new Set();let member=await store.get(`sessions/${changeKey(id)}.json`);
            if(!member||member.id!==id){membershipValid=false;break;}
            while(member.id!==tx.rootSessionID){
              if(seen.has(member.id)||typeof member.parentID!=='string'||!tx.members.includes(member.parentID)){membershipValid=false;break;}
              seen.add(member.id);member=await store.get(`sessions/${changeKey(member.parentID)}.json`);
              if(!member){membershipValid=false;break;}
            }
            if(!membershipValid)break;
          }
          if(!membershipValid)continue;
          const old = prompts.find(row => row.value?.sessionID === tx.rootSessionID && row.value.messageID === tx.targets[targetIndex].targetMessageID
            && row.value.sequence === tx.boundarySequence && row.value.reverted === true && row.value.provisional !== true
            && /^[a-f0-9]{64}$/.test(row.value.fingerprint ?? '') && /^[a-f0-9]{64}$/.test(row.value.candidateHash ?? '')
            && row.key === `prompts/${changeKey(`${row.value.sessionID}\0${row.value.messageID}`)}.json`);
          if (!old || messageIDs.includes(old.value.messageID)) continue;
          const later = prompts.some(row => row.value?.sessionID === tx.rootSessionID && row.value.provisional !== true
            && row.value.reverted !== true && Number.isSafeInteger(row.value.sequence) && row.value.sequence > tx.boundarySequence
            && /^[a-f0-9]{64}$/.test(row.value.fingerprint ?? '') && /^[a-f0-9]{64}$/.test(row.value.candidateHash ?? '')
            && row.key === `prompts/${changeKey(`${row.value.sessionID}\0${row.value.messageID}`)}.json`
            && nativeUsers.some(user => user.id === row.value.messageID && user.sessionID === tx.rootSessionID
              && user.fingerprint === row.value.fingerprint && messageIDs.includes(user.id)));
          if (!later) continue;
          // A writer's transcript IDs are retained in both the selected
          // operation and its published lease. The transaction's exact list,
          // call pointer and canonical prompt bind every exception to the
          // committed revert; a missing or foreign join leaves it unavailable.
          const selected=[];
          for await (const id of store.list(`transactions/${tx.id}/operations`)) selected.push(id);
          if(tx.result.files.length && !selected.length) continue;
          const owned=[];let valid=true;
          for(const id of selected){
            const operationKey=`operations/${changeKey(id)}.json`,operation=await store.get(operationKey),scope=operation?.scope;
            const owner=prompts.find(row=>row.value?.sessionID===scope?.sessionID&&row.value.messageID===scope?.userMessageID
              &&row.value.reverted===true&&row.value.provisional!==true&&row.value.sequence===operation.promptSequence
              &&(row.value.origins?.[tx.rootSessionID]??row.value.sequence)>=tx.boundarySequence&&/^[a-f0-9]{64}$/.test(row.value.fingerprint??'')
              &&/^[a-f0-9]{64}$/.test(row.value.candidateHash??'')&&row.key===`prompts/${changeKey(`${scope.sessionID}\0${row.value.messageID}`)}.json`);
            if(!operation||operation.id!==id||operation.active!==false||!tx.members.includes(scope?.sessionID)||!owner
              ||(operation.origins?.[tx.rootSessionID]??operation.sequence)<tx.boundarySequence
              ||!Number.isSafeInteger(operation.sequence)||operation.sequence<=operation.promptSequence
              ||typeof scope.callID!=='string'||typeof scope.messageID!=='string'||typeof scope.userMessageID!=='string'){valid=false;break;}
            const callKey=`calls/${changeKey(`${scope.sessionID}\0${scope.callID}`)}.json`;
            const pointer=await store.get(callKey);
            const effectScope=Object.fromEntries(['sessionID','messageID','userMessageID','callID'].map(field=>[field,scope[field]]));
            if((pointer?.effect===undefined)!==(pointer?.effectScope===undefined)
              ||pointer?.effectScope!==undefined&&canonicalJSON(pointer.effectScope)!==canonicalJSON(effectScope)){valid=false;break;}
            const leaseKey=typeof pointer?.token==='string'?`leases/${changeKey(pointer.token)}.json`:null;
            const lease=leaseKey?await store.get(leaseKey):null;
            if(!lease||lease.token!==pointer.token||lease.state!=='published'||lease.cleanupPending
              ||lease.result?.operationID!==id||lease.result?.sequence!==operation.sequence||lease.promptSequence!==operation.promptSequence
              ||canonicalJSON(lease.scope)!==canonicalJSON(scope)){valid=false;break;}
            owned.push({operationKey,leaseKey,callKey,scope,owner,effectScope:pointer.effectScope});
          }
          if(!valid)continue;
          const proof = { id:old.value.messageID,sessionID:tx.rootSessionID };
          clipped.set(old.key,[{...proof,paths:['messageID']}]);
          clipped.set(transactionKey,[{...proof,paths:[`targets.${targetIndex}.targetMessageID`,`result.sessions.${targetIndex}.targetMessageID`]}]);
          for(const {operationKey,leaseKey,callKey,scope,owner,effectScope} of owned){
            if(scope.sessionID!==tx.rootSessionID)continue;
            const records=[{id:scope.userMessageID,sessionID:scope.sessionID,paths:['scope.userMessageID']},
              {id:scope.messageID,sessionID:scope.sessionID,paths:['scope.messageID']}];
            clipped.set(operationKey,records);clipped.set(leaseKey,records);
            if(effectScope)clipped.set(callKey,[{id:scope.userMessageID,sessionID:scope.sessionID,paths:['effectScope.userMessageID']},
              {id:scope.messageID,sessionID:scope.sessionID,paths:['effectScope.messageID']}]);
            if(!messageIDs.includes(owner.value.messageID))clipped.set(owner.key,[{id:owner.value.messageID,sessionID:scope.sessionID,paths:['messageID']}]);
          }
        }
      }
      // Per-file content records (documents, revisions, text runs, lease
      // bases) name operations and paths, never sessions or messages, and no
      // check below reads them; on a 13k-file project they were three
      // quarters of a startup scan (4.3 s for three ledgers). Relocation
      // rewrites every record, so it still reads all of them.
      for await (const {key,value:record} of store.records(undefined, relocate ? {} : { include: key => !PER_FILE_RECORD.test(key) })) {
        const pendingID = key.startsWith('transactions/') && record.state === 'prepared' ? record.id : key.startsWith('sessions/') ? record.pending : undefined;
        if (pendingID) {
          // Its sessions stay fenced in the ledger until the coordinator has finished it.
          const txKey = keyForTransaction(pendingID), tx = unfinished && !relocate && txKey ? txKey === key ? record : await store.get(txKey) : null;
          if (tx?.id !== pendingID || tx.state !== 'prepared' || !REVERT_PHASES.has(tx.phase) || !Array.isArray(tx.members)
            || txKey !== key && !tx.members.includes(record.id)) throw bundleFailure('migration_revert_pending');
          if (txKey === key) finding('migration_revert_pending',entry.name,key);
        }
        if (key.startsWith('leases/') && (!['published','cancelled'].includes(record.state) || record.cleanupPending)) throw bundleFailure('bundle_execution_unsettled');
        let shellException, promptException;
        if (key.startsWith('prompts/') && record.provisional !== undefined) {
          const fields = ['sessionID','messageID','sequence','origins','provisional','parentID','fingerprint','candidateHash'];
          const validID = value => typeof value === 'string' && /^[A-Za-z0-9_-]{1,1024}$/.test(value);
          const session = validID(record.sessionID) ? await store.get(`sessions/${changeKey(record.sessionID)}.json`) : null;
          if (record.provisional !== true || Object.keys(record).some(field => !fields.includes(field))
            || !validID(record.messageID) || key !== `prompts/${changeKey(`${record.sessionID}\0${record.messageID}`)}.json`
            || !Number.isSafeInteger(record.sequence) || record.sequence < 1 || record.sequence > meta.sequence
            || !isRecord(record.origins) || Object.entries(record.origins).some(([id,sequence]) => !validID(id) || !Number.isSafeInteger(sequence) || sequence < 0 || sequence > record.sequence)
            || !/^[a-f0-9]{64}$/.test(record.fingerprint ?? '') || !/^[a-f0-9]{64}$/.test(record.candidateHash ?? '')
            || !session || session.id !== record.sessionID || typeof session.directory !== 'string' || !containsPath(meta.directory,session.directory)
            || (session.parentID ?? null) !== record.parentID) throw bundleFailure('bundle_harness_record_invalid');
          const ancestors = new Set();
          for (let id = record.parentID; id;) {
            if (ancestors.has(id)) throw bundleFailure('bundle_harness_record_invalid');
            ancestors.add(id);
            const parent = await store.get(`sessions/${changeKey(id)}.json`);
            if (!parent || parent.id !== id) throw bundleFailure('bundle_harness_record_invalid');
            id = parent.parentID ?? null;
          }
          if (Object.keys(record.origins).some(id => !ancestors.has(id))) throw bundleFailure('bundle_harness_record_invalid');
          // A reservation alone is not a message or permission to execute.
          promptException = [{ id:record.messageID,sessionID:record.sessionID,paths:['messageID'] }];
        } else if (!relocate && key.startsWith('prompts/') && /^[a-f0-9]{64}$/.test(record.fingerprint ?? '')
          && /^[a-f0-9]{64}$/.test(record.candidateHash ?? '') && key === `prompts/${changeKey(`${record.sessionID}\0${record.messageID}`)}.json`) {
          const session = await store.get(`sessions/${changeKey(record.sessionID)}.json`);
          const proof = verifiedContinuations.find(item => /^[a-f0-9]{64}$/.test(item.inboxSha256 ?? '') && item.id === record.messageID
            && session?.id === record.sessionID && typeof session.directory === 'string' && item.sessionID === record.sessionID
            && item.directory === session.directory && containsPath(meta.directory,session.directory) && item.itemProof?.type === 'user'
            && item.itemProof.hash === record.candidateHash && item.admissionFingerprint === record.fingerprint);
          if (proof) promptException = [{ ...proof, paths:['messageID'] }];
        }
        // The lease is already terminal here, so its evidence is history.
        let shellEnded=false;
        const leaseEvidence=key.startsWith('leases/')&&(record.rebootRecovery&&!isRebootRecoveredLease(record)?'bundle_execution_unsettled'
          :(isRebootRecoveredLease(record)||record.executionKind==='process'&&!record.cancelledBeforeStart)
            &&(typeof record.viewDirectory!=='string'||!containsPath(owned.source,record.viewDirectory))?'bundle_execution_path_unknown':null);
        if (leaseEvidence) finding(leaseEvidence,entry.name,key);
        else if (key.startsWith('leases/') && record.executionKind==='process' && !record.cancelledBeforeStart && !isRebootRecoveredLease(record)) {
          const file=path.join(root,path.relative(owned.source,path.dirname(record.viewDirectory)),'termination.json');
          const receipt=await readBundleJSON(file).catch(error=>{if(error.code==='ENOENT')return null;throw error;});
          if (!isRecord(receipt) || receipt.terminated!==true || receipt.confined!==true || !Number.isInteger(receipt.exitCode)
            || typeof receipt.cancelled!=='boolean') finding('bundle_execution_unsettled',entry.name,key);
          else {
          shellEnded=true;
          const session=await store.get(`sessions/${changeKey(record.scope?.sessionID??'')}.json`),shell=record.nativeShellJob;
          const pending=verifiedContinuations.find(proof=>proof.inboxSha256!==null&&proof.sessionID===record.scope?.sessionID&&proof.directory===meta.directory
            &&proof.id===shell?.notificationID&&proof.itemProof?.type==='synthetic'&&proof.itemProof.hash===shell.itemHash&&proof.itemProof.delivery===shell.itemDelivery);
          if(!relocate&&pending&&session&&!session.pending&&session.generation===record.generation&&record.directory===meta.directory
            &&Number.isSafeInteger(record.generation)&&record.generation>=0&&typeof shell.itemHash==='string'&&/^[a-f0-9]{64}$/.test(shell.itemHash)
            &&(shell.deliveredID===undefined||shell.deliveredID===shell.notificationID)&&['queue','steer'].includes(shell.itemDelivery)){shellException=[{...pending,paths:['nativeShellJob.notificationID']}];
            shellPins.push({root,gitDirectory,ref,key,sessionKey:`sessions/${changeKey(record.scope.sessionID)}.json`,file,recordHash:sha256(canonicalJSON(record)),sessionHash:sha256(canonicalJSON(session)),receiptHash:sha256(canonicalJSON(receipt))});
          }
          }
        }
        // The waiting notice of a command that ended: the exact row its lease bound, and a proven end.
        const left=key.startsWith('leases/')&&record.executionKind==='process'&&settledRecord(key,record)
          &&shellNotices.find(row=>row.id===record.nativeShellJob?.notificationID&&row.sessionID===record.scope?.sessionID&&row.directory===meta.directory&&record.directory===meta.directory
            &&row.jobID===record.nativeShellJob.jobID&&row.item.delivery===record.nativeShellJob.itemDelivery&&itemHash(row.item)===record.nativeShellJob.itemHash);
        if (left && shellEnded) leftNotices.add(left.id);
        // Its row stays behind, so the copy's lease says what is true there: accepted, never delivered.
        if (relocate && left && shellEnded) leftWakes.push(left);
        const moved=relocate&&left&&shellEnded?{...record,nativeShellJob:{...record.nativeShellJob,deliveredID:undefined}}:record;
        // A cancelled shell run never delivers its completion notice, so the
        // message ID it reserved for that notice is reported, not required.
        // A notice OpenCode accepted into an archived session's inbox never
        // becomes a message either: a clone leaves exactly that row behind.
        const cancelledShell=record.nativeShellJob;
        if (!shellException && record.state==='cancelled' && isRecord(cancelledShell) && typeof cancelledShell.notificationID==='string'
          && typeof record.scope?.sessionID==='string' && (cancelledShell.deliveredID===undefined
            || cancelledShell.deliveredID===cancelledShell.notificationID && archivedSessionIDs.includes(record.scope.sessionID)
              && Array.isArray(messageIDs) && !messageIDs.includes(cancelledShell.notificationID))) {
          finding('bundle_shell_notice_undelivered',entry.name,key);
          shellException=[{id:cancelledShell.notificationID,sessionID:record.scope.sessionID,paths:['nativeShellJob.notificationID']}];
        }
        // A cancelled-call marker only blocks a late start of that call. It is
        // history, so a message or session it names that is gone is reported.
        const history=Boolean(lost)&&!relocate&&settledRecord(key,record);
        if (history || key.startsWith('cancelled-calls/')) {
          const named={sessions:new Set(),messages:new Set(),messageScopes:new Map()};
          references(record,named,null,history?promptException??shellException??clipped.get(key):undefined,[],/^transactions\/[a-f0-9]{64}\.json$/.test(key));
          const scope=record.scope??record.effectScope, turnUndone=isRecord(scope)&&undone.has(canonicalJSON([scope.sessionID,scope.userMessageID]));
          tombstones.push({ledger:entry.name,key,named,settled:history,notice:history&&(record.state==='cancelled'||record.nativeShellJob?.deliveredID===undefined||leftNotices.has(record.nativeShellJob.notificationID))?record.nativeShellJob?.notificationID:undefined,
            undone:(id,owners)=>turnUndone||[...owners].every(owner=>undone.has(canonicalJSON([owner,id])))});
        } else {
          collected.at={ledger:entry.name,key};
          references(record,collected,null,promptException ?? shellException ?? clipped.get(key),[],/^transactions\/[a-f0-9]{64}\.json$/.test(key));
        }
        if (relocate) store.set(key,await relocateRecord(moved,projectMap,owned,getRegistered));
      }
      // Nor does the copy's session still owe that wake: its controller knows no such command, and
      // everything that releases a hold of the session (undo, redo) would fail on it.
      for (const {sessionID,jobID} of leftWakes.splice(0)) {
        const key=`sessions/${changeKey(sessionID)}.json`,session=await store.get(key),owed=session?.nativeAdmission?.continuations;
        if (Array.isArray(owed)) store.set(key,{...session,nativeAdmission:{...session.nativeAdmission,continuations:owed.filter(item=>item!==`shell.complete:${jobID}`)}});
      }
      if (relocate) await store.commit();
    }
    if (relocate) {
      if (targetRoot !== root) {
        try { await fs.lstat(targetRoot); throw bundleFailure('bundle_harness_relocation_conflict'); }
        catch (error) { if (error.code !== 'ENOENT') throw error; }
        await fs.rename(root,targetRoot);
      }
    }
  }
  if (preservedRefs) for (const expected of preservedRefs.refs) {
    const directory=await mapDirectory(expected.directory,projectMap,getRegistered), root=path.join(storage,changeKey(directory));
    const ref=/^refs\/devryan\/(state|leases\/[a-f0-9-]{36})$/.test(expected.ref)
      ? `refs/devryan/migration/${preservedRefs.checkpointID}/${expected.ref.slice('refs/devryan/'.length)}`:expected.ref;
    const oid=(await git(root,['--git-dir',path.join(root,'git'),'rev-parse','--verify',ref])).toString().trim();
    if (oid!==expected.oid) throw bundleFailure('bundle_harness_reference_lost');
  }
  for (const directory of ['provider-recovery','provider-stream','context']) for (const entry of await entries(path.join(webDataDirectory,'harness',directory))) {
    if (!entry.isFile() || !entry.name.endsWith('.json')) continue;
    const file = path.join(webDataDirectory,'harness',directory,entry.name);
    const exception=!relocate && directory==='provider-recovery' ? verifiedContinuations.filter(proof=>proof.file===file) : [];
    const loaded=exception.length ? await readBundleRecoveryEnvelope(file) : undefined;
    if (exception.length) {
      if (exception.some(proof=>loaded.sha256!==proof.fileSha256) || verifiedFiles.has(file)) throw bundleFailure('bundle_message_reference_lost');
      verifiedFiles.add(file);
    }
    const record=loaded?.envelope ?? await readBundleJSON(file);
    if (!isRecord(record)) throw bundleFailure('bundle_harness_record_invalid');
    collected.at={ledger:directory,key:entry.name};
    references(record,collected,null,exception);
    if (relocate) {
      const next = await relocateRecord(record,projectMap,undefined,getRegistered);
      if (directory === 'context' && record.kind === 'task') {
        // Derived task keys include the canonical directory. Without an exact
        // source scope, leave the candidate closed instead of losing its cache.
        let sourceScope = projectMap.find(row => entry.name === `task_${sha256(`${record.sessionID}:${row.sourceDirectory}`)}.json`);
        if(!sourceScope)sourceScope=[...await getRegistered()].map(directory=>({sourceDirectory:directory,targetDirectory:directory}))
          .find(row => entry.name === `task_${sha256(`${record.sessionID}:${row.sourceDirectory}`)}.json`);
        if (!sourceScope) throw bundleFailure('bundle_context_scope_unknown');
        const targetFile = path.join(path.dirname(file),`task_${sha256(`${record.sessionID}:${sourceScope.targetDirectory}`)}.json`);
        await saveBundleJSON(targetFile,next); if (targetFile !== file)await fs.rm(file);
      } else await saveBundleJSON(file,next);
    }
  }
  for(const pin of shellPins){try{const current=await openLedgerReader(pin.root,pin.gitDirectory,{ref:pin.ref}),record=await current.get(pin.key),session=await current.get(pin.sessionKey);
    if(!record||!session||sha256(canonicalJSON(record))!==pin.recordHash||sha256(canonicalJSON(session))!==pin.sessionHash
      ||sha256(canonicalJSON(await readBundleJSON(pin.file)))!==pin.receiptHash)throw bundleFailure('migration_pending_input_unsupported');
  }catch{throw bundleFailure('migration_pending_input_unsupported');}}
  if (verifiedFiles.size!==new Set(verifiedContinuations.map(proof=>proof.file).filter(Boolean)).size) throw bundleFailure('bundle_message_reference_lost');
  // A result envelope repeats its task's directory and the codec requires the
  // two to match, so both move together; so do the directory-keyed objective checks.
  const relocateLedgerDocument=async document=>{
    const next={...document,tasks:await Promise.all(document.tasks.map(task => relocateRecord(task,projectMap,undefined,getRegistered)))};
    for (const field of ['resultEnvelopes','objectiveChecks']) if (Array.isArray(document[field])) next[field]=await Promise.all(document[field].map(record => relocateRecord(record,projectMap,undefined,getRegistered)));
    return next;
  };
  const ledgerFile = path.join(webDataDirectory,'orchestration','ledger.json'), ledgerTaskIDs=new Set();
  try {
    const ledger = await readBundleJSON(ledgerFile);
    if (!isRecord(ledger) || !Array.isArray(ledger.tasks)) throw bundleFailure('bundle_task_ledger_invalid');
    for (const task of ledger.tasks) {
      if (isRecord(task) && typeof task.taskId === 'string') ledgerTaskIDs.add(task.taskId);
      if (!isRecord(task) || ['starting','running','cancelling'].includes(task.status)) throw bundleFailure('bundle_task_unsettled');
      let canonicalTask = task;
      if (Object.hasOwn(task, 'nativeJobSegments')) {
        try { validateManagedTaskRecord(task); } catch { throw bundleFailure('bundle_managed_job_reference_invalid'); }
        // These private RPC correlations are checked against the native Job table
        // by bundle-managed-jobs, not against canonical conversation messages.
        const { nativeJobSegments: _segments, ...canonical } = task;
        canonicalTask = canonical;
      }
      // A task's messages belong to its child session. A finished task is
      // history, so a session or message it names that is gone is reported.
      const owner=typeof task.childSessionId==='string' ? task.childSessionId : null;
      if (isTerminalManagedTaskStatus(task.status)) {
        const named={sessions:new Set(),messages:new Set(),messageScopes:new Map()};
        references(canonicalTask,named,owner);
        tombstones.push({ledger:'orchestration',key:`tasks/${task.taskId}`,named});
      } else { collected.at={ledger:'orchestration',key:`tasks/${task.taskId}`}; references(canonicalTask,collected,owner); }
    }
    if (relocate) await saveBundleJSON(ledgerFile,await relocateLedgerDocument(ledger));
  } catch (error) { if (error.code !== 'ENOENT') throw error; }
  // Released native-job proofs are finished-task history kept beside the
  // ledger. Their messages belong to the child session, like a ledger task;
  // their private segment correlations are bundle-managed-jobs' to check. A
  // copy of a task the ledger still holds is superseded by that record.
  for (const {file,document,proofs} of await readBundleNativeJobProofs(webDataDirectory,readBundleJSON)) {
    for (const {task} of proofs) {
      if (ledgerTaskIDs.has(task.taskId)) continue;
      const { nativeJobSegments: _segments, ...canonical } = task;
      const named={sessions:new Set(),messages:new Set(),messageScopes:new Map()};
      references(canonical,named,typeof task.childSessionId==='string' ? task.childSessionId : null);
      tombstones.push({ledger:'orchestration',key:`native-job-proofs/${task.taskId}`,named});
    }
    if (relocate) await saveBundleJSON(file,await relocateLedgerDocument(document));
  }
  for (const entry of await entries(path.join(webDataDirectory,'harness','evidence','records'))) {
    if (!entry.isFile() || !entry.name.endsWith('.json')) { finding('bundle_evidence_layout_invalid','evidence',entry.name); continue; }
    const file=path.join(webDataDirectory,'harness','evidence','records',entry.name),record=await readBundleJSON(file);
    if (!isRecord(record) || !['complete','gap'].includes(record.status)) finding('bundle_evidence_unsettled','evidence',entry.name);
    if (!isRecord(record)) continue;
    // Settled evidence is history, like a finished task: a session or message
    // it names that was later deleted is reported, not a reason to refuse launch.
    if (['complete','gap'].includes(record.status)) {
      const named={sessions:new Set(),messages:new Set(),messageScopes:new Map()};
      references(record,named);
      tombstones.push({ledger:'evidence',key:entry.name,named});
    } else { collected.at={ledger:'evidence',key:entry.name}; references(record,collected); }
    if (relocate) await saveBundleJSON(file,await relocateRecord(record,projectMap,undefined,getRegistered));
  }
  if (sessionIDs) for (const id of collected.sessions) if (!sessionIDs.includes(id) && !removed.sessions.has(id)) throw bundleFailure('bundle_session_reference_lost',recordDetail(collected.sessionSources?.get(id)));
  if (messageIDs) for (const id of collected.messages) if (!messageIDs.includes(id)
    && ![...collected.messageScopes.get(id)].every(owner=>owner===null ? removed.messages.has(id) : removed.sessions.has(owner)))
    throw bundleFailure('bundle_message_reference_lost',recordDetail(collected.messageSources?.get(id)));
  if (shellNotices.some(row=>!leftNotices.has(row.id))) throw bundleFailure('migration_pending_input_unsupported');
  const missing={sessions:new Set(),messages:new Set()}, inSource=isRecord(lost)?{sessions:new Set(lost.sessions),messages:new Set(lost.messages)}:null;
  const gone=(kind,code,ids,{ledger,key})=>{
    for(const id of ids){missing[kind].add(id);if(inSource&&!inSource[kind].has(id))throw bundleFailure(code,recordDetail({ledger,key}));}
  };
  const existingSessions=new Set(sessionIDs), existingMessages=new Set(messageIDs);
  // A database that has none of the sessions the settled records name is not the
  // one they were written for: an empty or foreign file, not a few lost rows.
  const settledIDs=tombstones.flatMap(row=>row.settled?[...row.named.sessions].filter(id=>!removed.sessions.has(id)).map(id=>[id,row]):[]);
  if (sessionIDs && settledIDs.length && !settledIDs.some(([id])=>existingSessions.has(id)))
    throw bundleFailure('bundle_session_reference_lost',recordDetail(settledIDs[0][1]));
  for (const row of tombstones) {
    const {ledger,key,named,notice,undone}=row;
    const sessions=sessionIDs?[...named.sessions].filter(id=>!existingSessions.has(id) && !removed.sessions.has(id)):[];
    const messages=messageIDs?[...named.messages].filter(id=>!existingMessages.has(id)
      && ![...named.messageScopes.get(id)].every(owner=>owner===null ? removed.messages.has(id) : removed.sessions.has(owner))):[];
    gone('sessions','bundle_session_reference_lost',sessions,row);gone('messages','bundle_message_reference_lost',messages,row);
    if(sessions.length)finding('bundle_session_reference_lost',ledger,key);
    // Stop drops the queued notice of a background shell it cancels, no notice of an
    // ended one is delivered in this version, and a new
    // prompt after an undo makes OpenCode delete the undone messages: nothing is wrong then.
    const unnoticed=messages.filter(id=>id!==notice), unexplained=unnoticed.filter(id=>!undone?.(id,named.messageScopes.get(id)));
    if(unnoticed.length<messages.length)finding('bundle_shell_notice_undelivered',ledger,key);
    if(unexplained.length<unnoticed.length)finding('bundle_undone_message_removed',ledger,key);
    if(unexplained.length)finding('bundle_message_reference_lost',ledger,key);
  }
  return {refs,sessionReferences:[...collected.sessions].sort(),messageReferences:[...collected.messages].sort(),findings,
    ...(lost?{lost:{sessions:[...missing.sessions].sort(),messages:[...missing.messages].sort()}}:{})};
}
