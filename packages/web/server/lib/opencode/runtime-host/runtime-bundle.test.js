import {NATIVE_BUNDLE_CREDENTIAL_CONTRACT} from './native-bundle-credential-contract.js';
import {claudeKeychainService} from '../claude-credential-projection.js';
import {readRollbackIntentSync} from './bundle-rollback-intent.js';
import {verifyNativeBootMigration} from './native-boot-migration.js';
import {recoveredInputHash} from './native-recovered-input-hash.js';
import {createNativeRecoveredInputOwner} from './native-recovered-input.js';
import { afterAll, afterEach, expect, onTestFinished, test, vi } from 'vitest';
import fs from 'node:fs/promises';
import fsSync from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFile, spawn } from 'node:child_process';
import { promisify } from 'node:util';
import { resolveSqliteDriver } from '../sqlite-driver.js';
import { verifyBundleOwnedContinuations } from './bundle-owned-continuations.js';
import { inspectBundleHarness } from './bundle-harness-integrity.js';
import { buildV2PromptContent, buildV2PromptFingerprint, buildDevryanPromptMetadata } from '../v2/admission.js';
import { withCrossProcessFileLock } from '../../../../../harness-runtime/lib/atomic-file.js';
import { createRuntimeBundleStore, readRuntimeBundleDescriptor } from './runtime-bundle.js';
import { assertNoPendingMigration, assertBundlePendingInput, verifyMigrationReferences, sha256,canonicalJSON, readBundleRows, saveBundleRows, saveBundleJSON } from './bundle-migration-inventory.js';
import { readRuntimeBundleBinding, getRuntimeHome } from './runtime-bundle-binding.js';
import { git } from '../../../../../harness-runtime/lib/session-changes-git.js';
import { ledgerHosts } from '../../../../../harness-runtime/test/ledger-hosts.js';
import { openChangeStore, changeKey } from '../../../../../harness-runtime/lib/session-changes-store.js';
import { createMigrationFixture, assertMigratedFixture } from '../../../../../../scripts/opencode-v2-native/migration-fixture.mjs';
import { inspectNativeCloneLayout, REVIEWED_NATIVE_CLONE_RELEASES, reviewedNativeCloneSourceLayout } from './native-bundle-compatibility.js';
import { nativeUpgradeBundleID } from './runtime-bundle-lifecycle.js';
import { readStartupBundleUpgradeFailure, recordStartupBundleUpgradeFailure } from './bundle-startup-upgrade-status.js';
import { TARGET_OPENCODE_VERSION } from '../version-policy.js';
import { executionArtifacts } from '../execution-artifacts.js';
import { BUNDLE_DOCUMENT_MAX_BYTES } from './bundle-document-limits.js';
import { readStartupFindings, recordStartupFindings, resetStartupFindings, startupNotices } from './startup-notices.js';
import { NATIVE_MANAGED_SUBAGENT_JOB_CONTRACT } from './native-managed-job-contract.js';
import { createManagedTaskRecord } from '../../../../../orchestration-runtime/contract.js';
import { createManagedTaskResultEnvelope } from '../../../../../orchestration-runtime/result-envelope.js';
import { AGED_PROFILE_SCENARIO_NAMES, AGED_PROFILE_SOURCE_BUNDLE_ID, agedFindingRows, recoverAgedCursorIntents, seedAgedNativeDatabase, writeAgedProfile } from '../../../../../../scripts/opencode-v2-native/aged-profile-fixture.mjs';

// Every prepared row: inline immutable rows plus the hash-bound data sidecar.
const preparedRows=async file=>{const manifest=JSON.parse(await fs.readFile(file,'utf8'));
 return [...manifest.immutableFiles,...await readBundleRows(path.join(path.dirname(file),'prepared-files.ndjson'),manifest.dataFiles)];};
const execute=promisify(execFile), roots=[];
// Git and SQLite fixtures need headroom on hosted macOS runners.
vi.setConfig({testTimeout:30_000});
// Store composition seam; native-bundle-credentials.test.ts exercises the
// original Credential/Database/KV operations against disposable native stores.
const emptyCredentialSnapshot={protocol:NATIVE_BUNDLE_CREDENTIAL_CONTRACT,credentials:[],refreshBlockState:null,claudeLifecycle:null};
const captureCredentials=async()=>({protocol:NATIVE_BUNDLE_CREDENTIAL_CONTRACT,status:'captured',snapshot:emptyCredentialSnapshot,sha256:sha256(canonicalJSON(emptyCredentialSnapshot))});
const reconciledCredentials=async({credentialBinding})=>({status:'reconciled',credentialReceipt:{protocol:NATIVE_BUNDLE_CREDENTIAL_CONTRACT,status:'projected',...credentialBinding,appliedSha256:credentialBinding.sourceSha256}});
// Build-once, execute-many: the legacy fixture (two Git repositories, a SQLite
// database, config sentinels) is immutable setup, so it is created once per file
// and every test gets a copy-on-write clone at the SAME path. Identical paths keep
// every embedded absolute path, hash and Git ref valid, and let one warm Bun worker
// (constant launch environment) run all migrations instead of a cold process each.
let seedTemplate,migrationRequests=0,worker;
// APFS clone on macOS (-c); GNU cp -a elsewhere. Both keep modes and timestamps, which snapshot fingerprints include.
const cloneTree=async(from,to)=>{try{await execute('/bin/cp',['-cpR',from,to]);}catch{await fs.rm(to,{recursive:true,force:true});await execute('cp',['-a',from,to]);}};
async function seededRoot(){
  if(!seedTemplate){
    const parent=path.resolve(import.meta.dirname,'../../../../../../.cache/v2-validation');
    await fs.mkdir(parent,{recursive:true});
    const base=await fs.realpath(await fs.mkdtemp(path.join(parent,'runtime-bundle-')));
    const pristine=`${base}-pristine`;
    const seed=await createMigrationFixture({root:base});
    await cloneTree(base,pristine);
    seedTemplate={base,pristine,seed,used:false};
  }
  const {base,pristine,seed}=seedTemplate;
  if(seedTemplate.used){await fs.rm(base,{recursive:true,force:true});await cloneTree(pristine,base);}
  seedTemplate.used=true;
  return {root:base,seed:structuredClone(seed)};
}
function migrationWorker(env){
  if(worker?.alive)return worker;
  const child=spawn('bun',[path.join(import.meta.dirname,'migration-test-worker.mjs'),path.join(import.meta.dirname,'migration-mode.ts')],{env,stdio:['pipe','pipe','ignore']});
  const pending=new Map();let nextID=0,buffer='',ready;
  const handle={alive:true,child,
    ready:new Promise((resolve,reject)=>{ready=resolve;child.once('error',reject);}),
    async run(requestFile){
      await handle.ready;
      return new Promise((resolve,reject)=>{
        if(!handle.alive)return reject(Error('migration worker exited'));
        const id=++nextID;pending.set(id,{resolve,reject});
        child.stdin.write(JSON.stringify({id,requestFile})+'\n');
      });
    }};
  child.stdout.setEncoding('utf8');
  child.stdout.on('data',chunk=>{
    buffer+=chunk;
    for(let index=buffer.indexOf('\n');index>=0;index=buffer.indexOf('\n')){
      const line=buffer.slice(0,index);buffer=buffer.slice(index+1);
      if(line==='ready'){ready();continue;}
      const message=JSON.parse(line),entry=pending.get(message.id);pending.delete(message.id);
      if(message.ok)entry.resolve();else entry.reject(Error(message.error));
    }
  });
  child.once('exit',()=>{handle.alive=false;for(const entry of pending.values())entry.reject(Error('migration worker exited'));pending.clear();});
  worker=handle;return handle;
}
afterAll(async()=>{
  worker?.child.kill();
  if(seedTemplate)await Promise.all([seedTemplate.base,seedTemplate.pristine].map(directory=>fs.rm(directory,{recursive:true,force:true})));
});
afterEach(async () => { await Promise.all(roots.splice(0).map(root=>fs.rm(root,{recursive:true,force:true}))); });
async function fixture({ compiledContracts = ['devryan.bundle.credential-owners/2',NATIVE_BUNDLE_CREDENTIAL_CONTRACT] } = {}) {
  const {root,seed}=await seededRoot(); roots.push(root);
  const artifacts=path.join(root,'artifacts'); await fs.mkdir(artifacts);
  const controllerBinary=path.join(artifacts,'DevRyan-controller'), writerBinary=path.join(artifacts,'DevRyan-writer');
  await fs.writeFile(controllerBinary,'unit-test artifact bytes\n'); await fs.writeFile(writerBinary,'unit-test writer bytes\n');
  const artifactManifestPath=path.join(artifacts,'manifest.json'); await fs.writeFile(artifactManifestPath,JSON.stringify({schema:1,...(compiledContracts===null?{}:{compiledContracts}),files:await Promise.all([controllerBinary,writerBinary].map(async file=>({path:path.basename(file),sha256:sha256(await fs.readFile(file)),size:(await fs.stat(file)).size,mode:(await fs.stat(file)).mode&0o777}))),inputs:{reviewedPlugins:[]}})+'\n');
  const reviewedNativeConfigPath=path.join(artifacts,'reviewed-native.json'), reviewedPluginManifestPath=path.join(artifacts,'reviewed-plugins.json');
  await fs.writeFile(reviewedNativeConfigPath,JSON.stringify({schema:1,configuration:{},catalogRequirements:{agents:[],plugins:[],tools:[],models:[]},
    locations:seed.projectMap.map(map=>({directory:map.targetDirectory,readRoots:[map.targetDirectory],protectedRoots:[]}))}));
  await fs.writeFile(reviewedPluginManifestPath,'{"schema":1,"plugins":[]}');
  const launchArtifacts={controllerBinary,writerBinary,artifactManifestPath,artifactManifestSha256:sha256(await fs.readFile(artifactManifestPath)),reviewedNativeConfigPath,reviewedPluginManifestPath};
  const sourceLaunch={opencodeDatabasePath:seed.sourceLaunch.opencodeDatabasePath,webDataDirectory:seed.sourceLaunch.webDataDirectory,webConfigDirectory:seed.sourceLaunch.webConfigDirectory,opencodeConfigDirectory:seed.sourceLaunch.opencodeConfigDirectory,global:{home:seed.sourceLaunch.global.home}};
  const controlRoot=path.join(root,'control'), checkpoints=[];
  let store;
  const withQuiescedSource=async (source,action,bundlesRoot=controlRoot) => {
    const descriptor=source.kind==='legacy' ? {generation:1,launch:source.launch}:JSON.parse(await fs.readFile(path.join(bundlesRoot,'bundles',source.bundleID,'descriptor.json'),'utf8'));
    // This fixture owns no live controller or scheduler. Its source SQLite
    // writer is closed by createMigrationFixture before this exclusive span.
    const checkpoint={checkpointID:`checkpoint_${checkpoints.length+1}`,ownerID:source.kind==='bundle'?source.bundleID:'fixture-offline-owner',generation:descriptor.generation,
      databasePath:descriptor.launch.opencodeDatabasePath,webDataDirectory:descriptor.launch.webDataDirectory,
      webConfigDirectory:descriptor.launch.webConfigDirectory,opencodeConfigDirectory:descriptor.launch.opencodeConfigDirectory,settledAt:Date.now()};
    checkpoints.push(checkpoint);let copying=true;
    const instanceID='00000000-0000-4000-8000-000000000001';
    const receipt={terminated:true,confined:true,cancelled:false,exitCode:0};
    const receiptPath=path.join(path.dirname(descriptor.launch.opencodeDatabasePath),'..','.native-controller',instanceID,'termination.json');
    await fs.mkdir(path.dirname(receiptPath),{recursive:true,mode:0o700});await fs.writeFile(receiptPath,JSON.stringify(receipt),{mode:0o600});
    // Constructor fixture only: tests do not claim real OS settlement.
    const settlement={host:{pid:1000001,startIdentity:'fixture original host'},controller:{pid:1000002,startIdentity:'fixture original controller',instanceID,code:0,signal:null,receipt:{path:receiptPath,...receipt},receiptSha256:sha256(canonicalJSON(receipt))},credentialDrained:true,storesDrained:true,registries:[{name:'managed-opencode-processes.json',sha256:null},{name:'managed-native-provider-processes.json',sha256:null}]};
    try{return await action(checkpoint,{settlement,assertHeld:async()=>{if(!copying)throw Error('fixture_checkpoint_expired');}});}finally{copying=false;}
  };
  const runMigration=async request => {
    const requestFile=path.join(root,'migration-request-'+(++migrationRequests)+'.json'); await fs.writeFile(requestFile,JSON.stringify(request));
    await migrationWorker(seed.environment).run(requestFile);
    return JSON.parse(await fs.readFile(request.receiptPath,'utf8'));
  };
  // These tests exercise copied stores with dummy executable bytes. Actual
  // package qualification uses the strict production verifier, never this seam.
  const verifyArtifacts=async ({generation,launch})=>{
    expect(generation).toBe(2);
    expect(launch.controllerBinary).toBe(controllerBinary);
    expect(launch.writerBinary).toBe(writerBinary);
    expect(launch.artifactManifestPath).toBe(artifactManifestPath);
    expect(launch.artifactManifestSha256).toBe(sha256(await fs.readFile(artifactManifestPath)));
    return {manifest:JSON.parse(await fs.readFile(artifactManifestPath,'utf8'))};
  };
  store=createRuntimeBundleStore({controlRoot,withQuiescedSource,runMigration,verifyArtifacts,captureCredentials});
  const baselineInput={bundleID:'baseline',generation:2,source:{kind:'legacy',launch:sourceLaunch},projectMap:seed.projectMap,auxiliary:{kind:'absent'},launchArtifacts};
  return {root,seed,controlRoot,store,baselineInput,launchArtifacts,checkpoints,withQuiescedSource,runMigration,verifyArtifacts};
}
test('verification hands its checked artifacts to the loader without extending the wire result',async()=>{
 const f=await fixture();await f.store.prepare(f.baselineInput);
 let artifacts;
 const store=createRuntimeBundleStore({controlRoot:f.controlRoot,withQuiescedSource:f.withQuiescedSource,runMigration:f.runMigration,
  verifyArtifacts:async input=>{const checked=await f.verifyArtifacts(input);artifacts={...checked,manifestPath:input.launch.artifactManifestPath};return artifacts;}});
 const verified=await store.verify({bundleID:'baseline',phase:'resume'});
 expect(verified.artifacts).toBe(artifacts);
 expect(Object.keys(verified)).toEqual(['descriptor','phase','integrity','admission']);
 expect(JSON.parse(JSON.stringify(verified))).not.toHaveProperty('artifacts');
});

test('actual bundle resume preserves native tasks without treating private job correlations as canonical message references',async()=>{
 const f=await fixture({compiledContracts:['devryan.bundle.credential-owners/2',NATIVE_BUNDLE_CREDENTIAL_CONTRACT,NATIVE_MANAGED_SUBAGENT_JOB_CONTRACT]});
 const baseline=await f.store.prepare(f.baselineInput),directory=baseline.projectMap[0].targetDirectory;
 const tasks=['accepted','reserved'].map((state,index)=>({...createManagedTaskRecord({taskId:`dvr_task_native_resume_${index}`,idempotencyKey:`native-resume-${index}`,
   rootSessionId:'ses_migration_root_1',childSessionId:'ses_migration_child_1',parentTaskId:null,priorTaskId:null,directory,
   mode:'orchestrator',sequence:index+1,providerId:'sim',modelId:'m1',agent:'fixer',variant:null,label:'Native resume',prompt:'Owned fixture work',
   attempt:1,executionKind:'start',createdAt:1,timeoutAt:null,executionBackend:'native-job',nativeJobSegments:[{
     jobID:`dvr_job_${String(index+1).repeat(32)}`,notificationID:`msg_private_notice_${index}`,
     messageID:index===0?'msg_ses_migration_child_1_user':'msg_never_accepted',state,completion:'done'}]}),status:'interrupted',finishedAt:2}));
 const ledger={version:1,tasks,resultEnvelopes:tasks.map((task,index)=>createManagedTaskResultEnvelope(task,{sequence:index+1,createdAt:2,resumable:true}))};
 tasks[0].nativeJobSegments[0].completion='pending';
 const raw=resolveSqliteDriver().open(baseline.launch.opencodeDatabasePath),segment=tasks[0].nativeJobSegments[0];
 try{raw.prepare('INSERT INTO job (notification_id,id,session_id,child_session_id,kind,title,status,recovery,time_created,time_updated) VALUES (?,?,?,?,?,?,?,?,?,?)')
   .run(segment.notificationID,segment.jobID,tasks[0].rootSessionId,tasks[0].childSessionId,'subagent',tasks[0].taskId,'running',
     JSON.stringify({kind:'subagent',parentSessionID:tasks[0].rootSessionId,childSessionID:tasks[0].childSessionId,agent:'fixer',description:tasks[0].taskId}),1,2);
 }finally{raw.close();}
 const ledgerFile=path.join(baseline.launch.webDataDirectory,'orchestration','ledger.json');
 await fs.mkdir(path.dirname(ledgerFile),{recursive:true});const bytes=JSON.stringify(ledger);await fs.writeFile(ledgerFile,bytes);
 resetStartupFindings();await expect(f.store.verify({bundleID:'baseline',phase:'resume'})).resolves.toMatchObject({integrity:'verified'});
 expect(readStartupFindings().filter(row=>row.key?.startsWith('tasks/dvr_task_native_resume_'))).toEqual([]);
 expect(await fs.readFile(ledgerFile,'utf8')).toBe(bytes);
 tasks[0].canonicalRefs=[{type:'message',messageID:'msg_missing_canonical'}];
 await fs.writeFile(ledgerFile,JSON.stringify(ledger));resetStartupFindings();await f.store.verify({bundleID:'baseline',phase:'resume'});
 expect(readStartupFindings()).toContainEqual(expect.objectContaining({code:'bundle_message_reference_lost',key:'tasks/dvr_task_native_resume_0'}));
 tasks[0].nativeJobSegments[0].foreignReference='msg_not_a_private_segment_field';await fs.writeFile(ledgerFile,JSON.stringify(ledger));
 await expect(f.store.verify({bundleID:'baseline',phase:'resume'})).rejects.toMatchObject({code:'bundle_managed_job_reference_invalid'});
});

test('original store clone forwards captured native enrollment authority without copying the dedicated account',async()=>{
 const f=await fixture(),baseline=await f.store.prepare(f.baselineInput);
 await f.store.select({bundleID:'baseline',expectedRevision:0});
 const enrollmentID='00000000-0000-4000-8000-000000000001';
 const directory=path.join(f.controlRoot,'claude-enrollments',enrollmentID);
 await fs.mkdir(path.dirname(directory),{mode:0o700});await fs.mkdir(directory,{mode:0o700});
 const profile={id:'devryan-'+enrollmentID,type:'claude-max',claudeConfigDir:directory,keychainService:claudeKeychainService(directory,baseline.launch.global.home),credentialPolicy:'access-only'};
 const profiles=path.join(baseline.launch.global.home,'.config/meridian/profiles.json');
 await fs.mkdir(path.dirname(profiles),{recursive:true});await fs.writeFile(profiles,JSON.stringify([profile]));
 // Any attempted external token copy/read would fail. Native capture is the
 // original constructor seam; actual KV/credential tests own its authority.
 await fs.symlink('/never/read/enrollment-credentials',path.join(directory,'.credentials.json'));
 const snapshot={...emptyCredentialSnapshot,claudeLifecycle:{protocol:'devryan.claude-lifecycle/1',revision:1,accounts:[{profileID:profile.id,service:profile.keychainService,configDirectory:directory,enrollmentID,generation:'original-generation',grantFingerprint:'a'.repeat(64),recordFingerprint:'b'.repeat(64)}],unresolved:[]}};
 const captured={protocol:NATIVE_BUNDLE_CREDENTIAL_CONTRACT,status:'captured',snapshot,sha256:sha256(canonicalJSON(snapshot))};
 const store=createRuntimeBundleStore({controlRoot:f.controlRoot,withQuiescedSource:f.withQuiescedSource,runMigration:f.runMigration,verifyArtifacts:f.verifyArtifacts,captureCredentials:async()=>captured});
 const candidate=await store.prepare({...f.baselineInput,bundleID:'enrolled',source:{kind:'bundle',bundleID:'baseline'}});
 expect(JSON.parse(await fs.readFile(path.join(candidate.launch.global.home,'.config/meridian/profiles.json'),'utf8'))).toEqual([profile]);
 expect((await fs.lstat(path.join(directory,'.credentials.json'))).isSymbolicLink()).toBe(true);
 const selected=await store.select({bundleID:'enrolled',expectedRevision:1});expect(selected.selectedBundleID).toBe('enrolled');
 const clone=JSON.parse(await fs.readFile(path.join(f.controlRoot,'bundles/enrolled/sources/clone.json'),'utf8'));
 expect(clone.sourceCredentialSha256).toBe(captured.sha256);
});
test('coherent legacy copy selects and rolls back existing bundles without the new clone capability',async () => {
  const f=await fixture({compiledContracts:[NATIVE_BUNDLE_CREDENTIAL_CONTRACT]}), original=sha256(await fs.readFile(f.seed.sourceLaunch.opencodeDatabasePath));
  const baseline=await f.store.prepare(f.baselineInput);
  const candidate=await f.store.prepare({...f.baselineInput,bundleID:'candidate',generation:2});
  await assertMigratedFixture({fixture:f.seed,descriptor:candidate});
  expect(sha256(await fs.readFile(f.seed.sourceLaunch.opencodeDatabasePath))).toBe(original);
  expect(await fs.readFile(path.join(candidate.launch.webConfigDirectory,'settings.json'),'utf8')).toContain('fixture-web-only');
  expect(await fs.readFile(path.join(candidate.launch.opencodeConfigDirectory,'opencode.json'),'utf8')).toContain('fixture-native-only');
  expect(candidate.launch.global.config).toBe(candidate.launch.opencodeConfigDirectory);
  await f.store.select({bundleID:'baseline',expectedRevision:0});
  const selected=await f.store.select({bundleID:'candidate',expectedRevision:1});
  expect(readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:f.controlRoot}).descriptor.generation).toBe(2);
  expect((await f.store.readSelected()).descriptor.bundleID).toBe('candidate');
  await expect(f.store.select({bundleID:'candidate',expectedRevision:0})).rejects.toMatchObject({code:'bundle_selection_revision_conflict'});
  const db=resolveSqliteDriver().open(candidate.launch.opencodeDatabasePath);
  const rootSession=f.seed.expected.sessions.find(row=>!row.parentID).id;
  db.prepare('UPDATE session_v2 SET metadata=? WHERE id=?').run('{"ownedAfterActivation":true}',rootSession);
  db.close();
  await fs.writeFile(path.join(candidate.launch.webDataDirectory,'candidate-created.txt'),'retained candidate work\n');
  expect((await f.store.verify({bundleID:'candidate',phase:'resume'})).integrity).toBe('verified');
  await expect(f.store.verify({bundleID:'candidate',phase:'prepared'})).rejects.toMatchObject({code:'bundle_snapshot_changed'});
  await expect(f.store.rollback({targetBundleID:'baseline',expectedRevision:selected.revision})).rejects.toMatchObject({code:'bundle_rollback_reconciliation_required'});
  expect((await f.store.readSelected()).descriptor.bundleID).toBe('candidate');
  expect(await fs.readFile(path.join(candidate.launch.webDataDirectory,'candidate-created.txt'),'utf8')).toBe('retained candidate work\n');
  expect(baseline.launch.opencodeDatabasePath).not.toBe(f.seed.sourceLaunch.opencodeDatabasePath);
  let reconciledCandidate;
  const resolver=createRuntimeBundleStore({controlRoot:f.controlRoot,withQuiescedSource:f.withQuiescedSource,runMigration:f.runMigration,verifyArtifacts:f.verifyArtifacts,
    captureCredentials,reconcileRollback:async input=>{reconciledCandidate=input.candidate.bundleID;return reconciledCredentials(input);}});
  const recovered=await resolver.rollback({targetBundleID:'baseline',expectedRevision:selected.revision});
  expect(reconciledCandidate).toBe('candidate'); expect(recovered.selection.previousBundleID).toBe('candidate');
  expect(recovered.selection.reconciliationRequired).toBe(false);
  expect(readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:f.controlRoot}).descriptor.generation).toBe(2);
});
test.each([
 ['missing',null],['empty',[]],['historical',['devryan-v2-clone/1','devryan.bundle.credentials/1','devryan.bundle.credential-owners/1']],
 ['foreign',['other.bundle.credential-owners/2']],['prefix',['devryan.bundle.credential-owners/20']],
])('new V2 clones refuse %s target capability before checkpoint or copy even for the same manifest',async(_name,compiledContracts)=>{
 const f=await fixture({compiledContracts});await f.store.prepare(f.baselineInput);await f.store.select({bundleID:'baseline',expectedRevision:0});
 const before=await fs.readFile(path.join(f.controlRoot,'selection.json')),checkpoints=f.checkpoints.length;
 await expect(f.store.prepare({...f.baselineInput,bundleID:'rejected',source:{kind:'bundle',bundleID:'baseline'}}))
  .rejects.toMatchObject({code:'bundle_credential_owner_unsupported'});
 expect(f.checkpoints).toHaveLength(checkpoints);
 expect(await fs.readFile(path.join(f.controlRoot,'selection.json'))).toEqual(before);
 await expect(fs.stat(path.join(f.controlRoot,'bundles','rejected'))).rejects.toMatchObject({code:'ENOENT'});
});
test('new V2 clones refuse a different historical target before compatibility, checkpoint or copy',async()=>{
 const f=await fixture();await f.store.prepare(f.baselineInput);await f.store.select({bundleID:'baseline',expectedRevision:0});
 const targetManifest={schema:1,compiledContracts:['devryan-v2-clone/1','devryan.bundle.credentials/1']};
 const artifactManifestPath=path.join(f.root,'artifacts','historical-manifest.json');await fs.writeFile(artifactManifestPath,JSON.stringify(targetManifest)+'\n');
 const targetArtifacts={...f.launchArtifacts,artifactManifestPath,artifactManifestSha256:sha256(await fs.readFile(artifactManifestPath))};
 const checkpoints=f.checkpoints.length;let compatibilityCalls=0;
 const store=createRuntimeBundleStore({controlRoot:f.controlRoot,withQuiescedSource:f.withQuiescedSource,runMigration:f.runMigration,captureCredentials,
  verifyArtifacts:async({generation,launch})=>{expect(generation).toBe(2);expect(launch).toBe(targetArtifacts);return {manifest:targetManifest};},
  verifyV2Compatibility:async()=>{compatibilityCalls++;throw Error('Incompatible consumer must be refused first');}});
 await expect(store.prepare({...f.baselineInput,bundleID:'rejected',source:{kind:'bundle',bundleID:'baseline'},launchArtifacts:targetArtifacts}))
  .rejects.toMatchObject({code:'bundle_credential_owner_unsupported'});
 expect(compatibilityCalls).toBe(0);expect(f.checkpoints).toHaveLength(checkpoints);
 expect((await f.store.readSelected()).descriptor.bundleID).toBe('baseline');
 await expect(fs.stat(path.join(f.controlRoot,'bundles','rejected'))).rejects.toMatchObject({code:'ENOENT'});
});
test('new V2 clones use the verified result, never a capability claim in the caller or raw manifest',async()=>{
 const f=await fixture();await f.store.prepare(f.baselineInput);await f.store.select({bundleID:'baseline',expectedRevision:0});
 const checkpoints=f.checkpoints.length;
 expect(JSON.parse(await fs.readFile(f.launchArtifacts.artifactManifestPath,'utf8')).compiledContracts).toContain('devryan.bundle.credential-owners/2');
 const store=createRuntimeBundleStore({controlRoot:f.controlRoot,withQuiescedSource:f.withQuiescedSource,runMigration:f.runMigration,captureCredentials,
  verifyArtifacts:async input=>{await f.verifyArtifacts(input);return {manifest:{compiledContracts:[]}};}});
 await expect(store.prepare({...f.baselineInput,bundleID:'rejected',source:{kind:'bundle',bundleID:'baseline'},
  launchArtifacts:{...f.launchArtifacts,compiledContracts:['devryan.bundle.credential-owners/2']}})).rejects.toMatchObject({code:'bundle_credential_owner_unsupported'});
 expect(f.checkpoints).toHaveLength(checkpoints);
 await expect(fs.stat(path.join(f.controlRoot,'bundles','rejected'))).rejects.toMatchObject({code:'ENOENT'});
});
test('a verified current target clones an old source and rollback retains the original artifact and candidate work',async()=>{
 const f=await fixture({compiledContracts:['devryan-v2-clone/1','devryan.bundle.credentials/1']});
 const baseline=await f.store.prepare(f.baselineInput);await f.store.select({bundleID:'baseline',expectedRevision:0});
 const originalPrepared=await fs.readFile(baseline.preparedManifestPath),originalDescriptor=await fs.readFile(path.join(f.controlRoot,'bundles','baseline','descriptor.json'));
 const targetManifest={...JSON.parse(await fs.readFile(f.launchArtifacts.artifactManifestPath,'utf8')),
  compiledContracts:['devryan-v2-clone/1',NATIVE_BUNDLE_CREDENTIAL_CONTRACT,'devryan.bundle.credential-owners/2']};
 const artifactManifestPath=path.join(f.root,'artifacts','current-manifest.json');await fs.writeFile(artifactManifestPath,JSON.stringify(targetManifest)+'\n');
 const targetArtifacts={...f.launchArtifacts,artifactManifestPath,artifactManifestSha256:sha256(await fs.readFile(artifactManifestPath))};
 const verified=[];
 const store=createRuntimeBundleStore({controlRoot:f.controlRoot,withQuiescedSource:f.withQuiescedSource,runMigration:f.runMigration,captureCredentials,reconcileRollback:reconciledCredentials,
  verifyArtifacts:async input=>{
   verified.push(input.launch.artifactManifestSha256);
   if(input.launch.artifactManifestPath!==artifactManifestPath)return f.verifyArtifacts(input);
   expect(input.generation).toBe(2);expect(input.launch.controllerBinary).toBe(targetArtifacts.controllerBinary);expect(input.launch.writerBinary).toBe(targetArtifacts.writerBinary);
   expect(input.launch.artifactManifestSha256).toBe(sha256(await fs.readFile(artifactManifestPath)));return {manifest:targetManifest};
  },verifyV2Compatibility:async({source,artifacts})=>({status:'compatible',binding:{protocol:'devryan-v2-clone/1',sourceBundleID:source.bundleID,
   sourceManifestSha256:source.launch.artifactManifestSha256,targetManifestSha256:artifacts.artifactManifestSha256}})});
 const candidate=await store.prepare({...f.baselineInput,bundleID:'current',source:{kind:'bundle',bundleID:'baseline'},launchArtifacts:targetArtifacts});
 expect(verified[0]).toBe(targetArtifacts.artifactManifestSha256);
 await store.select({bundleID:'current',expectedRevision:1});await fs.writeFile(path.join(candidate.launch.webDataDirectory,'candidate-work.txt'),'retained');
 const before=f.checkpoints.length;await expect(store.rollback({targetBundleID:'baseline',expectedRevision:2})).rejects.toMatchObject({code:'bundle_credential_contract_incompatible'});expect(f.checkpoints).toHaveLength(before);expect((await store.readSelected()).descriptor.bundleID).toBe('current');
 expect(baseline.sourceBundleID).toBeUndefined();expect(baseline.launch.artifactManifestSha256).toBe(f.launchArtifacts.artifactManifestSha256);
 expect(await fs.readFile(baseline.preparedManifestPath)).toEqual(originalPrepared);
 expect(await fs.readFile(path.join(f.controlRoot,'bundles','baseline','descriptor.json'))).toEqual(originalDescriptor);
 expect(await fs.readFile(path.join(candidate.launch.webDataDirectory,'candidate-work.txt'),'utf8')).toBe('retained');
 expect((await store.verify({bundleID:'baseline',phase:'resume'})).integrity).toBe('verified');
});
test('a selected V2 source clones its current database, settings and globals without rerunning V1 import',async()=>{
 const f=await fixture(),baseline=await f.store.prepare(f.baselineInput);await f.store.select({bundleID:'baseline',expectedRevision:0});
 const db=resolveSqliteDriver().open(baseline.launch.opencodeDatabasePath);
 const rootSession=f.seed.expected.sessions.find(row=>!row.parentID).id;
 db.prepare('UPDATE session_v2 SET metadata=? WHERE id=?').run('{"nativeV2AfterImport":true}',rootSession);
 db.prepare('INSERT INTO session_message(id,session_id,type,seq,data,time_created,time_updated) VALUES(?,?,?,?,?,?,?)')
  .run('msg_current_native',rootSession,'user',100,JSON.stringify({text:'Current native work',time:{created:1}}),1,1);
 db.prepare('INSERT INTO session_message(id,session_id,type,seq,data,time_created,time_updated) VALUES(?,?,?,?,?,?,?)')
  .run('msg_current_native_assistant',rootSession,'assistant',101,JSON.stringify({agent:'orchestrator',model:{providerID:'devryan-smoke',id:'smoke-write'},content:[{type:'text',text:'Current native complete'}],finish:'stop',time:{created:2,completed:3}}),2,3);db.close();
 await fs.writeFile(path.join(baseline.launch.webDataDirectory,'settings.json'),'{"themeId":"current-v2"}');
 await fs.writeFile(path.join(baseline.launch.global.state,'owned-current.json'),'current state');
 const before=sha256(await fs.readFile(baseline.launch.opencodeDatabasePath));
 const copied=await f.store.prepare({...f.baselineInput,bundleID:'successor',source:{kind:'bundle',bundleID:'baseline'}});
 expect(copied.sourceBundleID).toBe('baseline');expect(copied.checkpoint.generation).toBe(2);
 const target=resolveSqliteDriver().open(copied.launch.opencodeDatabasePath,{readonly:true});
 expect(JSON.parse(target.prepare('SELECT metadata FROM session_v2 WHERE id=?').get(rootSession).metadata)).toEqual({nativeV2AfterImport:true});
 expect(target.prepare('SELECT id FROM session_message WHERE id=?').get('msg_current_native').id).toBe('msg_current_native');target.close();
 expect(await fs.readFile(path.join(copied.launch.global.state,'owned-current.json'),'utf8')).toBe('current state');
 expect(JSON.parse(await fs.readFile(path.join(copied.launch.webDataDirectory,'settings.json'),'utf8'))).toEqual({themeId:'current-v2'});
 expect(sha256(await fs.readFile(baseline.launch.opencodeDatabasePath))).toBe(before);
 await f.store.select({bundleID:'successor',expectedRevision:1});
 expect((await f.store.verify({bundleID:'successor',phase:'resume'})).integrity).toBe('verified');
 const receiptBytes=await fs.readFile(copied.migrationReceiptPath);
 await expect(verifyNativeBootMigration({bundleID:copied.bundleID,databasePath:copied.launch.opencodeDatabasePath,manifestSha256:copied.launch.artifactManifestSha256,
  migrationEvidence:{path:copied.migrationReceiptPath,sha256:sha256(receiptBytes),clone:{preparedManifestPath:copied.preparedManifestPath,preparedManifestSha256:sha256(await fs.readFile(copied.preparedManifestPath))}}})).resolves.toMatchObject({bundleID:'baseline'});
});
// The bundle tree in walk order, as the store's own manifest lists it.
const treeOrder=async(root,relative='')=>{const rows=[];
 for(const entry of (await fs.readdir(path.join(root,relative),{withFileTypes:true})).sort((a,b)=>a.name.localeCompare(b.name))){
  const name=relative?relative+'/'+entry.name:entry.name;
  if(entry.isDirectory())rows.push(...await treeOrder(root,name));else rows.push(name);}
 return rows;};
test('sealed bundle documents stay the same size however many files a clone copies',async()=>{
 const f=await fixture(),baseline=await f.store.prepare(f.baselineInput);await f.store.select({bundleID:'baseline',expectedRevision:0});
 const small=await f.store.prepare({...f.baselineInput,bundleID:'small',source:{kind:'bundle',bundleID:'baseline'}});
 const bulk=path.join(baseline.launch.webDataDirectory,'bulk');await fs.mkdir(bulk);
 for(let index=0;index<3000;index+=1)await fs.writeFile(path.join(bulk,`file-${index}.json`),String(index));
 const codex=path.join(baseline.launch.webDataDirectory,'quota','codex-usage','account');
 await fs.mkdir(path.join(codex,'.tmp','plugins'),{recursive:true});
 await fs.writeFile(path.join(codex,'.tmp','plugins','cache.json'),'regenerable');await fs.writeFile(path.join(codex,'auth.json'),'{}');
 const large=await f.store.prepare({...f.baselineInput,bundleID:'large',source:{kind:'bundle',bundleID:'baseline'}});
 const size=async(value,file)=>(await fs.stat(path.join(path.dirname(value.preparedManifestPath),file))).size;
 // A document that embedded per-file rows would grow by ~3000 rows (~300 KB).
 for(const file of ['prepared.json','sources/preparation.json'])expect(Math.abs(await size(large,file)-await size(small,file))).toBeLessThan(4096);
 const rows=await preparedRows(large.preparedManifestPath);
 expect(rows.filter(row=>row.path.startsWith('web-data/bulk/'))).toHaveLength(3000);
 expect(rows.map(row=>row.path)).toContain('web-data/quota/codex-usage/account/auth.json');
 expect(rows.some(row=>row.path.includes('/.tmp/'))).toBe(false);
 const copied=JSON.parse(await fs.readFile(path.join(path.dirname(large.preparedManifestPath),'sources','preparation.json'),'utf8'));
 expect(copied).toMatchObject({schema:2,copiedFiles:{protocol:'devryan.bundle.tree-rows/1'}});
 expect(copied.copiedFiles.count).toBeGreaterThanOrEqual(3000);
 expect((await f.store.verify({bundleID:'large',phase:'prepared'})).integrity).toBe('verified');
 // The data rows are still verified: a changed file, sidecar row or sidecar seal refuses.
 const root=path.dirname(large.preparedManifestPath),sidecar=path.join(root,'prepared-files.ndjson'),file=path.join(root,'web-data','bulk','file-7.json');
 await fs.writeFile(file,'changed');
 await expect(f.store.verify({bundleID:'large',phase:'prepared'})).rejects.toMatchObject({code:'bundle_snapshot_changed'});
 await fs.writeFile(file,'7');
 expect((await f.store.verify({bundleID:'large',phase:'prepared'})).integrity).toBe('verified');
 const sealed=await fs.readFile(sidecar,'utf8');
 await fs.writeFile(sidecar,sealed.replace(/"sha256":"[a-f0-9]{64}"/,`"sha256":"${'0'.repeat(64)}"`));
 await expect(f.store.verify({bundleID:'large',phase:'prepared'})).rejects.toMatchObject({code:'bundle_snapshot_changed'});
 await fs.rm(sidecar);
 await expect(f.store.verify({bundleID:'large',phase:'prepared'})).rejects.toMatchObject({code:'ENOENT'});
 await fs.writeFile(sidecar,sealed);
 expect((await f.store.verify({bundleID:'large',phase:'prepared'})).integrity).toBe('verified');
// A hang guard for CPU-bound work: about 10 s of CPU (3000 files copied twice and hashed at every verify), past 30 s at a load average over 50.
},180_000);
test('a schema 1 bundle with inline rows still verifies and is a clone source for a sidecar bundle',async()=>{
 const f=await fixture(),baseline=await f.store.prepare(f.baselineInput),root=path.dirname(baseline.preparedManifestPath);
 const manifest=JSON.parse(await fs.readFile(baseline.preparedManifestPath,'utf8'));
 const hashes=new Map((await preparedRows(baseline.preparedManifestPath)).map(row=>[row.path,row.sha256]));
 const initialFiles=(await treeOrder(root)).filter(name=>hashes.has(name)).map(name=>({path:name,sha256:hashes.get(name)}));
 expect(initialFiles).toHaveLength(hashes.size);
 const {dataFiles:_dataFiles,...inline}=manifest;
 await fs.writeFile(baseline.preparedManifestPath,canonicalJSON({...inline,schema:1,initialFiles})+'\n');await fs.rm(path.join(root,'prepared-files.ndjson'));
 expect((await f.store.verify({bundleID:'baseline',phase:'prepared'})).integrity).toBe('verified');
 await fs.writeFile(path.join(baseline.launch.webDataDirectory,'settings.json'),'{"changed":true}');
 await expect(f.store.verify({bundleID:'baseline',phase:'prepared'})).rejects.toMatchObject({code:'bundle_snapshot_changed'});
 await f.store.select({bundleID:'baseline',expectedRevision:0});
 expect(readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:f.controlRoot}).descriptor.bundleID).toBe('baseline');
 const successor=await f.store.prepare({...f.baselineInput,bundleID:'successor',source:{kind:'bundle',bundleID:'baseline'}});
 expect(JSON.parse(await fs.readFile(successor.preparedManifestPath,'utf8'))).toMatchObject({schema:2,dataFiles:{protocol:'devryan.bundle.tree-rows/1'}});
 await f.store.select({bundleID:'successor',expectedRevision:1});
 expect((await f.store.verify({bundleID:'successor',phase:'resume'})).integrity).toBe('verified');
});
test('tree row sidecars refuse duplicate, non-canonical, miscounted and unsealed rows',async()=>{
 const root=await fs.mkdtemp(path.join(os.tmpdir(),'devryan-bundle-rows-'));roots.push(root);
 const file=path.join(root,'rows.ndjson'),row=index=>({path:`dir/file-${index}`,sha256:sha256(String(index))});
 const reference=await saveBundleRows(file,[row(1),row(2)]);
 await expect(readBundleRows(file,reference)).resolves.toEqual([row(1),row(2)]);
 await expect(saveBundleRows(file,[row(1),row(1)])).rejects.toMatchObject({code:'bundle_manifest_invalid'});
 await expect(saveBundleRows(file,[{path:'../escape',sha256:sha256('x')}])).rejects.toMatchObject({code:'bundle_manifest_invalid'});
 await expect(readBundleRows(file,{...reference,count:3})).rejects.toMatchObject({code:'bundle_manifest_invalid'});
 await expect(readBundleRows(file,{...reference,extra:true})).rejects.toMatchObject({code:'bundle_manifest_invalid'});
 for(const body of [`${canonicalJSON(row(1))}\n${canonicalJSON(row(1))}\n`,`{"sha256":"${row(1).sha256}", "path":"dir/file-1"}\n`,canonicalJSON(row(1))]){
  await fs.writeFile(file,body);
  await expect(readBundleRows(file,{...reference,count:body.split('\n').length-1,sha256:sha256(body)})).rejects.toMatchObject({code:'bundle_manifest_invalid'});
 }
 await fs.writeFile(file,`${canonicalJSON(row(1))}\n`);
 await expect(readBundleRows(file,{...reference,count:1})).rejects.toMatchObject({code:'bundle_snapshot_changed'});
});
test('an oversized bundle document names itself and its size, never its contents',async()=>{
 const root=await fs.mkdtemp(path.join(os.tmpdir(),'devryan-bundle-limit-'));roots.push(root);
 await expect(saveBundleJSON(path.join(root,'preparation.json'),{rows:'x'.repeat(BUNDLE_DOCUMENT_MAX_BYTES)}))
  .rejects.toMatchObject({code:'bundle_document_too_large',detail:{document:'preparation.json',bytes:expect.any(Number)}});
 await expect(fs.lstat(path.join(root,'preparation.json'))).rejects.toMatchObject({code:'ENOENT'});
});
test('a clone leaves an archived session\'s undeliverable shell notice behind while other queued input still refuses',async()=>{
 resetStartupFindings();
 const f=await fixture(),baseline=await f.store.prepare(f.baselineInput);await f.store.select({bundleID:'baseline',expectedRevision:0});
 const [live,archived]=f.seed.expected.sessions.map(row=>row.id);
 const db=resolveSqliteDriver().open(baseline.launch.opencodeDatabasePath);
 const enqueue=(id,sessionID,type,seq)=>db.prepare('INSERT INTO session_inbox(id,session_id,type,payload,delivery,enqueued_seq,time_created) VALUES(?,?,?,?,?,?,?)')
  .run(id,sessionID,type,JSON.stringify({text:'<shell id="sh_a" state="cancelled" command="npm run dev">'}),'steer',seq,1);
 db.prepare('UPDATE session_v2 SET time_archived=? WHERE id=?').run(1,archived);
 enqueue('msg_notice_archived',archived,'synthetic',1000);
 // A live session's notice and an archived session's user input still refuse.
 for(const [id,sessionID,type] of [['msg_notice_live',live,'synthetic'],['msg_user_archived',archived,'user']]){
  enqueue(id,sessionID,type,1001);
  await expect(f.store.prepare({...f.baselineInput,bundleID:'successor',source:{kind:'bundle',bundleID:'baseline'}})).rejects.toMatchObject({code:'migration_pending_input_unsupported'});
  db.prepare('DELETE FROM session_inbox WHERE id=?').run(id);
 }
 db.close();
 const before=sha256(await fs.readFile(baseline.launch.opencodeDatabasePath));
 const copied=await f.store.prepare({...f.baselineInput,bundleID:'successor',source:{kind:'bundle',bundleID:'baseline'}});
 const target=resolveSqliteDriver().open(copied.launch.opencodeDatabasePath,{readonly:true});
 expect(target.prepare('SELECT count(*) AS count FROM session_inbox').get().count).toBe(0);target.close();
 await expect(fs.lstat(copied.launch.opencodeDatabasePath+'-wal')).rejects.toMatchObject({code:'ENOENT'});
 expect(sha256(await fs.readFile(baseline.launch.opencodeDatabasePath))).toBe(before);
 expect(readStartupFindings()).toContainEqual({source:'bundle_copy',code:'bundle_inbox_notice_undelivered',scope:'opencode',key:'msg_notice_archived'});
 expect(startupNotices()).toEqual([]);
 await f.store.select({bundleID:'successor',expectedRevision:1});
 expect((await f.store.verify({bundleID:'successor',phase:'resume'})).integrity).toBe('verified');
 // The public verifier never grants the clone-source exemption.
 await expect(f.store.verify({bundleID:'baseline',phase:'resume',allowOwnedContinuations:false,cloneSource:true}))
  .rejects.toMatchObject({code:'migration_pending_input_unsupported'});
 resetStartupFindings();
});
test('blocked projection remains inspectable and resumes only unchanged retained B',async()=>{
 const f=await fixture();await f.store.prepare(f.baselineInput);await f.store.select({bundleID:'baseline',expectedRevision:0});
 await f.store.prepare({...f.baselineInput,bundleID:'candidate',source:{kind:'bundle',bundleID:'baseline'}});await f.store.select({bundleID:'candidate',expectedRevision:1});
 const candidate=(await f.store.readSelected()).descriptor;
 await fs.writeFile(path.join(candidate.launch.webDataDirectory,'current-candidate-work.txt'),'retained candidate work');
 const blocked=createRuntimeBundleStore({controlRoot:f.controlRoot,withQuiescedSource:f.withQuiescedSource,runMigration:f.runMigration,verifyArtifacts:f.verifyArtifacts,captureCredentials,
  reconcileRollback:async()=>({status:'blocked',reason:'bundle_credential_contract_incompatible'})});
 const result=await blocked.rollback({targetBundleID:'baseline',expectedRevision:2});
 expect(result.reason).toBe('bundle_credential_contract_incompatible');expect(result.selection.reconciliationRequired).toBe(true);
 expect(()=>readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:f.controlRoot})).toThrow('bundle_rollback_reconciliation_required');
 const inspected=readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:f.controlRoot},{allowHeldInspection:true});expect(inspected.admission).toBe('held');expect(inspected.descriptor.bundleID).toBe('baseline');
 const restored=createRuntimeBundleStore({controlRoot:f.controlRoot,withQuiescedSource:f.withQuiescedSource,runMigration:f.runMigration,verifyArtifacts:f.verifyArtifacts,captureCredentials,readProcessIdentity:()=>null});
 await expect(blocked.rollback({targetBundleID:'baseline',expectedRevision:3})).rejects.toMatchObject({code:'bundle_recovery_resume_required'});
 const final=await restored.resume({expectedRevision:3});expect(final.revision).toBe(4);expect(final.reconciliationRequired).toBe(false);expect(final.selectedBundleID).toBe('candidate');
 expect(readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:f.controlRoot}).admission).toBe('pending');
 expect(await fs.readFile(path.join(candidate.launch.webDataDirectory,'current-candidate-work.txt'),'utf8')).toBe('retained candidate work');
});
test('V2 activation refuses credentials changed after clone instead of selecting stale saved connections',async()=>{
 const f=await fixture();await f.store.prepare(f.baselineInput);await f.store.select({bundleID:'baseline',expectedRevision:0});
 await f.store.prepare({...f.baselineInput,bundleID:'candidate',source:{kind:'bundle',bundleID:'baseline'}});
 const snapshot={...emptyCredentialSnapshot,refreshBlockState:{fixtureChanged:true}};
 const changed=createRuntimeBundleStore({controlRoot:f.controlRoot,withQuiescedSource:f.withQuiescedSource,runMigration:f.runMigration,verifyArtifacts:f.verifyArtifacts,
  captureCredentials:async()=>({protocol:NATIVE_BUNDLE_CREDENTIAL_CONTRACT,status:'captured',snapshot,sha256:sha256(canonicalJSON(snapshot))})});
 await expect(changed.select({bundleID:'candidate',expectedRevision:1})).rejects.toMatchObject({code:'bundle_clone_credentials_changed'});
 expect((await changed.readSelected()).descriptor.bundleID).toBe('baseline');
 expect((await changed.verify({bundleID:'candidate',phase:'prepared'})).integrity).toBe('verified');
});
test('rollback refuses host quota disconnection before native projection and selects only held inspection',async()=>{
 const f=await fixture();const baseline=await f.store.prepare(f.baselineInput);
 const quota=path.join(baseline.launch.webDataDirectory,'quota','cursor-acp.json');await fs.mkdir(path.dirname(quota),{recursive:true});await fs.writeFile(quota,'{"accessToken":"synthetic-quota"}');
 await f.store.select({bundleID:'baseline',expectedRevision:0});
 const candidate=await f.store.prepare({...f.baselineInput,bundleID:'candidate',source:{kind:'bundle',bundleID:'baseline'}});
 await f.store.select({bundleID:'candidate',expectedRevision:1});
 await fs.rm(path.join(candidate.launch.webDataDirectory,'quota','cursor-acp.json'));let projected=false;
 const store=createRuntimeBundleStore({controlRoot:f.controlRoot,withQuiescedSource:f.withQuiescedSource,runMigration:f.runMigration,verifyArtifacts:f.verifyArtifacts,captureCredentials,
  reconcileRollback:async input=>{projected=true;return reconciledCredentials(input);}});
 const result=await store.rollback({targetBundleID:'baseline',expectedRevision:2});
 expect(result.reason).toBe('bundle_credential_owner_unsupported');expect(result.selection.reconciliationRequired).toBe(true);expect(projected).toBe(false);
 expect(()=>readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:f.controlRoot})).toThrow('bundle_rollback_reconciliation_required');
 expect(readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:f.controlRoot},{allowHeldInspection:true}).descriptor.bundleID).toBe('baseline');
 expect(await fs.readFile(quota,'utf8')).toContain('synthetic-quota');await expect(fs.stat(path.join(candidate.launch.webDataDirectory,'quota','cursor-acp.json'))).rejects.toMatchObject({code:'ENOENT'});
});
test('resume accepts completed conversation-only Revert while migration and unfinished ledger work remain closed',async()=>{
  const f=await fixture(); await f.store.prepare(f.baselineInput);
  const candidate=await f.store.prepare({...f.baselineInput,bundleID:'candidate',generation:2});
  const sessionID='ses_migration_root_1', messageID=`msg_${sessionID}_user`, directory=f.seed.projectMap[0].targetDirectory;
  const root=path.join(candidate.launch.webDataDirectory,'harness','session-mutations',changeKey(directory)), gitDir=path.join(root,'git');
  await fs.mkdir(root,{recursive:true}); await git(root,['init','--bare','--quiet',gitDir]);
  const ledger=await openChangeStore(root,gitDir), transactionID='10000000-0000-4000-8000-000000000001';
  const transaction={id:transactionID,rootSessionID:sessionID,members:[sessionID],targets:[{id:sessionID,targetMessageID:messageID}],state:'committed'};
  const session={id:sessionID,directory,generation:1,pending:null};
  const txKey=`transactions/${changeKey(transactionID)}.json`, sessionKey=`sessions/${changeKey(sessionID)}.json`;
  ledger.set('meta.json',{version:1,directory,sequence:1}); ledger.set(txKey,transaction); ledger.set(sessionKey,session); await ledger.commit();
  const native=resolveSqliteDriver().open(candidate.launch.opencodeDatabasePath);
  const marker={messageID,files:[]};
  const setMarker=value=>native.prepare('UPDATE session_v2 SET revert=? WHERE id=?').run(JSON.stringify(value),sessionID);
  const verify=()=>f.store.verify({bundleID:'candidate',phase:'resume'});
  try {
    setMarker(marker);
    expect((await verify()).admission).toBe('held');
    expect(()=>assertNoPendingMigration({all:(sql,params=[])=>native.prepare(sql).all(...params)})).toThrow('migration_revert_pending');
    ledger.set(txKey,{...transaction,state:'prepared'}); await ledger.commit();
    await expect(verify()).rejects.toMatchObject({code:'migration_revert_pending'});
    ledger.set(txKey,transaction); ledger.set(sessionKey,{...session,pending:transactionID}); await ledger.commit();
    await expect(verify()).rejects.toMatchObject({code:'migration_revert_pending'});
    ledger.set(sessionKey,session); await ledger.commit();
    ledger.set('materialization.json',{transactionID}); await ledger.commit();
    await expect(verify()).rejects.toMatchObject({code:'bundle_materialization_pending'});
    ledger.remove('materialization.json'); await ledger.commit();
    for (const value of [{...marker,snapshot:'unowned'}, {...marker,files:[{}]}, {...marker,partID:5}, {...marker,unknown:true}]) {
      setMarker(value); await expect(verify()).rejects.toMatchObject({code:'bundle_native_revert_invalid'});
    }
    setMarker({messageID:'msg_ses_migration_root_2_user',files:[]});
    await expect(verify()).rejects.toMatchObject({code:'migration_reference_lost'});
    setMarker(marker);
    const source=JSON.parse(await fs.readFile(candidate.migrationReceiptPath+'.source.json','utf8'));
    native.prepare('DELETE FROM kv WHERE key=?').run('migration.v1-v2');
    expect(()=>verifyMigrationReferences({all:(sql,params=[])=>native.prepare(sql).all(...params)},source.inventory,{phase:'resume',migrationReceiptMarker:'not-needed'})).toThrow('migration_marker_invalid');
    native.prepare('INSERT INTO kv(key,value,time_created,time_updated) VALUES(?,?,0,0)').run('migration.v1-v2','{"phase":"sessions"}');
    await expect(verify()).rejects.toMatchObject({code:'migration_marker_invalid'});
    native.prepare('UPDATE kv SET value=? WHERE key=?').run('{"phase":"completed"}','migration.v1-v2');
    expect((await verify()).integrity).toBe('verified');
  } finally { native.close(); }
});
test('scope-mismatched quiescence cannot make a prepared candidate',async () => {
  const f=await fixture();
  const store=createRuntimeBundleStore({controlRoot:f.controlRoot,runMigration:f.runMigration,verifyArtifacts:f.verifyArtifacts,
    withQuiescedSource:async (_source,action)=>action({checkpointID:'wrong',ownerID:'fixture',generation:1,settledAt:Date.now(),databasePath:'/wrong',
      webDataDirectory:f.seed.sourceLaunch.webDataDirectory,webConfigDirectory:f.seed.sourceLaunch.webConfigDirectory,opencodeConfigDirectory:f.seed.sourceLaunch.opencodeConfigDirectory})});
  await expect(store.prepare(f.baselineInput)).rejects.toMatchObject({code:'bundle_quiescence_scope_mismatch'});
  expect(await store.readSelected()).toBeNull();
  await expect(fs.stat(path.join(f.controlRoot,'bundles','baseline','descriptor.json'))).rejects.toMatchObject({code:'ENOENT'});
});
test('immutable reviewed catalog and artifact changes refuse resume and never update selection',async () => {
  const f=await fixture(); const baseline=await f.store.prepare(f.baselineInput);
  await fs.writeFile(baseline.launch.reviewedNativeConfigPath,'{}');
  await expect(f.store.verify({bundleID:'baseline',phase:'resume'})).rejects.toMatchObject({code:'bundle_snapshot_changed'});
  expect(await f.store.readSelected()).toBeNull();
});
test('early binding accepts exact generation-one globals and refuses a stale descriptor or a reconciliation hold',async () => {
  const f=await fixture(), baseline=await f.store.prepare(f.baselineInput);
  await f.store.select({bundleID:'baseline',expectedRevision:0});
  const bound=readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:f.controlRoot});
  expect(bound.descriptor.launch.global.data).toBe(path.join(f.controlRoot,'bundles','baseline','global','data'));
  expect(Object.isFrozen(bound.descriptor.launch.global)).toBe(true);
  expect(getRuntimeHome()).toBe(os.homedir());
  const descriptorFile=path.join(f.controlRoot,'bundles','baseline','descriptor.json');
  await fs.writeFile(descriptorFile,JSON.stringify({...baseline,createdAt:baseline.createdAt+1}));
  expect(()=>readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:f.controlRoot})).toThrow('runtime_bundle_binding_invalid');
  await fs.writeFile(descriptorFile,JSON.stringify(baseline));
  await fs.writeFile(path.join(f.controlRoot,'selection.json'),JSON.stringify({...bound.selection,reconciliationRequired:true}));
  expect(()=>readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:f.controlRoot})).toThrow('bundle_rollback_reconciliation_required');
});
test('new bundles use the DevRyan config directory and descriptor validation retains the exact historical path',async()=>{
  const f=await fixture(), baseline=await f.store.prepare(f.baselineInput);
  const descriptorFile=path.join(f.controlRoot,'bundles','baseline','descriptor.json');
  expect(baseline.launch.webConfigDirectory).toBe(path.join(f.controlRoot,'bundles','baseline','config','devryan'));
  await f.store.select({bundleID:'baseline',expectedRevision:0});
  expect(readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:f.controlRoot}).descriptor.launch.webConfigDirectory)
    .toBe(baseline.launch.webConfigDirectory);
  const historical={...baseline,launch:{...baseline.launch,webConfigDirectory:path.join(f.controlRoot,'bundles','baseline','config','openchamber')}};
  await fs.writeFile(descriptorFile,JSON.stringify(historical));
  expect((await readRuntimeBundleDescriptor(f.controlRoot,'baseline')).launch.webConfigDirectory)
    .toBe(historical.launch.webConfigDirectory);
  await fs.writeFile(descriptorFile,JSON.stringify({...historical,launch:{...historical.launch,webConfigDirectory:path.join(f.controlRoot,'bundles','baseline','config','other')}}));
  await expect(readRuntimeBundleDescriptor(f.controlRoot,'baseline')).rejects.toMatchObject({code:'bundle_descriptor_path_mismatch'});
  await fs.mkdir(path.join(f.controlRoot,'bundles','baseline','config','other'));
  expect(()=>readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:f.controlRoot})).toThrow('runtime_bundle_binding_invalid');
});
test('a fresh process binds only through the launcher, before path-capturing owners load, despite conflicting ambient paths',async()=>{
  const f=await fixture(), baseline=await f.store.prepare(f.baselineInput);
  await f.store.select({bundleID:'baseline',expectedRevision:0});
  const home=await fs.mkdtemp(path.join(os.tmpdir(),'devryan-fresh-binding-home-')); roots.push(home);
  const ambient=path.join(home,'ambient');
  const url=file=>JSON.stringify(new URL(file,import.meta.url).href);
  const probe=`const env=()=>({data:process.env.DEVRYAN_DATA_DIR,configDir:process.env.OPENCODE_CONFIG_DIR,config:process.env.OPENCODE_CONFIG});
const binding=await import(${url('./runtime-bundle-binding.js')});
const afterImport={...env(),selected:binding.selectedRuntimeBundle,home:binding.getRuntimeHome()};
const {prepareNativeRuntimeEntry}=await import(${url('./runtime-entry-bootstrap.js')});
const afterLauncherImport={...env(),selected:binding.selectedRuntimeBundle};
const prepared=await prepareNativeRuntimeEntry();
const shared=await import(${url('../shared.js')});
process.stdout.write('\\nRESULT:'+JSON.stringify({afterImport,afterLauncherImport,prepared:prepared.descriptor.bundleID,
 bound:{...env(),selected:binding.selectedRuntimeBundle?.descriptor.bundleID,home:binding.getRuntimeHome()},captured:shared.OPENCODE_CONFIG_DIR})+'\\n');`;
  const ambientEnv={DEVRYAN_DATA_DIR:path.join(ambient,'data'),OPENCODE_CONFIG_DIR:path.join(ambient,'opencode'),OPENCODE_CONFIG:path.join(ambient,'opencode','config.json')};
  const child=spawn(process.execPath,['--input-type=module','-e',probe],{cwd:home,stdio:['ignore','pipe','pipe'],
    env:{PATH:process.env.PATH,HOME:home,DEVRYAN_RUNTIME_BUNDLE_ROOT:f.controlRoot,...ambientEnv}});
  let stdout='',stderr='';child.stdout.on('data',chunk=>{stdout+=chunk;});child.stderr.on('data',chunk=>{stderr+=chunk;});
  const code=await new Promise(resolve=>child.on('close',resolve));
  expect(code,stderr).toBe(0);
  const result=JSON.parse(stdout.split('\n').find(line=>line.startsWith('RESULT:')).slice('RESULT:'.length));
  // Importing the binding or the launcher reads no selection and changes no environment.
  const unbound={data:ambientEnv.DEVRYAN_DATA_DIR,configDir:ambientEnv.OPENCODE_CONFIG_DIR,config:ambientEnv.OPENCODE_CONFIG,selected:null};
  expect(result.afterImport).toEqual({...unbound,home});
  expect(result.afterLauncherImport).toEqual(unbound);
  const launch=baseline.launch;
  expect(result.prepared).toBe('baseline');
  expect(result.bound).toEqual({data:launch.webDataDirectory,configDir:launch.opencodeConfigDirectory,
    config:path.join(launch.opencodeConfigDirectory,'config.json'),selected:'baseline',home:launch.global.home});
  // A path-capturing owner imported after the launcher sees only the bound paths.
  expect(result.captured).toBe(launch.opencodeConfigDirectory);
});
test('early binding shares the sealed document limit and still rejects oversized, changed and linked manifests',async()=>{
  const f=await fixture(), baseline=await f.store.prepare(f.baselineInput);
  await f.store.select({bundleID:'baseline',expectedRevision:0});
  const selectionFile=path.join(f.controlRoot,'selection.json');
  const selection=JSON.parse(await fs.readFile(selectionFile,'utf8'));
  const original=await fs.readFile(baseline.preparedManifestPath,'utf8');
  const large=original+' '.repeat(4*1024*1024);
  await fs.writeFile(baseline.preparedManifestPath,large);
  await fs.writeFile(selectionFile,JSON.stringify({...selection,preparedManifestSha256:sha256(large)}));
  const bind=()=>readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:f.controlRoot});
  expect(bind().descriptor.bundleID).toBe('baseline');
  await fs.appendFile(baseline.preparedManifestPath,' ');
  expect(bind).toThrow('runtime_bundle_binding_invalid');
  await fs.writeFile(baseline.preparedManifestPath,original+' '.repeat(BUNDLE_DOCUMENT_MAX_BYTES));
  expect(bind).toThrow('runtime_bundle_binding_invalid');
  const lstat=fsSync.lstatSync;
  const metadata=vi.spyOn(fsSync,'lstatSync').mockImplementation(file=>{
    const stat=lstat(file);
    if(file===baseline.preparedManifestPath)stat.size=1;
    return stat;
  });
  try { expect(bind).toThrow('runtime_bundle_binding_invalid'); } finally { metadata.mockRestore(); }
  await fs.rename(baseline.preparedManifestPath,baseline.preparedManifestPath+'.real');
  await fs.writeFile(baseline.preparedManifestPath+'.real',large);
  await fs.symlink(baseline.preparedManifestPath+'.real',baseline.preparedManifestPath);
  expect(bind).toThrow('runtime_bundle_binding_invalid');
});
test('copied existing ledger preserves original refs and rebinds settled lease paths with native identities',async()=>{
  const f=await fixture(), sourceDirectory=f.seed.projectMap[0].sourceDirectory, sessionID='ses_migration_root_1';
  const root=path.join(f.seed.sourceLaunch.webDataDirectory,'harness','session-mutations',changeKey(sourceDirectory)), gitDir=path.join(root,'git');
  await fs.mkdir(root,{recursive:true}); await git(root,['init','--bare','--quiet',gitDir]);
  const db=await openChangeStore(root,gitDir), token='10000000-0000-4000-8000-000000000001';
  db.set('meta.json',{version:1,directory:sourceDirectory,sequence:1});
  db.set(`sessions/${changeKey(sessionID)}.json`,{id:sessionID,generation:0,pending:null});
  db.set(`leases/${changeKey(token)}.json`,{token,directory:sourceDirectory,projectDirectory:sourceDirectory,
    scope:{sessionID,messageID:`msg_${sessionID}_assistant`,userMessageID:`msg_${sessionID}_user`,callID:`call_${sessionID}_read`},
    state:'cancelled',executionKind:'process',cancelledBeforeStart:true,cleaned:true,cleanupPending:false,
    viewDirectory:path.join(root,'views',token,'worktree'),workingDirectory:path.join(root,'views',token,'worktree'),auxiliaryDirectory:path.join(root,'context-cache')});
  await db.commit(); const originalOID=db.tree;
  await f.store.prepare(f.baselineInput);
  const candidate=await f.store.prepare({...f.baselineInput,bundleID:'candidate',generation:2});
  const targetDirectory=f.seed.projectMap[0].targetDirectory, targetRoot=path.join(candidate.launch.webDataDirectory,'harness','session-mutations',changeKey(targetDirectory));
  const copied=await openChangeStore(targetRoot,path.join(targetRoot,'git')), lease=await copied.get(`leases/${changeKey(token)}.json`);
  expect(lease.scope.userMessageID).toBe(`msg_${sessionID}_user`); expect(lease.directory).toBe(targetDirectory);
  expect(lease.viewDirectory).toBe(path.join(targetRoot,'views',token,'worktree'));
  const refs=(await git(targetRoot,['--git-dir',path.join(targetRoot,'git'),'for-each-ref','--format=%(refname) %(objectname)'])).toString();
  expect(refs).toContain(`refs/devryan/migration/checkpoint_2/state ${originalOID}`);
  const lost=await openChangeStore(targetRoot,path.join(targetRoot,'git')); lost.set('operations/lost.json',{scope:{sessionID,messageID:'msg_missing_owned_ref'}}); await lost.commit();
  await expect(f.store.verify({bundleID:'candidate',phase:'resume'})).rejects.toMatchObject({code:'bundle_message_reference_lost'});
});
test('a completed import with a lost host acknowledgement resumes only its exact copied preparation',async()=>{
  const f=await fixture(); await f.store.prepare(f.baselineInput);
  let interrupted=true;
  const store=createRuntimeBundleStore({controlRoot:f.controlRoot,withQuiescedSource:f.withQuiescedSource,verifyArtifacts:f.verifyArtifacts,
    runMigration:async request=>{const receipt=await f.runMigration(request); if(interrupted){interrupted=false;throw Object.assign(new Error('fixture_lost_migration_ack'),{code:'fixture_lost_migration_ack'});} return receipt;}});
  const input={...f.baselineInput,bundleID:'candidate',generation:2};
  await expect(store.prepare(input)).rejects.toMatchObject({code:'fixture_lost_migration_ack'});
  expect(await store.readSelected()).toBeNull();
  await expect(store.verify({bundleID:'candidate',phase:'resume'})).rejects.toMatchObject({code:'ENOENT'});
  await expect(store.prepare({...input,projectMap:input.projectMap.slice(0,1)})).rejects.toMatchObject({code:'bundle_preparation_identity_conflict'});
  const recovered=await store.prepare(input); await assertMigratedFixture({fixture:f.seed,descriptor:recovered});
  expect((await store.prepare(input)).bundleID).toBe('candidate');
  expect(await store.readSelected()).toBeNull();
});
test('selection pins prepared evidence even when a changed manifest hides a reviewed catalog mutation',async()=>{
  const f=await fixture(), baseline=await f.store.prepare(f.baselineInput); await f.store.select({bundleID:'baseline',expectedRevision:0});
  await fs.writeFile(baseline.launch.reviewedNativeConfigPath,'{}');
  const prepared=JSON.parse(await fs.readFile(baseline.preparedManifestPath,'utf8'));
  prepared.immutableFiles=prepared.immutableFiles.filter(row=>row.path!=='config/reviewed-native.json');
  await fs.writeFile(baseline.preparedManifestPath,JSON.stringify(prepared));
  await expect(f.store.readSelected()).rejects.toMatchObject({code:'bundle_selected_evidence_changed'});
  await expect(f.store.verify({bundleID:'baseline',phase:'resume'})).rejects.toMatchObject({code:'bundle_manifest_invalid'});
  expect(()=>readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:f.controlRoot})).toThrow('runtime_bundle_binding_invalid');
});
test('an identity baseline needs its own exact reviewed source locations; copied candidates retain relocation protection',async()=>{
 const f=await fixture();
 const projectMap=f.seed.projectMap.map(row=>({sourceDirectory:row.sourceDirectory,targetDirectory:row.sourceDirectory,mode:'identity'}));
 await expect(f.store.prepare({...f.baselineInput,bundleID:'wrong-identity',projectMap})).rejects.toMatchObject({code:'bundle_reviewed_source_access'});
 const reviewed=JSON.parse(await fs.readFile(f.launchArtifacts.reviewedNativeConfigPath,'utf8'));
 const reviewedNativeConfigPath=path.join(f.root,'identity-reviewed.json');
 await fs.writeFile(reviewedNativeConfigPath,JSON.stringify({...reviewed,locations:projectMap.map(row=>({directory:row.targetDirectory,readRoots:[row.targetDirectory],protectedRoots:[]}))}));
 const baseline=await f.store.prepare({...f.baselineInput,projectMap,launchArtifacts:{...f.launchArtifacts,reviewedNativeConfigPath}});
 expect(baseline.projectMap).toEqual(projectMap);
 expect((await f.store.verify({bundleID:'baseline',phase:'resume'})).descriptor.bundleID).toBe('baseline');
 await f.store.select({bundleID:'baseline',expectedRevision:0});
 expect((await f.store.readSelected()).descriptor.generation).toBe(2);
});
test('a copied native candidate cannot review a source project or an ancestor as a read root',async()=>{
  const f=await fixture(); await f.store.prepare(f.baselineInput);
  const document=JSON.parse(await fs.readFile(f.launchArtifacts.reviewedNativeConfigPath,'utf8'));
  document.locations[0].readRoots.push(path.dirname(f.seed.projectMap[0].sourceDirectory));
  await fs.writeFile(f.launchArtifacts.reviewedNativeConfigPath,JSON.stringify(document));
  await expect(f.store.prepare({...f.baselineInput,bundleID:'candidate',generation:2}))
    .rejects.toMatchObject({code:'bundle_reviewed_source_access'});
  expect(await f.store.readSelected()).toBeNull();
});
test('generation one cannot be prepared or selected and legacy input contains only offline data',async()=>{
 const f=await fixture();
 await expect(f.store.prepare({...f.baselineInput,generation:1})).rejects.toMatchObject({code:'bundle_prepare_invalid'});
 expect(f.checkpoints).toHaveLength(0);expect(await f.store.readSelected()).toBeNull();
 await expect(f.store.prepare({...f.baselineInput,source:{kind:'legacy',launch:{...f.baselineInput.source.launch,controllerBinary:f.launchArtifacts.controllerBinary}}})).rejects.toMatchObject({code:'bundle_legacy_source_invalid'});
 const baseline=await f.store.prepare(f.baselineInput);
 const descriptorFile=path.join(f.controlRoot,'bundles','baseline','descriptor.json');
 await fs.writeFile(descriptorFile,JSON.stringify({...baseline,generation:1}));
 await expect(f.store.select({bundleID:'baseline',expectedRevision:0})).rejects.toMatchObject({code:'bundle_descriptor_invalid'});
 await expect(f.store.verify({bundleID:'baseline',phase:'resume'})).rejects.toMatchObject({code:'bundle_descriptor_invalid'});
});
test('production preparation requires complete verified native artifacts before copying',async()=>{
 const f=await fixture();const store=createRuntimeBundleStore({controlRoot:f.controlRoot,withQuiescedSource:f.withQuiescedSource,runMigration:f.runMigration});
 await expect(store.prepare(f.baselineInput)).rejects.toMatchObject({code:'native_runtime_artifacts_unverified'});
 expect(f.checkpoints).toHaveLength(0);expect(await store.readSelected()).toBeNull();
});

test('baseline and native candidate preserve only existing global skill data roots and exact supporting bytes',async()=>{
  const f=await fixture(), home=f.seed.sourceLaunch.global.home;
  const records=[
    ['.agents/skills/16 Personal Name/SKILL.md',Buffer.from('---\nname: 16 Personal Name\ndescription: Original bytes\n---\nExact body\r\n')],
    ['.agents/skills/16 Personal Name/references/nested/notes.txt',Buffer.from('nested support\n')],
    ['.agents/skills/16 Personal Name/assets/data.bin',Buffer.from([0,1,2,255])],
    ['.opencode/skill/legacy/SKILL.md',Buffer.from('---\nname: Legacy\n---\nLegacy body\n')],
    ['.opencode/skills/plural/nested/SKILL.md',Buffer.from('---\nname: Nested Display\n---\nNested skill\n')],
  ];
  for(const [relative,bytes]of records){await fs.mkdir(path.dirname(path.join(home,relative)),{recursive:true});await fs.writeFile(path.join(home,relative),bytes);}
  await fs.writeFile(path.join(home,'.agents','private-state.json'),'fixture-only excluded home state');
  await fs.writeFile(path.join(home,'.opencode','auth.json'),'fixture-only excluded home state');
  const sourceDB=sha256(await fs.readFile(f.seed.sourceLaunch.opencodeDatabasePath));
  const baseline=await f.store.prepare(f.baselineInput);
  const candidate=await f.store.prepare({...f.baselineInput,bundleID:'candidate',generation:2});
  await assertMigratedFixture({fixture:f.seed,descriptor:candidate});
  for(const value of [baseline,candidate]){
    const rows=await preparedRows(value.preparedManifestPath);
    for(const [relative,bytes]of records){
      expect(await fs.readFile(path.join(value.launch.global.home,relative))).toEqual(bytes);
      expect(rows).toContainEqual({path:'global/home/'+relative,sha256:sha256(bytes)});
    }
    for(const relative of ['.agents/private-state.json','.opencode/auth.json'])await expect(fs.lstat(path.join(value.launch.global.home,relative))).rejects.toMatchObject({code:'ENOENT'});
    expect((await f.store.verify({bundleID:value.bundleID,phase:'resume'})).integrity).toBe('verified');
  }
  for(const [relative,bytes]of records)expect(await fs.readFile(path.join(home,relative))).toEqual(bytes);
  expect(sha256(await fs.readFile(f.seed.sourceLaunch.opencodeDatabasePath))).toBe(sourceDB);
});

test('fresh bundle relocates Meridian-era profiles but never copies the default Claude login or Meridian settings',async()=>{
  const f=await fixture(),home=f.seed.sourceLaunch.global.home;
  const settings=Buffer.from('{"activeProfile":"fixture-account"}\n');
  const credentials=Buffer.from('{"claudeAiOauth":{"accessToken":"fixture-only","expiresAt":1}}\n');
  for(const [relative,bytes] of [['.config/meridian/settings.json',settings],['.claude/.credentials.json',credentials]]){
    const file=path.join(home,relative);await fs.mkdir(path.dirname(file),{recursive:true});await fs.writeFile(file,bytes,{mode:0o600});
  }
  await fs.writeFile(path.join(home,'.config','meridian','profiles.json'),JSON.stringify([{id:'fixture-account',type:'claude-max'}]));
  const baseline=await f.store.prepare(f.baselineInput);
  const candidate=await f.store.prepare({...f.baselineInput,bundleID:'candidate',generation:2});
  for(const bundle of [baseline,candidate]){
    // claude-agent runs the user's Claude Code with its own login in the user's home.
    await expect(fs.stat(path.join(bundle.launch.global.home,'.config','meridian','settings.json'))).rejects.toMatchObject({code:'ENOENT'});
    await expect(fs.stat(path.join(bundle.launch.global.home,'.claude','.credentials.json'))).rejects.toMatchObject({code:'ENOENT'});
    const [profile]=JSON.parse(await fs.readFile(path.join(bundle.launch.global.home,'.config','meridian','profiles.json'),'utf8'));
    expect(profile.id).toBe('fixture-account');expect(profile.claudeConfigDir.startsWith(bundle.launch.global.home+path.sep)).toBe(true);
    expect(await fs.readFile(path.join(profile.claudeConfigDir,'.credentials.json'))).toEqual(credentials);
  }
  expect(await fs.readFile(path.join(home,'.config','meridian','settings.json'))).toEqual(settings);
  expect(await fs.readFile(path.join(home,'.claude','.credentials.json'))).toEqual(credentials);
});
for(const attack of ['ancestor','leaf'])test(`global skill ${attack} symlink cannot escape during baseline copy`,async()=>{
  const f=await fixture(), home=f.seed.sourceLaunch.global.home, outside=path.join(f.root,'unreviewed-skill-data');
  await fs.mkdir(outside);await fs.writeFile(path.join(outside,'SKILL.md'),'fixture-only outside skill');
  if(attack==='ancestor')await fs.symlink(outside,path.join(home,'.agents'));
  else {await fs.mkdir(path.join(home,'.agents','skills','safe'),{recursive:true});await fs.symlink(path.join(outside,'SKILL.md'),path.join(home,'.agents','skills','safe','SKILL.md'));}
  const sourceDB=sha256(await fs.readFile(f.seed.sourceLaunch.opencodeDatabasePath));
  await expect(f.store.prepare(f.baselineInput)).rejects.toMatchObject({code:'bundle_symlink_source'});
  await expect(fs.stat(path.join(f.controlRoot,'bundles','baseline','prepared.json'))).rejects.toMatchObject({code:'ENOENT'});
  expect(await fs.readFile(path.join(outside,'SKILL.md'),'utf8')).toBe('fixture-only outside skill');
  expect(sha256(await fs.readFile(f.seed.sourceLaunch.opencodeDatabasePath))).toBe(sourceDB);
});

async function queuedContinuationFixture() {
  const f=await fixture(); await f.store.prepare(f.baselineInput);
  const candidate=await f.store.prepare({...f.baselineInput,bundleID:'candidate',generation:2});
  await f.store.select({bundleID:'baseline',expectedRevision:0}); await f.store.select({bundleID:'candidate',expectedRevision:1});
  const sessionID='ses_migration_root_1', directory=f.seed.projectMap[0].targetDirectory;
  const sourceUserMessageID='msg_resumeUser',sourceAssistantMessageID='msg_resumeAssistant',messageID='msg_resumeTodo';
  const model={providerID:'devryan-smoke',id:'smoke-write',variant:'default'}, tools={};
  const prompt={messageID,agent:'orchestrator',model:{providerID:model.providerID,modelID:model.id},variant:model.variant,
    objectiveID:sourceUserMessageID,tools,parts:[{type:'text',synthetic:true,text:'[devryan-open-todo-continuation:v1]\nContinue the open todo.'}]};
  const content=buildV2PromptContent(prompt.parts);
  const fingerprint=buildV2PromptFingerprint({sessionID,messageID,content,selection:prompt,objectiveID:prompt.objectiveID,origin:'managed-primary',resume:true,delivery:'queue',planMode:false});
  const payload={text:content.text,metadata:{devryan:buildDevryanPromptMetadata({origin:'managed-primary',agent:prompt.agent,
    providerID:model.providerID,modelID:model.id,variant:model.variant,planMode:false,parts:content.segments,
    objectiveID:prompt.objectiveID,admission:{v:1,fingerprint}},{text:content.text})}};
  const record={version:1,revision:3,sessionID,directory,anchorID:sourceUserMessageID,providerID:model.providerID,modelID:model.id,
    agent:prompt.agent,variant:model.variant,tools,owner:null,executionGeneration:2,state:'observing',attemptCount:0,
    guardedIDs:[],createdAt:1,updatedAt:3,cancellationGeneration:2,todoContinuationCount:1,stepID:null,recoveryID:null,
    continuationID:messageID,nativeContinuation:{messageID,sourceUserMessageID,sourceAssistantMessageID,cancellationGeneration:2,
      kind:'orchestrator_todo',prompt}};
  const file=path.join(candidate.launch.webDataDirectory,'harness','provider-recovery',sha256(sessionID)+'.json');
  const writeRecord=async value=>{await fs.mkdir(path.dirname(file),{recursive:true});await fs.writeFile(file,JSON.stringify({version:1,key:sha256(sessionID),record:value}));};
  await writeRecord(record);
  const native=resolveSqliteDriver().open(candidate.launch.opencodeDatabasePath);
  native.prepare('UPDATE session_v2 SET agent=?,model=? WHERE id=?').run(prompt.agent,JSON.stringify(model),sessionID);
  const addMessage=(id,seq,data)=>native.prepare('INSERT INTO session_message(id,session_id,type,seq,data,time_created,time_updated) VALUES(?,?,?,?,?,?,?)')
    .run(id,sessionID,data.type,seq,JSON.stringify({...data,type:undefined,time:{created:100,...data.time}}),100,100);
  const max=native.prepare('SELECT MAX(seq) AS seq FROM session_message WHERE session_id=?').get(sessionID).seq;
  addMessage(sourceUserMessageID,max+1,{type:'user',text:'Own the todo objective'});
  addMessage(sourceAssistantMessageID,max+2,{type:'assistant',agent:prompt.agent,model,content:[{type:'text',text:'Initial turn complete'}],finish:'stop',time:{completed:101}});
  const insert=()=>native.prepare('INSERT INTO session_inbox(id,session_id,type,payload,delivery,enqueued_seq,time_created) VALUES(?,?,?,?,?,?,?)')
    .run(messageID,sessionID,'user',JSON.stringify(payload),'queue',max+3,102);
  insert();
  return {...f,candidate,sessionID,directory,record,payload,file,native,writeRecord,insert,addMessage,
    verify:()=>f.store.verify({bundleID:'candidate',phase:'resume'})};
}

test('selected native bundle resumes an exact durable TODO inbox reservation without consuming it',async()=>{
  const f=await queuedContinuationFixture();
  try {
    const before=await fs.readFile(f.file);
    expect((await f.verify()).integrity).toBe('verified');
    expect((await f.verify()).admission).toBe('held');
    expect(await fs.readFile(f.file)).toEqual(before);
    expect(f.native.prepare('SELECT COUNT(*) AS n FROM session_inbox').get().n).toBe(1);
    expect(()=>assertNoPendingMigration({all:(sql,params=[])=>f.native.prepare(sql).all(...params)})).toThrow('migration_pending_input_unsupported');
  } finally {f.native.close();}
});

test('native bundle retains reservation before dispatch and already committed input before the primary ACK',async()=>{
  const f=await queuedContinuationFixture();
  try {
    f.native.prepare('DELETE FROM session_inbox').run();
    expect((await f.verify()).integrity).toBe('verified');
    const next=f.native.prepare('SELECT MAX(seq) AS seq FROM session_message WHERE session_id=?').get(f.sessionID).seq+1;
    f.addMessage(f.record.continuationID,next,{type:'user',...f.payload});
    expect((await f.verify()).integrity).toBe('verified');
    await f.writeRecord({...f.record,executionGeneration:1});
    await expect(f.verify()).rejects.toMatchObject({code:'migration_pending_input_unsupported'});
  } finally {f.native.close();}
});

test('native bundle refuses unproved pending rows and changed durable continuation contracts',async()=>{
  const f=await queuedContinuationFixture(), refused={code:'migration_pending_input_unsupported'};
  const setPayload=value=>f.native.prepare('UPDATE session_inbox SET payload=?').run(JSON.stringify(value));
  try {
    for (const change of [
      r=>{r.executionGeneration=1;},r=>{r.sessionID='ses_wrong';},r=>{r.directory=path.dirname(r.directory);},
      r=>{r.state='cancelled';},r=>{r.recoverySuppressed=true;},r=>{r.owner={};},r=>{r.todoContinuationCount=0;},
      r=>{r.todoContinuationCount=4;},r=>{r.cancellationGeneration++;},r=>{r.nativeContinuation.cancellationGeneration++;},
      r=>{r.nativeContinuation.sourceUserMessageID='msg_wrong';},r=>{r.nativeContinuation.sourceAssistantMessageID='msg_wrong';},
      r=>{r.nativeContinuation.kind='unknown';},r=>{r.nativeContinuation.prompt.objectiveID='msg_wrong';},
      r=>{r.nativeContinuation.prompt.parts[0].text+=' changed';},r=>{r.nativeContinuation.prompt.model.modelID='changed';},
    ]) {
      const record=structuredClone(f.record);change(record);await f.writeRecord(record);
      await expect(f.verify()).rejects.toMatchObject(refused);
    }
    await f.writeRecord(f.record);
    for(const change of [p=>{p.text+=' changed';},p=>{p.metadata.devryan.admission.fingerprint='a'.repeat(64);},
      p=>{p.metadata.devryan.parts[0].kind='text';},p=>{p.files=[];},p=>{p.skills=[];}]){
      const payload=structuredClone(f.payload);change(payload);setPayload(payload);
      await expect(f.verify()).rejects.toMatchObject(refused);
    }
    setPayload(f.payload);
    for(const [column,value]of [['delivery','steer'],['type','synthetic'],['session_id','ses_migration_root_2']]){
      f.native.prepare(`UPDATE session_inbox SET ${column}=?`).run(value);await expect(f.verify()).rejects.toMatchObject(refused);
      f.native.prepare(`UPDATE session_inbox SET ${column}=?`).run(column==='delivery'?'queue':column==='type'?'user':f.sessionID);
    }
    f.native.prepare('INSERT INTO session_inbox(id,session_id,type,payload,delivery,enqueued_seq,time_created) VALUES(?,?,?,?,?,?,?)')
      .run('msg_extra',f.sessionID,'user',JSON.stringify(f.payload),'queue',1000,102);
    await expect(f.verify()).rejects.toMatchObject(refused);f.native.prepare('DELETE FROM session_inbox WHERE id=?').run('msg_extra');
    // OpenCode 2.2.0 drops session_pending; a retained older database can still carry rows.
    f.native.exec('CREATE TABLE session_pending(id TEXT PRIMARY KEY,session_id TEXT NOT NULL,type TEXT NOT NULL,data TEXT NOT NULL,delivery TEXT,admitted_seq INTEGER NOT NULL,time_created INTEGER NOT NULL)');
    f.native.prepare('INSERT INTO session_pending(id,session_id,type,data,admitted_seq,time_created) VALUES(?,?,?,?,?,?)')
      .run('msg_pending',f.sessionID,'user',JSON.stringify(f.payload),1000,102);
    await expect(f.verify()).rejects.toMatchObject(refused);f.native.exec('DROP TABLE session_pending');
    f.native.prepare('UPDATE session_v2 SET agent=? WHERE id=?').run('build',f.sessionID);
    await expect(f.verify()).rejects.toMatchObject(refused);f.native.prepare('UPDATE session_v2 SET agent=? WHERE id=?').run(f.record.agent,f.sessionID);
    const source=f.native.prepare('SELECT data FROM session_message WHERE id=?').get(f.record.nativeContinuation.sourceAssistantMessageID).data;
    f.native.prepare('UPDATE session_message SET data=? WHERE id=?').run(JSON.stringify({...JSON.parse(source),time:{created:100}}),f.record.nativeContinuation.sourceAssistantMessageID);
    await expect(f.verify()).rejects.toMatchObject(refused);f.native.prepare('UPDATE session_message SET data=? WHERE id=?').run(source,f.record.nativeContinuation.sourceAssistantMessageID);
    f.addMessage('msg_newerInput',1000,{type:'user',text:'A newer real turn'});await expect(f.verify()).rejects.toMatchObject(refused);
    f.native.prepare('DELETE FROM session_message WHERE id=?').run('msg_newerInput');
    f.addMessage(f.record.continuationID,1000,{type:'user',...f.payload});await expect(f.verify()).rejects.toMatchObject(refused);
    f.native.prepare('DELETE FROM session_message WHERE id=?').run(f.record.continuationID);
    expect((await f.verify()).integrity).toBe('verified');
    await expect(f.store.select({bundleID:'candidate',expectedRevision:2})).rejects.toMatchObject(refused);
    await expect(f.store.verify({bundleID:'candidate',phase:'prepared'})).rejects.toMatchObject({code:'bundle_snapshot_changed'});
  } finally {f.native.close();}
});

test('queued message references cannot borrow another namespace, file or occurrence exemption',async()=>{
  const f=await queuedContinuationFixture(),refused={code:'bundle_message_reference_lost'};
  try {
    const context=path.join(f.candidate.launch.webDataDirectory,'harness','context','borrow.json');
    await fs.mkdir(path.dirname(context),{recursive:true});
    await fs.writeFile(context,JSON.stringify({sessionID:f.sessionID,anchorID:f.record.continuationID}));
    await expect(f.verify()).rejects.toMatchObject(refused);await fs.rm(context);
    await f.writeRecord({...f.record,extra:{sessionID:f.sessionID,anchorID:f.record.continuationID}});
    await expect(f.verify()).rejects.toMatchObject(refused);await f.writeRecord(f.record);
    const other=path.join(path.dirname(f.file),sha256('ses_migration_root_2')+'.json');
    const borrowed={...f.record,sessionID:'ses_migration_root_2',directory:f.seed.projectMap[1].targetDirectory,
      anchorID:'msg_ses_migration_root_2_user',nativeContinuation:undefined};
    await fs.writeFile(other,JSON.stringify({version:1,key:sha256(borrowed.sessionID),record:borrowed}));
    await expect(f.verify()).rejects.toMatchObject(refused);await fs.rm(other);
    expect((await f.verify()).integrity).toBe('verified');
  } finally {f.native.close();}
});

test('verified continuation pins refuse subsequent database or recovery-file changes',async()=>{
  const f=await queuedContinuationFixture();
  const db={all:(sql,params=[])=>f.native.prepare(sql).all(...params)};
  try {
    const proofs=await verifyBundleOwnedContinuations(db,f.candidate.launch.webDataDirectory);
    const sessionIDs=f.native.prepare('SELECT id FROM session_v2').all().map(row=>row.id),messageIDs=f.native.prepare('SELECT id FROM session_message').all().map(row=>row.id);
    const inspect=()=>inspectBundleHarness(f.candidate.launch.webDataDirectory,{sessionIDs,messageIDs,verifiedContinuations:proofs});
    await fs.rm(f.file);await expect(inspect()).rejects.toMatchObject({code:'bundle_message_reference_lost'});
    await f.writeRecord({...f.record,owner:'changed-owner'});await expect(inspect()).rejects.toMatchObject({code:'bundle_message_reference_lost'});
    await f.writeRecord(f.record);expect((await inspect()).sessionReferences).toContain(f.sessionID);
    f.native.prepare('UPDATE session_inbox SET time_created=time_created+1').run();
    expect(()=>assertBundlePendingInput(db,proofs)).toThrow('migration_pending_input_unsupported');
    f.native.prepare('UPDATE session_inbox SET time_created=time_created-1').run();
    f.native.prepare('UPDATE session_v2 SET title=? WHERE id=?').run('Changed pinned session',f.sessionID);
    expect(()=>assertBundlePendingInput(db,proofs)).toThrow('migration_pending_input_unsupported');
  } finally {f.native.close();}
});

test('existing builder and collection reservation kinds retain their queued restart contracts',async()=>{
  const f=await queuedContinuationFixture();
  try {
    for(const [kind,agent,count]of [['builder_todo','build',1],['collect','orchestrator',0]]){
      const record=structuredClone(f.record);record.agent=agent;record.todoContinuationCount=count;
      record.nativeContinuation.kind=kind;record.nativeContinuation.prompt.agent=agent;
      const prompt=record.nativeContinuation.prompt,content=buildV2PromptContent(prompt.parts);
      const fingerprint=buildV2PromptFingerprint({sessionID:f.sessionID,messageID:record.continuationID,content,selection:prompt,
        objectiveID:prompt.objectiveID,origin:'managed-primary',resume:true,delivery:'queue',planMode:content.planMode});
      const payload={text:content.text,metadata:{devryan:buildDevryanPromptMetadata({origin:'managed-primary',agent,
        providerID:record.providerID,modelID:record.modelID,variant:record.variant,planMode:content.planMode,
        parts:content.segments,objectiveID:prompt.objectiveID,admission:{v:1,fingerprint}},{text:content.text})}};
      f.native.prepare('UPDATE session_v2 SET agent=? WHERE id=?').run(agent,f.sessionID);
      const sourceID=record.nativeContinuation.sourceAssistantMessageID;
      const source=JSON.parse(f.native.prepare('SELECT data FROM session_message WHERE id=?').get(sourceID).data);
      f.native.prepare('UPDATE session_message SET data=? WHERE id=?').run(JSON.stringify({...source,agent}),sourceID);
      f.native.prepare('UPDATE session_inbox SET payload=?').run(JSON.stringify(payload));
      await f.writeRecord(record);expect((await f.verify()).integrity).toBe('verified');
    }
  } finally {f.native.close();}
});

test('canonical synthetic and compaction source parents retain the native sequence ownership proof',async()=>{
  const f=await queuedContinuationFixture();
  try {
    const userID=f.record.nativeContinuation.sourceUserMessageID;
    for(const [type,data]of [['synthetic',{text:'Owned shell completion',time:{created:100}}],
      ['compaction',{status:'completed',reason:'auto',summary:'Owned compact context',recent:'',time:{created:100}}]]){
      f.native.prepare('UPDATE session_message SET type=?,data=? WHERE id=?').run(type,JSON.stringify(data),userID);
      expect((await f.verify()).integrity).toBe('verified');
    }
  } finally {f.native.close();}
});

test('resolved exact cancellation permits rollback and reactivation while actual pending input remains refused',async()=>{
 const f=await queuedContinuationFixture();try{
  const row=f.native.prepare('SELECT * FROM session_inbox').get();
  f.native.prepare('INSERT INTO event_sequence(aggregate_id,seq) VALUES(?,?)').run(f.sessionID+':recovered-input-cancellation',row.enqueued_seq+1);
  f.native.prepare('DELETE FROM session_inbox').run();
  f.native.prepare('INSERT INTO event(id,aggregate_id,seq,created,type,data) VALUES(?,?,?,?,?,?)').run('evt_recoveredCancel:recovered-input',f.sessionID+':recovered-input-cancellation',row.enqueued_seq+1,103,'devryan.recovered-input.cancelled@1',JSON.stringify({version:1,sessionID:f.sessionID,inboxID:row.id,enqueuedSeq:row.enqueued_seq,type:row.type,delivery:row.delivery,payloadHash:recoveredInputHash({type:row.type,delivery:row.delivery,payload:f.payload}),instanceID:'fixture',nativeEvent:{id:'evt_recoveredCancel',type:'session.inbox.cancelled',version:1,aggregateID:f.sessionID,seq:row.enqueued_seq+1}}));
  const {nativeContinuation:_retired,...record}=f.record;
  await f.writeRecord({...record,state:'cancelled',recoveredInputDispositions:[{inputID:row.id,payloadHash:(await import('./native-recovered-input-hash.js')).recoveredInputHash({type:'user',delivery:'queue',payload:f.payload}),enqueuedSeq:row.enqueued_seq,type:'user',delivery:'queue',phase:'cancelled',eventID:'evt_recoveredCancel',eventSeq:row.enqueued_seq+1}]});
  expect((await f.verify()).integrity).toBe('verified');
  const lifecycle=createRuntimeBundleStore({controlRoot:f.controlRoot,withQuiescedSource:f.withQuiescedSource,runMigration:f.runMigration,verifyArtifacts:f.verifyArtifacts,captureCredentials,reconcileRollback:reconciledCredentials});
  const rolled=await lifecycle.rollback({targetBundleID:'baseline',expectedRevision:2});expect(rolled.selection.reconciliationRequired).toBe(false);
  const selected=await lifecycle.select({bundleID:'candidate',expectedRevision:rolled.selection.revision});expect(selected.selectedBundleID).toBe('candidate');
  f.insert();await expect(lifecycle.select({bundleID:'candidate',expectedRevision:selected.revision})).rejects.toMatchObject({code:'migration_pending_input_unsupported'});
 }finally{f.native.close();}
});

test('fresh default startup imports a private empty source and selects only verified native artifacts',async()=>{
 const f=await fixture(),home=path.join(f.root,'fresh-home'),artifactDirectory=path.dirname(f.launchArtifacts.artifactManifestPath);
 await fs.mkdir(home);await fs.copyFile(f.launchArtifacts.artifactManifestPath,path.join(artifactDirectory,'native-bundle.json'));
 const {provisionDefaultNativeBundle}=await import('./native-default-bundle.js');let verifications=0;
 const env={PATH:process.env.PATH},cwd=f.seed.projectMap[0].targetDirectory;
 const controlRoot=await provisionDefaultNativeBundle({env,home,cwd,artifactDirectory,runMigration:f.runMigration,
  verifyArtifacts:async({manifestPath,manifestSha256,launcher})=>{verifications++;const directory=path.dirname(manifestPath);return {directory,manifestPath,manifestSha256,launcher,controller:path.join(directory,path.basename(f.launchArtifacts.controllerBinary)),writer:path.join(directory,path.basename(f.launchArtifacts.writerBinary)),manifest:{inputs:{reviewedPlugins:[]}}};}});
 const binding=readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:controlRoot});expect(binding.descriptor.generation).toBe(2);
 expect(binding.descriptor.checkpoint.generation).toBe(1);expect(verifications).toBeGreaterThan(1);
 expect(binding.descriptor.launch.artifactManifestPath.startsWith(path.join(controlRoot,'artifacts')+path.sep)).toBe(true);
 expect(await fs.stat(path.join(path.dirname(controlRoot),'fresh-native-source')).catch(error=>error.code)).toBe('ENOENT');
 const db=resolveSqliteDriver().open(binding.descriptor.launch.opencodeDatabasePath,{readonly:true});try{expect(db.prepare('SELECT count(*) AS count FROM session_v2').get().count).toBe(0);}finally{db.close();}
 await fs.writeFile(path.join(binding.descriptor.launch.webDataDirectory,'settings.json'),'{"themeId":"current-native","selectedSessionId":"native-session"}');
 const beforeNative=sha256(await fs.readFile(binding.descriptor.launch.opencodeDatabasePath));
 expect(await provisionDefaultNativeBundle({env,home,cwd,artifactDirectory,verifyArtifacts:async()=>{throw Error('selected bundle not reimported');}})).toBe(controlRoot);
 expect(sha256(await fs.readFile(binding.descriptor.launch.opencodeDatabasePath))).toBe(beforeNative);
 expect(JSON.parse(await fs.readFile(path.join(binding.descriptor.launch.webDataDirectory,'settings.json'),'utf8')).selectedSessionId).toBe('native-session');
});
test('fresh default startup reseeds an abandoned first attempt with the owner current setup and leaves v1 plans in place',async()=>{
 const f=await fixture(),home=path.join(f.root,'retry-home'),config=path.join(home,'.config','openchamber'),artifactDirectory=path.dirname(f.launchArtifacts.artifactManifestPath);
 await fs.copyFile(f.launchArtifacts.artifactManifestPath,path.join(artifactDirectory,'native-bundle.json'));
 const plan=path.join(config,'projects','path_a','plans','plan.md');await fs.mkdir(path.dirname(plan),{recursive:true});await fs.writeFile(plan,'# saved v1 plan');
 await fs.writeFile(path.join(config,'projects','.DS_Store'),'\0\0\0\x01Bud1');await fs.writeFile(path.join(config,'projects','path_a.json'),'{broken');
 await fs.writeFile(path.join(config,'settings.json'),JSON.stringify({themeId:'first'}));
 const {provisionDefaultNativeBundle}=await import('./native-default-bundle.js');
 const env={PATH:process.env.PATH},cwd=f.seed.projectMap[0].targetDirectory,options={env,home,cwd,artifactDirectory,runMigration:f.runMigration,
  verifyArtifacts:async({manifestPath,manifestSha256,launcher})=>{const directory=path.dirname(manifestPath);return {directory,manifestPath,manifestSha256,launcher,controller:path.join(directory,path.basename(f.launchArtifacts.controllerBinary)),writer:path.join(directory,path.basename(f.launchArtifacts.writerBinary)),manifest:{inputs:{reviewedPlugins:[]}}};}};
 await expect(provisionDefaultNativeBundle(options)).rejects.toMatchObject({code:'native_setup_json_invalid',relativePath:'projects/path_a.json'});
 const sourceRoot=path.join(home,'.local','state','devryan','fresh-native-source');
 expect(JSON.parse(await fs.readFile(path.join(sourceRoot,'web-data','settings.json'),'utf8'))).toEqual({themeId:'first'});
 expect(await fs.stat(path.join(sourceRoot,'web-data','native-setup-seed.json')).catch(error=>error.code)).toBe('ENOENT');
 // The owner keeps using the old install between attempts.
 await fs.writeFile(path.join(config,'settings.json'),JSON.stringify({themeId:'second'}));await fs.writeFile(path.join(config,'projects','path_a.json'),JSON.stringify({id:'a',path:cwd,selectedSessionId:'old'}));
 const controlRoot=await provisionDefaultNativeBundle(options),binding=readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:controlRoot});
 expect(JSON.parse(await fs.readFile(path.join(binding.descriptor.launch.webDataDirectory,'settings.json'),'utf8')).themeId).toBe('second');
 expect(await fs.readdir(path.join(binding.descriptor.launch.webConfigDirectory,'projects'))).toEqual(['path_a.json']);
 expect(JSON.parse(await fs.readFile(path.join(binding.descriptor.launch.webConfigDirectory,'projects','path_a.json'),'utf8'))).toEqual({id:'a',path:cwd});
 expect(await fs.readFile(plan,'utf8')).toBe('# saved v1 plan');expect(await fs.stat(sourceRoot).catch(error=>error.code)).toBe('ENOENT');
});
test('default startup ignores old conversation databases and never falls back to an ambient runtime',async()=>{
 const f=await fixture(),home=path.join(f.root,'existing-home'),data=path.join(home,'.local','share','opencode');await fs.mkdir(data,{recursive:true});
 const file=path.join(data,'opencode.db');await fs.writeFile(file,'existing accepted work');const before=sha256(await fs.readFile(file));
 const artifactDirectory=path.dirname(f.launchArtifacts.artifactManifestPath);await fs.copyFile(f.launchArtifacts.artifactManifestPath,path.join(artifactDirectory,'native-bundle.json'));
 const {provisionDefaultNativeBundle}=await import('./native-default-bundle.js');
 const controlRoot=await provisionDefaultNativeBundle({env:{},home,cwd:f.root,artifactDirectory,runMigration:f.runMigration,
  verifyArtifacts:async({manifestPath,manifestSha256,launcher})=>{const directory=path.dirname(manifestPath);return {directory,manifestPath,manifestSha256,launcher,controller:path.join(directory,path.basename(f.launchArtifacts.controllerBinary)),writer:path.join(directory,path.basename(f.launchArtifacts.writerBinary)),manifest:{inputs:{reviewedPlugins:[]}}};}});
 expect(readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:controlRoot}).descriptor.generation).toBe(2);
 expect(sha256(await fs.readFile(file))).toBe(before);
 for(const env of [{OPENCODE_HOST:'http://localhost:1'},{OPENCODE_BINARY:'/fixture/opencode'},{OPENCODE_SKIP_START:'true'},{DEVRYAN_OPENCODE_GENERATION:'1'}])await expect(provisionDefaultNativeBundle({env,home,cwd:f.root})).rejects.toMatchObject({code:'native_runtime_configuration_unsupported'});
 const fresh=path.join(f.root,'missing-artifacts-home');await fs.mkdir(fresh);
 await expect(provisionDefaultNativeBundle({env:{},home:fresh,cwd:f.root,artifactDirectory:path.join(f.root,'missing')})).rejects.toMatchObject({code:'native_runtime_artifacts_unverified'});
 expect(await fs.stat(path.join(fresh,'.local','state','devryan','runtime-bundles','selection.json')).catch(error=>error.code)).toBe('ENOENT');
});

test('a fresh bundle is based on the home directory, not the launch directory',async()=>{
 const f=await fixture(),home=path.join(f.root,'launch-home');await fs.mkdir(home);
 const artifactDirectory=path.dirname(f.launchArtifacts.artifactManifestPath);await fs.copyFile(f.launchArtifacts.artifactManifestPath,path.join(artifactDirectory,'native-bundle.json'));
 const {provisionDefaultNativeBundle}=await import('./native-default-bundle.js');
 expect(process.cwd()).not.toBe(home);
 const controlRoot=await provisionDefaultNativeBundle({env:{},home,artifactDirectory,runMigration:f.runMigration,
  verifyArtifacts:async({manifestPath,manifestSha256,launcher})=>{const directory=path.dirname(manifestPath);return {directory,manifestPath,manifestSha256,launcher,controller:path.join(directory,path.basename(f.launchArtifacts.controllerBinary)),writer:path.join(directory,path.basename(f.launchArtifacts.writerBinary)),manifest:{inputs:{reviewedPlugins:[]}}};}});
 const {descriptor}=readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:controlRoot});
 const reviewed=JSON.parse(await fs.readFile(descriptor.launch.reviewedNativeConfigPath,'utf8'));
 expect(reviewed.locations.map(location=>location.directory)).toEqual([await fs.realpath(home)]);
 expect(descriptor.projectMap.map(mapping=>mapping.targetDirectory)).toEqual([await fs.realpath(home)]);
});

const releaseArtifacts=async(f,release,reviewedPlugins=[])=>{
 const directory=path.join(f.root,'release-'+release),files=[];await fs.mkdir(directory);
 for(const name of ['DevRyan-controller','DevRyan-writer']){const bytes=Buffer.from(`fixture ${name} ${release}\n`);await fs.writeFile(path.join(directory,name),bytes);await fs.chmod(path.join(directory,name),0o755);
  files.push({path:name,sha256:sha256(bytes),size:bytes.length,mode:0o755});}
 await fs.writeFile(path.join(directory,'native-bundle.json'),JSON.stringify({schema:1,release,files,inputs:{reviewedPlugins}})+'\n');return directory;
};
const launchDefault=async(f,home,artifactDirectory,runMigration=f.runMigration,captureLogicalSetup)=>{
 const {provisionDefaultNativeBundle}=await import('./native-default-bundle.js');await fs.mkdir(home,{recursive:true});
 return provisionDefaultNativeBundle({env:{PATH:process.env.PATH},home,cwd:f.seed.projectMap[0].targetDirectory,artifactDirectory,runMigration,captureLogicalSetup,
  verifyArtifacts:async({manifestPath,manifestSha256,launcher})=>{const directory=path.dirname(manifestPath);return {directory,manifestPath,manifestSha256,launcher,
   controller:path.join(directory,'DevRyan-controller'),writer:path.join(directory,'DevRyan-writer'),manifest:JSON.parse(await fs.readFile(manifestPath,'utf8'))};}});
};
const draftRoot=home=>path.join(home,'.local','state','devryan','runtime-bundles','bundles','default-native');
const timedOut=async()=>{throw Object.assign(Error('native_migration_timeout'),{code:'native_migration_timeout'});};
test('fresh default startup discards a candidate that died before its preparation seal and prepares again',async()=>{
 const f=await fixture(),home=path.join(f.root,'interrupted-home'),release=await releaseArtifacts(f,'A');
 const copyFile=fs.copyFile,web=path.join(draftRoot(home),'web-data')+path.sep;
 fs.copyFile=async(source,target,...rest)=>{if(String(target).startsWith(web))throw Object.assign(Error('EIO injected'),{code:'EIO'});return copyFile.call(fs,source,target,...rest);};
 try{await expect(launchDefault(f,home,release)).rejects.toMatchObject({code:'EIO'});}finally{fs.copyFile=copyFile;}
 expect(await fs.stat(draftRoot(home)).then(stat=>stat.isDirectory())).toBe(true);
 expect(await fs.stat(path.join(draftRoot(home),'sources','preparation.json')).catch(error=>error.code)).toBe('ENOENT');
 const controlRoot=await launchDefault(f,home,release);
 expect(readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:controlRoot}).descriptor.bundleID).toBe('default-native');
});
test('fresh default startup replaces a draft sealed by an earlier release and regenerates its reviewed plugins',async()=>{
 const f=await fixture(),home=path.join(f.root,'release-home'),plugin={id:'fixture-release-b',manifestDigest:'b'.repeat(64),capabilities:['read']};
 const releaseA=await releaseArtifacts(f,'A'),releaseB=await releaseArtifacts(f,'B',[plugin]);
 await expect(launchDefault(f,home,releaseA,timedOut)).rejects.toMatchObject({code:'native_migration_timeout'});
 expect(await fs.stat(path.join(draftRoot(home),'sources','preparation.json')).then(stat=>stat.isFile())).toBe(true);
 const controlRoot=await launchDefault(f,home,releaseB),binding=readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:controlRoot});
 expect(binding.descriptor.launch.artifactManifestSha256).toBe(sha256(await fs.readFile(path.join(releaseB,'native-bundle.json'))));
 expect(JSON.parse(await fs.readFile(binding.descriptor.launch.reviewedPluginManifestPath,'utf8')).plugins).toEqual([{...plugin,legacySpecs:[]}]);
});
test('fresh default startup resumes its own sealed draft and never resets anything once a bundle is selected',async()=>{
 const f=await fixture(),home=path.join(f.root,'resume-home'),releaseA=await releaseArtifacts(f,'A'),releaseB=await releaseArtifacts(f,'B');
 await expect(launchDefault(f,home,releaseA,timedOut)).rejects.toMatchObject({code:'native_migration_timeout'});
 const preparation=path.join(draftRoot(home),'sources','preparation.json'),sealed=await fs.readFile(preparation);
 const controlRoot=await launchDefault(f,home,releaseA);
 expect(await fs.readFile(preparation)).toEqual(sealed);
 const selection=await fs.readFile(path.join(controlRoot,'selection.json'));
 expect(await launchDefault(f,home,releaseB,timedOut)).toBe(controlRoot);
 expect(await fs.readFile(preparation)).toEqual(sealed);expect(await fs.readFile(path.join(controlRoot,'selection.json'))).toEqual(selection);
});
test('an interrupted stale-draft reset leaves only a .stale sibling that the next launch sweeps before provisioning',async()=>{
 const f=await fixture(),home=path.join(f.root,'sweep-home'),plugin={id:'fixture-release-b',manifestDigest:'b'.repeat(64),capabilities:['read']};
 const releaseA=await releaseArtifacts(f,'A'),releaseB=await releaseArtifacts(f,'B',[plugin]),bundles=path.dirname(draftRoot(home));
 await expect(launchDefault(f,home,releaseA,timedOut)).rejects.toMatchObject({code:'native_migration_timeout'});
 // The reset dies while removing the renamed draft: default-native is already gone.
 const rm=fs.rm;fs.rm=async(target,...rest)=>{if(path.basename(String(target)).startsWith('.stale-'))throw Object.assign(Error('EIO injected'),{code:'EIO'});return rm.call(fs,target,...rest);};
 try{await expect(launchDefault(f,home,releaseB)).rejects.toMatchObject({code:'EIO'});}finally{fs.rm=rm;}
 const [stale,...others]=await fs.readdir(bundles);expect(others).toEqual([]);expect(stale).toMatch(/^\.stale-/);
 expect(await fs.stat(path.join(bundles,stale,'sources','preparation.json')).then(value=>value.isFile())).toBe(true);
 await fs.rm(path.join(bundles,stale,'web-data'),{recursive:true,force:true});
 const controlRoot=await launchDefault(f,home,releaseB),binding=readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:controlRoot});
 expect(await fs.readdir(bundles)).toEqual(['default-native']);expect(binding.descriptor.bundleID).toBe('default-native');
 expect(JSON.parse(await fs.readFile(binding.descriptor.launch.reviewedPluginManifestPath,'utf8')).plugins).toEqual([{...plugin,legacySpecs:[]}]);
 // Once selected, a later unheld launch still sweeps .stale-* leftovers but never resets the selected draft.
 await fs.mkdir(path.join(bundles,'.stale-selected'));expect(await launchDefault(f,home,releaseA,timedOut)).toBe(controlRoot);
 expect(await fs.readdir(bundles)).toEqual(['default-native']);
});
test('a selected unheld launch prunes unreferenced artifact sets, sweeps drafts and finishes a half-deleted seed, but never under a lifecycle lock',async()=>{
 const f=await fixture(),home=path.join(await fs.realpath(os.tmpdir()),`selected-hygiene-${process.pid}-${Date.now()}`);roots.push(home);
 const releaseA=await releaseArtifacts(f,'A'),releaseB=await releaseArtifacts(f,'B'),bundles=path.dirname(draftRoot(home));
 await expect(launchDefault(f,home,releaseA,timedOut)).rejects.toMatchObject({code:'native_migration_timeout'});
 const controlRoot=await launchDefault(f,home,releaseB),artifacts=path.join(controlRoot,'artifacts');
 const shaA=sha256(await fs.readFile(path.join(releaseA,'native-bundle.json'))),shaB=sha256(await fs.readFile(path.join(releaseB,'native-bundle.json')));
 expect((await fs.readdir(artifacts)).sort()).toEqual([shaA,shaB].sort());
 const aged=new Date(Date.now()-2*60*60_000);for(const sha of [shaA,shaB])await fs.utimes(path.join(artifacts,sha),aged,aged);
 await fs.mkdir(path.join(bundles,'.stale-left'));
 // A 2.0.0 in-place removal of the fresh seed was interrupted after selection.
 const sourceRoot=path.join(path.dirname(controlRoot),'fresh-native-source');await fs.mkdir(path.join(sourceRoot,'opencode-config'),{recursive:true});
 await fs.writeFile(path.join(sourceRoot,'opencode-config','opencode.json'),'{}');
 // A lifecycle operation holds the selector: nothing is swept and the launch still succeeds.
 const {withCrossProcessFileLock}=await import('../../../../../harness-runtime/lib/atomic-file.js');
 await withCrossProcessFileLock(path.join(controlRoot,'selection.lock'),async()=>{expect(await launchDefault(f,home,releaseB)).toBe(controlRoot);});
 expect((await fs.readdir(bundles)).sort()).toEqual(['.stale-left','default-native']);expect((await fs.readdir(artifacts)).sort()).toEqual([shaA,shaB].sort());
 expect(await launchDefault(f,home,releaseB)).toBe(controlRoot);
 expect(await fs.readdir(bundles)).toEqual(['default-native']);expect(await fs.readdir(artifacts)).toEqual([shaB]);
 expect(await fs.stat(sourceRoot).catch(error=>error.code)).toBe('ENOENT');
 await expect(createRuntimeBundleStore({controlRoot,allowRecoveredInputStartup:true,runMigration:async()=>{throw Error('fixture no migration');},
  withQuiescedSource:async()=>{throw Error('fixture no checkpoint');},verifyArtifacts:async()=>{}}).verify({bundleID:'default-native',phase:'resume'})).resolves.toMatchObject({integrity:'verified'});
});
// Release fixtures with the reviewed core graphs; launches verify only manifest bytes.
// `launcher`: also ship the built execution launcher, for the owner probe of cold lease recovery.
const builtLauncher=executionArtifacts(path.resolve(import.meta.dirname,'../../../../runtime/darwin-arm64')).launcher;
const pinnedRelease=async(f,version,{launcher=false}={})=>{
 const directory=path.join(f.root,'pinned-'+version),files=[];await fs.mkdir(directory);
 for(const name of ['DevRyan-controller','DevRyan-writer']){const bytes=Buffer.from(`fixture ${name} ${version}\n`);await fs.writeFile(path.join(directory,name),bytes);await fs.chmod(path.join(directory,name),0o755);
  files.push({path:name,sha256:sha256(bytes),size:bytes.length,mode:0o755});}
 if(launcher){
  const bytes=await fs.readFile(builtLauncher).catch(error=>{throw Object.assign(Error(`${builtLauncher} is missing: run bun scripts/build-native-runtime.mjs`),{cause:error});});
  const name=path.basename(builtLauncher);await fs.writeFile(path.join(directory,name),bytes);await fs.chmod(path.join(directory,name),0o755);
  files.push({path:name,sha256:sha256(bytes),size:bytes.length,mode:0o755});
 }
 await fs.writeFile(path.join(directory,'native-bundle.json'),JSON.stringify({schema:1,opencodeVersion:version,files,
  inputs:{reviewedPlugins:[],coreDigest:REVIEWED_NATIVE_CLONE_RELEASES[version]??'0'.repeat(64)},
  compiledContracts:['devryan-v2-clone/1',NATIVE_BUNDLE_CREDENTIAL_CONTRACT,'devryan.bundle.credential-owners/2']})+'\n');return directory;
};
const verifyPinned=async({manifestPath,manifestSha256,launcher})=>{const directory=path.dirname(manifestPath);return {directory,manifestPath,manifestSha256,launcher,
 controller:path.join(directory,'DevRyan-controller'),writer:path.join(directory,'DevRyan-writer'),manifest:JSON.parse(await fs.readFile(manifestPath,'utf8'))};};
const launchPinned=async(f,home,artifactDirectory,credentialProcess,env={})=>{
 const {provisionDefaultNativeBundle}=await import('./native-default-bundle.js');await fs.mkdir(home,{recursive:true});
 return provisionDefaultNativeBundle({env:{PATH:process.env.PATH,...env},home,cwd:f.seed.projectMap[0].targetDirectory,artifactDirectory,runMigration:f.runMigration,credentialProcess,
  verifyArtifacts:verifyPinned});
};
const startupUpgradeFixture=async(name,{launcher=false,from='2.0.20'}={})=>{
 const f=await fixture(),home=path.join(f.root,name),older=await pinnedRelease(f,from,{launcher}),pinned=await pinnedRelease(f,TARGET_OPENCODE_VERSION);
 const captures=[];
 const credentialProcess=async({descriptor,action,assertHeld})=>{await assertHeld();expect(action.action).toBe('capture');captures.push(descriptor.bundleID);return captureCredentials();};
 const controlRoot=await launchPinned(f,home,older);recordStartupBundleUpgradeFailure(null);
 // Dummy older executables use the current importer; restore their historical fixture schema.
 const baseline=readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:controlRoot});
 const result={f,home,older,pinned,controlRoot,captures,credentialProcess,launch:(release,process=credentialProcess,env)=>launchPinned(f,home,release,process,env),
  binding:()=>readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:controlRoot})};
 await fs.copyFile(baseline.descriptor.launch.opencodeDatabasePath,path.join(f.root,'imported.db'));
 const database=resolveSqliteDriver().open(baseline.descriptor.launch.opencodeDatabasePath);
 try{
  // Undo 2.6.6's session doorbell.
  database.exec("DROP INDEX session_v2_doorbell_idx; ALTER TABLE session_v2 DROP COLUMN doorbell; DELETE FROM migration WHERE id='20261218030000_session_doorbell'");
  if(from==='2.6.1')return result;
  // Undo 2.6.1's 19 migrations (its new tables, the inbox wake column and the session parent index change; its schedule drop leaves nothing to undo below 2.2.1).
  database.exec(`DROP TABLE session_asset; DROP TABLE blob_ref_v2; DROP TABLE blob_v2; DROP TABLE codemode_repl_blob_ref; DROP TABLE codemode_repl_blob;
   DROP TABLE codemode_repl_session; DROP TABLE artifact; DROP TABLE automation; DROP TABLE env_secret; DROP TABLE machine; DROP TABLE space;
   ALTER TABLE session_inbox DROP COLUMN wake_on_restart; DROP INDEX session_v2_parent_time_updated_idx; CREATE INDEX \`session_v2_parent_idx\` ON \`session_v2\` (\`parent_id\`);
   DELETE FROM migration WHERE id IN ('20261116043204_automation','20261116181958_automation_event_position','20261116213417_automation_active_index','20261119211416_machine','20261120004954_machine-key','20261123115523_space','20261125001949_artifact','20261125002931_artifact-provider','20261130201611_blob_catalog','20261201211559_inbox_wake_on_restart','20261202041631_blob_hash','20261202051500_blob_hash_cleanup','20261203211648_session_parent_time_updated','20261206024613_codemode_repl','20261206082423_codemode_repl_metadata','20261209143635_add_env_secret','20261209191917_session_media_blobs','20261210063519_automation_timeout','20261211112203_session_asset');`);
  if(from==='2.2.6'){
   // 2.6.1 replaced the schedule table; the installed package still carries the statements that made it.
   for(const id of ['20261026223005_schedule','20261029165540_schedule_checks'])
    for(const statement of (await import(`@opencode/core/database/migration/${id}`)).default.statements)database.exec(statement);
   return result;
  }
  database.exec("ALTER TABLE project DROP COLUMN time_archived; DELETE FROM migration WHERE id IN ('20261007190000_azure_cli_external_credential','20261010180456_project_time_archived')");
  // Undo 2.2.5's job table, 2.2.2's session_part table and time_busy column, 2.2.0's blob store and its session_pending drop (reviewed 2.0.32 DDL).
  database.exec(`DROP TABLE job; DROP TABLE session_part; ALTER TABLE session_v2 DROP COLUMN time_busy; DROP TABLE blob_ref; DROP TABLE blob;
   CREATE TABLE \`session_pending\` (\`id\` text PRIMARY KEY, \`session_id\` text NOT NULL, \`type\` text NOT NULL, \`data\` text NOT NULL, \`delivery\` text,
    \`admitted_seq\` integer NOT NULL, \`time_created\` integer NOT NULL,
    CONSTRAINT \`fk_session_pending_session_id_session_v2_id_fk\` FOREIGN KEY (\`session_id\`) REFERENCES \`session_v2\`(\`id\`) ON DELETE CASCADE);
   CREATE INDEX \`session_pending_session_delivery_seq_idx\` ON \`session_pending\` (\`session_id\`,\`delivery\`,\`admitted_seq\`);
   CREATE UNIQUE INDEX \`session_pending_session_compaction_idx\` ON \`session_pending\` (\`session_id\`) WHERE "session_pending"."type" = 'compaction';
   CREATE UNIQUE INDEX \`session_pending_session_admitted_seq_idx\` ON \`session_pending\` (\`session_id\`,\`admitted_seq\`);
   DELETE FROM migration WHERE id IN ('20261024002554_session_allowance','20261024175301_drop_session_allowance','20261025123711_blob','20261025154125_drop_session_pending','20261026223005_schedule','20261029002625_session_part','20261029073502_session_time_busy','20261029165540_schedule_checks','20261030054400_job');`);
 }finally{database.close();}
 return result;
};
// Source and rollback verification accept installed bundles built by the previous Bun
// pin; a new target and the current selection accept only the current pin.
const PREVIOUS_BUNDLE_BUN='1.4.3';
test('cold owner upgrades a bundle built by the previous Bun while target verification stays current-only',async()=>{
 const {isAcceptedBundleBunVersion,NATIVE_BUNDLE_BUN_VERSION}=await import('./native-artifacts.js');
 const {provisionDefaultNativeBundle}=await import('./native-default-bundle.js');
 const {upgradeSelectedNativeBundleAtStartup}=await import('./native-bundle-startup-upgrade.js');
 const f=await fixture(),home=path.join(f.root,'bun-pin-home'),old=await pinnedRelease(f,TARGET_OPENCODE_VERSION);
 const target=path.join(f.root,'bun-current-target');await fs.cp(old,target,{recursive:true});
 const targetManifestPath=path.join(target,'native-bundle.json'),targetManifest=JSON.parse(await fs.readFile(targetManifestPath,'utf8'));
 targetManifest.fixtureHostUpdate=true;await fs.writeFile(targetManifestPath,JSON.stringify(targetManifest)+'\n');
 const writeBun=async(directory,version)=>{
  const file=path.join(directory,'native-bundle.json'),manifest=JSON.parse(await fs.readFile(file,'utf8'));
  manifest.fixtureBunVersion=version;
  await fs.writeFile(file,JSON.stringify(manifest)+'\n');
 };
 const previous=PREVIOUS_BUNDLE_BUN,current=NATIVE_BUNDLE_BUN_VERSION;expect(previous).not.toBe(current);
 await writeBun(old,previous);await writeBun(target,current);await fs.mkdir(home);
 let previousApplication=true;const calls=[];
 // Real copied stores and selector; dummy executables retain the standard fixture seam.
 // The production source/target identity policy decides each artifact acceptance.
 const verifyArtifacts=async({manifestPath,manifestSha256,launcher,purpose})=>{
  const bytes=await fs.readFile(manifestPath),manifest=JSON.parse(bytes.toString('utf8')),directory=path.dirname(manifestPath);
  expect(sha256(bytes)).toBe(manifestSha256);
  const version=manifest.fixtureBunVersion;calls.push({version,purpose});
  if(version!==current&&!(previousApplication&&version===previous)&&!isAcceptedBundleBunVersion(version,purpose))
   throw Object.assign(Error('native_runtime_artifacts_unverified'),{code:'native_runtime_artifacts_unverified'});
  return {directory,manifestPath,manifestSha256,launcher,controller:path.join(directory,'DevRyan-controller'),writer:path.join(directory,'DevRyan-writer'),manifest};
 };
 const credentialProcess=async({action,assertHeld})=>{await assertHeld();expect(action.action).toBe('capture');return captureCredentials();};
 const controlRoot=await provisionDefaultNativeBundle({env:{PATH:process.env.PATH},home,cwd:f.seed.projectMap[0].targetDirectory,
  artifactDirectory:old,verifyArtifacts,runMigration:f.runMigration,credentialProcess});
 previousApplication=false;const before=readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:controlRoot});
 await expect(f.store.verify({bundleID:'baseline',phase:'prepared',artifactPurpose:'bundle-source'})).rejects.toMatchObject({code:'bundle_artifact_generation_mismatch'});
 const sourceDb=resolveSqliteDriver().open(before.descriptor.launch.opencodeDatabasePath,{readonly:true});
 let sessions;try{sessions=sourceDb.prepare('SELECT id FROM session_v2 ORDER BY id').all();}finally{sourceDb.close();}
 const invoke=()=>upgradeSelectedNativeBundleAtStartup({controlRoot,artifactDirectory:target,env:{PATH:process.env.PATH},verifyArtifacts,credentialProcess,log:{info(){},warn(){}}});
 await expect(verifyArtifacts({manifestPath:before.descriptor.launch.artifactManifestPath,manifestSha256:before.descriptor.launch.artifactManifestSha256,
  launcher:path.join(path.dirname(before.descriptor.launch.artifactManifestPath),'DevRyan-execution-darwin-arm64')})).rejects.toMatchObject({code:'native_runtime_artifacts_unverified'});
 // An old pin cannot masquerade as a new target, even though it is reviewed as a source.
 await writeBun(target,previous);expect(await invoke()).toMatchObject({status:'failed'});
 expect(readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:controlRoot}).selection.revision).toBe(1);
 await writeBun(target,'1.4.5');expect(await invoke()).toMatchObject({status:'failed'});
 expect(readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:controlRoot}).selection.revision).toBe(1);
 await writeBun(target,current);expect(await invoke()).toMatchObject({status:'upgraded',mode:'rebind',revision:2});
 // The OpenCode core is unchanged, so the selected bundle keeps its data and only rebinds its artifacts.
 const after=readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:controlRoot});
 expect(after.selection).toMatchObject({selectedBundleID:before.descriptor.bundleID,previousBundleID:before.selection.previousBundleID});
 expect(after.descriptor.launch.opencodeDatabasePath).toBe(before.descriptor.launch.opencodeDatabasePath);
 expect(after.descriptor.launch.artifactManifestSha256).toBe(sha256(await fs.readFile(path.join(target,'native-bundle.json'))));
 const copied=resolveSqliteDriver().open(after.descriptor.launch.opencodeDatabasePath,{readonly:true});
 try{expect(copied.prepare('SELECT id FROM session_v2 ORDER BY id').all()).toEqual(sessions);}finally{copied.close();}
 expect(calls.some(call=>call.version===previous&&call.purpose==='bundle-source')).toBe(true);
 expect(calls.some(call=>call.version===current&&call.purpose===undefined)).toBe(true);
},60_000);
test('rollback with a ringing doorbell refuses while its work is queued, and later leaves the bell with the retained bundle',async()=>{
 const f=await recoveryFixture(reconciledCredentials),baseline=path.join(f.controlRoot,'bundles','baseline','opencode','opencode.db');
 const before=sha256(await fs.readFile(baseline)),file=f.candidate.launch.opencodeDatabasePath;
 const native=run=>{const db=resolveSqliteDriver().open(file);try{return run(db);}finally{db.close();}};
 const sessionID=native(db=>db.prepare('SELECT id FROM session_v2 ORDER BY id LIMIT 1').get().id);
 // New work under the newer runtime: an admitted prompt whose drain has not started yet.
 native(db=>{db.prepare("INSERT INTO session_inbox(id,session_id,type,payload,delivery,enqueued_seq,time_created) VALUES('msg_ringing',?,'user','{\"text\":\"queued after the upgrade\"}','queue',900,1)").run(sessionID);
  db.prepare('UPDATE session_v2 SET doorbell=1 WHERE id=?').run(sessionID);});
 const state=()=>native(db=>({inbox:db.prepare('SELECT id FROM session_inbox').all().map(row=>row.id),ringing:db.prepare('SELECT id FROM session_v2 WHERE doorbell=1').all().map(row=>row.id)}));
 await expect(f.store.rollback({targetBundleID:'baseline',expectedRevision:2})).rejects.toMatchObject({code:'migration_pending_input_unsupported'});
 expect((await f.store.readSelected()).selection).toMatchObject({revision:2,selectedBundleID:'candidate',reconciliationRequired:false});
 expect(state()).toEqual({inbox:['msg_ringing'],ringing:[sessionID]});
 // Once the work is settled a bell alone holds nothing back: it stays in the retained bundle and never reaches the older database.
 native(db=>db.prepare('DELETE FROM session_inbox').run());
 expect((await f.store.rollback({targetBundleID:'baseline',expectedRevision:2})).selection).toMatchObject({revision:3,transition:'rollback',selectedBundleID:'baseline',reconciliationRequired:false});
 expect(state()).toEqual({inbox:[],ringing:[sessionID]});expect(sha256(await fs.readFile(baseline))).toBe(before);
 // The retained bundle is the running one from here on: a prompt queued there, also on a reverted session, never stops its start.
 const kept=resolveSqliteDriver().open(baseline);
 const boot=()=>createRuntimeBundleStore({controlRoot:f.controlRoot,allowRecoveredInputStartup:true,runMigration:async()=>{throw Error('fixture no migration');},
  withQuiescedSource:async()=>{throw Error('fixture no checkpoint');},verifyArtifacts:async()=>{}}).verify({bundleID:'baseline',phase:'resume'});
 try{
  const id=kept.prepare('SELECT id FROM session_v2 ORDER BY id LIMIT 1').get().id;
  kept.prepare("INSERT INTO session_inbox(id,session_id,type,payload,delivery,enqueued_seq,time_created) VALUES('msg_later',?,'user','{\"text\":\"queued after the rollback\"}','queue',901,1)").run(id);
  const {id:messageID}=kept.prepare('SELECT id FROM session_message WHERE session_id=? ORDER BY seq LIMIT 1').get(id);
  for(const revert of [null,JSON.stringify({messageID,files:[]})]){
   kept.prepare('UPDATE session_v2 SET revert=? WHERE id=?').run(revert,id);await expect(boot()).resolves.toMatchObject({integrity:'verified'});
  }
  expect(kept.prepare('SELECT id FROM session_inbox').all()).toEqual([{id:'msg_later'}]);
 }finally{kept.close();}
});
test('explicit rollback keeps the prior-Bun rollback purpose through final selector verification',async()=>{
 const {isAcceptedBundleBunVersion}=await import('./native-artifacts.js');
 const f=await recoveryFixture(reconciledCredentials),priorWeb=path.join(f.controlRoot,'bundles','baseline','web-data');
 const scoped=createRuntimeBundleStore({...f.options,reconcileRollback:reconciledCredentials,verifyArtifacts:async input=>{
  if(input.launch.webDataDirectory===priorWeb&&!isAcceptedBundleBunVersion(PREVIOUS_BUNDLE_BUN,input.purpose))
   throw Object.assign(Error('native_runtime_artifacts_unverified'),{code:'native_runtime_artifacts_unverified'});
  return f.verifyArtifacts(input);
 }});
 const rolled=await scoped.rollback({targetBundleID:'baseline',expectedRevision:2});
 expect(rolled.selection).toMatchObject({revision:3,transition:'rollback',selectedBundleID:'baseline',reconciliationRequired:false});
 await expect(scoped.select({bundleID:'baseline',expectedRevision:3})).rejects.toMatchObject({code:'native_runtime_artifacts_unverified'});
 expect((await scoped.readSelected()).selection.revision).toBe(3);
});
test('resume cannot activate a retained previous-Bun candidate using source verification authority',async()=>{
 const {isAcceptedBundleBunVersion}=await import('./native-artifacts.js');
 const f=await recoveryFixture(async()=>({status:'blocked',reason:'bundle_credential_conflict'}));
 await f.store.rollback({targetBundleID:'baseline',expectedRevision:2});
 const candidateWeb=f.candidate.launch.webDataDirectory;
 const scoped=createRuntimeBundleStore({...f.options,verifyArtifacts:async input=>{
  if(input.launch.webDataDirectory===candidateWeb&&!isAcceptedBundleBunVersion(PREVIOUS_BUNDLE_BUN,input.purpose))
   throw Object.assign(Error('native_runtime_artifacts_unverified'),{code:'native_runtime_artifacts_unverified'});
  return f.verifyArtifacts(input);
 }});
 await expect(scoped.resume({expectedRevision:3})).rejects.toMatchObject({code:'native_runtime_artifacts_unverified'});
 expect((await scoped.readSelected()).selection).toMatchObject({revision:3,reconciliationRequired:true});
});
test('default startup upgrades a selected bundle below the version pin through the cold lifecycle and keeps it for rollback',async()=>{
 const u=await startupUpgradeFixture('startup-upgrade-home'),before=u.binding();
 expect(before.descriptor.bundleID).toBe('default-native');
 const db=resolveSqliteDriver().open(before.descriptor.launch.opencodeDatabasePath,{readonly:true});
 let sessions;try{sessions=db.prepare('SELECT id FROM session_v2 ORDER BY id').all();}finally{db.close();}
 expect(await u.launch(u.pinned)).toBe(u.controlRoot);
 const after=u.binding(),shipped=sha256(await fs.readFile(path.join(u.pinned,'native-bundle.json')));
 expect(after.selection).toMatchObject({revision:2,selectedBundleID:nativeUpgradeBundleID(shipped,1),previousBundleID:'default-native',transition:'activate',reconciliationRequired:false});
 expect(after.descriptor).toMatchObject({sourceBundleID:'default-native',launch:{artifactManifestSha256:shipped}});
 expect(u.captures).toEqual(['default-native','default-native']);expect(readStartupBundleUpgradeFailure()).toBe(null);
 const copied=resolveSqliteDriver().open(after.descriptor.launch.opencodeDatabasePath,{readonly:true});
 try{expect(copied.prepare('SELECT id FROM session_v2 ORDER BY id').all()).toEqual(sessions);}finally{copied.close();}
 // The rollback target and its retained artifacts stay; a later launch is a no-op.
 expect(await fs.stat(before.descriptor.launch.opencodeDatabasePath).then(stat=>stat.isFile())).toBe(true);
 expect((await fs.readdir(path.join(u.controlRoot,'artifacts'))).filter(name=>/^[a-f0-9]{64}$/.test(name))).toHaveLength(2);
 expect(await u.launch(u.pinned,async()=>{throw Error('current selection never upgrades again');})).toBe(u.controlRoot);
 expect(u.binding().selection.revision).toBe(2);
},60_000);
test('a prompt queued on a reverted session never stops the start: the retained runtime starts with it and the upgrade follows',async()=>{
 const u=await startupUpgradeFixture('upgrade-queued-revert',{from:'2.6.1'}),before=u.binding(),launch=before.descriptor.launch;
 const native=run=>{const db=resolveSqliteDriver().open(launch.opencodeDatabasePath);try{return run(db);}finally{db.close();}};
 native(db=>{
  db.prepare("INSERT INTO project(id,worktree,time_created,time_updated,sandboxes) VALUES('prj_kept',?,1,1,'[]')").run(u.home);
  db.prepare("INSERT INTO session_v2(id,project_id,slug,directory,title,version,time_created,time_updated,revert) VALUES('ses_kept','prj_kept','kept',?,'Kept conversation','2.6.1',1,1,?)").run(u.home,JSON.stringify({messageID:'msg_kept',files:[]}));
  db.prepare("INSERT INTO session_message(id,session_id,type,seq,time_created,time_updated,data) VALUES('msg_kept','ses_kept','user',1,1,1,?)").run(JSON.stringify({time:{created:1},text:'kept text'}));
  db.prepare("INSERT INTO session_inbox(id,session_id,type,payload,delivery,enqueued_seq,time_created) VALUES('msg_waiting','ses_kept','user','{\"text\":\"waiting\"}','queue',900,1)").run();
 });
 const queued=native(db=>db.prepare('SELECT * FROM session_inbox').all());
 // The check `application.js` runs before it serves anything.
 const boot=()=>createRuntimeBundleStore({controlRoot:u.controlRoot,allowRecoveredInputStartup:true,runMigration:async()=>{throw Error('fixture no migration');},
  withQuiescedSource:async()=>{throw Error('fixture no checkpoint');},verifyArtifacts:async()=>{}}).verify({bundleID:u.binding().descriptor.bundleID,phase:'resume'});
 const notice=()=>startupNotices().find(row=>row.code==='startup_upgrade_not_applied')?.message;
 // What the person cannot answer for keeps the code: a queued notice, a session they cannot open.
 for(const [apply,restore] of [["UPDATE session_inbox SET type='synthetic'","UPDATE session_inbox SET type='user'"],["UPDATE session_v2 SET time_archived=5","UPDATE session_v2 SET time_archived=NULL"]]){
  native(db=>db.exec(apply));resetStartupFindings();await u.launch(u.pinned);
  expect(notice()).toContain('(migration_pending_input_unsupported)');recordStartupBundleUpgradeFailure(null);native(db=>db.exec(restore));
 }
 for(let start=0;start<2;start++){
  resetStartupFindings();await u.launch(u.pinned);expect(readStartupBundleUpgradeFailure()).toBe('migration_pending_input_unsupported');recordStartupBundleUpgradeFailure(null);
  expect(notice()).toContain('A prompt is still waiting in a session.');
  expect(u.binding().selection).toEqual(before.selection);await expect(boot()).resolves.toMatchObject({integrity:'verified'});
  expect(native(db=>db.prepare('SELECT * FROM session_inbox').all())).toEqual(queued);
 }
 // Discarded, the session is still reverted, which alone defers an upgrade; the redo or the next prompt ends that.
 native(db=>db.exec('DELETE FROM session_inbox'));
 for(const archived of ['5','NULL']){ // An archived session defers it too.
  native(db=>db.exec(`UPDATE session_v2 SET time_archived=${archived}`));resetStartupFindings();
  await u.launch(u.pinned);expect(readStartupBundleUpgradeFailure()).toBe('migration_revert_pending');recordStartupBundleUpgradeFailure(null);
  expect(notice()).toContain('Messages are still undone in a session');
 }
 expect(u.binding().selection).toEqual(before.selection);await expect(boot()).resolves.toMatchObject({integrity:'verified'});
 native(db=>db.exec('UPDATE session_v2 SET revert=NULL'));
 await u.launch(u.pinned);expect(readStartupBundleUpgradeFailure()).toBe(null);
 expect(u.binding().selection).toMatchObject({previousBundleID:before.descriptor.bundleID,transition:'activate'});await expect(boot()).resolves.toMatchObject({integrity:'verified'});
},60_000);
test('a third upgrade removes the first copy, with a repaired host in between',async()=>{
 const u=await startupUpgradeFixture('upgrade-chain-prune',{from:'2.2.6'}),first=u.binding().descriptor.bundleID;
 const names=async()=>(await fs.readdir(path.join(u.controlRoot,'bundles'))).sort(),middle=await pinnedRelease(u.f,'2.6.1'),pin={DEVRYAN_QA_OPENCODE_VERSION:'2.6.1'};
 await u.launch(middle,u.credentialProcess,pin);const second=u.binding().descriptor;expect(second.sourceBundleID).toBe(first);
 // The first start of 2.6.1 migrates the copy; the fixture's importer writes today's schema, so only 2.6.6's doorbell is undone.
 const database=second.launch.opencodeDatabasePath;await fs.copyFile(path.join(u.f.root,'imported.db'),database);
 const db=resolveSqliteDriver().open(database);
 try{db.exec("DROP INDEX session_v2_doorbell_idx; ALTER TABLE session_v2 DROP COLUMN doorbell; DELETE FROM migration WHERE id='20261218030000_session_doorbell'");}finally{db.close();}
 await repairPinnedController(middle,'fixture repaired middle controller\n');await u.launch(middle,u.credentialProcess,pin);
 expect(u.binding().selection).toMatchObject({selectedBundleID:second.bundleID,previousBundleID:first,revision:3});expect(u.binding().descriptor.sourceBundleID).toBe(first);
 expect(await names()).toEqual([first,second.bundleID].sort());
 await u.launch(u.pinned);expect(readStartupBundleUpgradeFailure()).toBe(null);const third=u.binding().descriptor;expect(third.sourceBundleID).toBe(second.bundleID);
 expect(await names()).toEqual([second.bundleID,third.bundleID].sort());
},60_000);
test('going back to the previous runtime and upgrading again keeps the copy that was left, with what was written in it',async()=>{
 const u=await startupUpgradeFixture('upgrade-rolled-back-copy',{from:'2.6.1'}),before=u.binding().descriptor.bundleID;
 await u.launch(u.pinned);const left=u.binding(),database=left.descriptor.launch.opencodeDatabasePath;
 const native=run=>{const db=resolveSqliteDriver().open(database);try{return run(db);}finally{db.close();}};
 native(db=>{db.prepare("INSERT INTO project(id,worktree,time_created,time_updated,sandboxes) VALUES('prj_since',?,1,1,'[]')").run(u.home);
  db.prepare("INSERT INTO session_v2(id,project_id,slug,directory,title,version,time_created,time_updated) VALUES('ses_since','prj_since','since',?,'since','2.6.6',1,1)").run(u.home);});
 await createRuntimeBundleStore({controlRoot:u.controlRoot,runMigration:async()=>{throw Error('fixture no migration');},captureCredentials,reconcileRollback:reconciledCredentials,readProcessIdentity:()=>null,
  verifyArtifacts:({launch})=>verifyPinned({manifestPath:launch.artifactManifestPath,manifestSha256:launch.artifactManifestSha256}),
  withQuiescedSource:(source,action)=>u.f.withQuiescedSource(source,action,u.controlRoot)}).rollback({targetBundleID:before,expectedRevision:left.selection.revision});
 expect(u.binding().selection).toMatchObject({selectedBundleID:before,transition:'rollback'});
 for(let start=0;start<2;start++){
  await u.launch(u.pinned);expect(readStartupBundleUpgradeFailure()).toBe(null);
  expect(u.binding().descriptor.sourceBundleID).toBe(before);expect(u.binding().descriptor.bundleID).not.toBe(left.descriptor.bundleID);
  expect(native(db=>db.prepare('SELECT id FROM session_v2').all().map(row=>row.id))).toEqual(['ses_since']);
 }
},60_000);
// An upgrade that finished its copy and never moved the selector; the old runtime then ran on.
const leftoverCopyFixture=async name=>{
 const u=await startupUpgradeFixture(name,{from:'2.6.1'}),before=u.binding(),launch=before.descriptor.launch;
 const native=(file,run)=>{const db=resolveSqliteDriver().open(file);try{return run(db);}finally{db.close();}};
 const add=id=>native(launch.opencodeDatabasePath,db=>db.prepare("INSERT INTO session_v2(id,project_id,slug,directory,title,version,time_created,time_updated) VALUES(?,'prj_kept',?,?,?,'2.6.1',1,1)").run(id,id,u.home,id));
 native(launch.opencodeDatabasePath,db=>db.prepare("INSERT INTO project(id,worktree,time_created,time_updated,sandboxes) VALUES('prj_kept',?,1,1,'[]')").run(u.home));add('ses_before');
 const file=path.join(u.controlRoot,'selection.json'),bytes=await fs.readFile(file),bundles=path.join(u.controlRoot,'bundles');
 await u.launch(u.pinned);const copy=u.binding();expect(copy.selection.revision).toBe(before.selection.revision+1);
 const copied=await fs.readFile(file);await fs.writeFile(file,bytes);
 add('ses_since');await fs.writeFile(path.join(launch.webDataDirectory,'settings.json'),'{"themeId":"since"}');
 const upgraded=async()=>{
  const after=u.binding();expect(after.selection).toMatchObject({previousBundleID:before.descriptor.bundleID,revision:before.selection.revision+1});
  expect(native(after.descriptor.launch.opencodeDatabasePath,db=>db.prepare('SELECT id FROM session_v2 ORDER BY id').all().map(row=>row.id))).toEqual(['ses_before','ses_since']);
  expect(await fs.readFile(path.join(after.descriptor.launch.webDataDirectory,'settings.json'),'utf8')).toBe('{"themeId":"since"}');
 };
 return {u,before,copy,file,copied,bundles,upgraded,names:async()=>(await fs.readdir(bundles)).sort()};
};
test('an upgrade stopped between its finished copy and the selection copies again at the next start, so work done since is not lost',async()=>{
 const {u,upgraded}=await leftoverCopyFixture('upgrade-stale-copy');
 await u.launch(u.pinned);expect(readStartupBundleUpgradeFailure()).toBe(null);await upgraded();
},60_000);
test('the Update button copies again as well when an earlier attempt left its finished copy',async()=>{
 const {u,before,upgraded}=await leftoverCopyFixture('upgrade-stale-copy-button');
 const lifecycle=await coldLifecycle(u,before,u.credentialProcess);
 expect(await lifecycle.upgrade({expectedRevision:before.selection.revision})).toMatchObject({mode:'clone',state:'restart_required'});await upgraded();
},60_000);
test('a leftover copy that became the selected or the previous bundle meanwhile is never removed',async()=>{
 const {u,before,copy,file,copied,names}=await leftoverCopyFixture('upgrade-stale-copy-race'),bundleID=copy.descriptor.bundleID,all=await names();
 const store=createRuntimeBundleStore({controlRoot:u.controlRoot,allowRecoveredInputStartup:true,runMigration:async()=>{throw Error('fixture no migration');},
  withQuiescedSource:async()=>{throw Error('fixture no checkpoint');},verifyArtifacts:async()=>{}});
 const discard=()=>store.discardCandidate({bundleID,expectedRevision:before.selection.revision});
 // The selector moves to the copy after the upgrade read it and before the removal gets the lock.
 let racing;
 await withCrossProcessFileLock(path.join(u.controlRoot,'selection.lock'),async()=>{
  racing=discard().then(()=>'removed',error=>error.code);await new Promise(resolve=>setTimeout(resolve,200));expect(await names()).toEqual(all);
  await fs.writeFile(file,copied);
 });
 expect(await racing).toBe('bundle_selection_revision_conflict');expect(await names()).toEqual(all);
 expect(u.binding().descriptor.bundleID).toBe(bundleID);
 const selection=JSON.parse(copied);
 await fs.writeFile(file,JSON.stringify({...selection,revision:before.selection.revision}));await expect(discard()).rejects.toMatchObject({code:'bundle_candidate_selected'});
 await fs.writeFile(file,JSON.stringify({...before.selection,previousBundleID:bundleID}));await expect(discard()).rejects.toMatchObject({code:'bundle_candidate_selected'});
 expect(await names()).toEqual(all);
},60_000);
test('a crash between setting a leftover copy aside and removing it leaves nothing that is ever selected',async()=>{
 const {u,before,copy,bundles,names,upgraded}=await leftoverCopyFixture('upgrade-stale-copy-crash'),rm=fs.rm;
 const lifecycle=await coldLifecycle(u,before,u.credentialProcess);
 const crash=vi.spyOn(fs,'rm').mockImplementation(async(target,...rest)=>{if(path.dirname(String(target))===bundles)throw Object.assign(Error('killed'),{code:'EIO'});return rm(target,...rest);});
 try{await expect(lifecycle.upgrade({expectedRevision:before.selection.revision})).rejects.toMatchObject({code:'EIO'});}finally{crash.mockRestore();}
 const left=await names();expect(left).not.toContain(copy.descriptor.bundleID);
 const aside=left.filter(name=>name.startsWith('.stale-'));expect(aside).toHaveLength(1);
 await expect(readRuntimeBundleDescriptor(u.controlRoot,aside[0])).rejects.toMatchObject({code:expect.stringMatching(/^bundle_/)});
 expect(u.binding().selection).toEqual(before.selection);
 await u.launch(u.pinned);await upgraded();expect((await names()).filter(name=>name.startsWith('.'))).toEqual([]);
},60_000);
test.each(['2.6.1','2.2.6'])('a %s profile keeps its conversations and settings through a refused, a failed and a finished upgrade',async from=>{
 const u=await startupUpgradeFixture('upgrade-from-'+from,{from}),before=u.binding(),launch=before.descriptor.launch;
 expect(inspectNativeCloneLayout(launch.opencodeDatabasePath)).toEqual({...reviewedNativeCloneSourceLayout(from,'fresh-install')});
 const contents=file=>{const db=resolveSqliteDriver().open(file,{readonly:true});try{return {sessions:db.prepare('SELECT id,title,project_id FROM session_v2 ORDER BY id').all(),
  messages:db.prepare('SELECT id,session_id,type,data FROM session_message ORDER BY id').all(),credentials:db.prepare('SELECT * FROM credential ORDER BY id').all()};}finally{db.close();}};
 const settings=path.join(launch.webDataDirectory,'settings.json');await fs.writeFile(settings,'{"themeId":"kept"}');
 const native=run=>{const db=resolveSqliteDriver().open(launch.opencodeDatabasePath);try{return run(db);}finally{db.close();}};
 native(db=>{
  db.prepare("INSERT INTO project(id,worktree,time_created,time_updated,sandboxes) VALUES('prj_kept',?,1,1,'[]')").run(u.home);
  db.prepare("INSERT INTO session_v2(id,project_id,slug,directory,title,version,time_created,time_updated) VALUES('ses_kept','prj_kept','kept',?,'Kept conversation',?,1,1)").run(u.home,from);
  db.prepare("INSERT INTO session_message(id,session_id,type,seq,time_created,time_updated,data) VALUES('msg_kept','ses_kept','user',1,1,1,?)").run(JSON.stringify({time:{created:1},text:'kept text'}));
 });
 const source=contents(launch.opencodeDatabasePath);expect(source.sessions).toHaveLength(1);expect(source.messages).toHaveLength(1);
 // Work still queued on the old runtime refuses the upgrade; nothing is copied, lost or marked, and it stays selected.
 native(db=>{db.prepare("INSERT INTO session_inbox(id,session_id,type,payload,delivery,enqueued_seq,time_created) VALUES('msg_waiting',?,'user','{\"text\":\"waiting\"}','queue',900,1)").run(source.sessions[0].id);
  if(from==='2.6.1')db.exec('UPDATE session_inbox SET wake_on_restart=1');});
 await expect(u.launch(u.pinned)).resolves.toBe(u.controlRoot);
 expect(readStartupBundleUpgradeFailure()).toBe('migration_pending_input_unsupported');recordStartupBundleUpgradeFailure(null);
 expect(u.binding().selection).toEqual(before.selection);
 expect(native(db=>db.prepare('SELECT * FROM session_inbox').all())).toMatchObject([{id:'msg_waiting',...from==='2.6.1'?{wake_on_restart:1}:{}}]);
 native(db=>db.exec('DELETE FROM session_inbox'));
 // Killed or refused before the selector moves: the old runtime stays selected.
 await u.launch(u.pinned,async()=>{throw Object.assign(Error('EIO injected'),{code:'EIO'});});
 expect(readStartupBundleUpgradeFailure()).not.toBe(null);recordStartupBundleUpgradeFailure(null);
 expect(u.binding().selection).toEqual(before.selection);expect(contents(launch.opencodeDatabasePath)).toEqual(source);
 await u.launch(u.pinned);const after=u.binding();
 expect(readStartupBundleUpgradeFailure()).toBe(null);
 expect(after.selection).toMatchObject({previousBundleID:before.descriptor.bundleID,transition:'activate',reconciliationRequired:false});
 expect(contents(after.descriptor.launch.opencodeDatabasePath)).toEqual(source);
 expect(await fs.readFile(path.join(after.descriptor.launch.webDataDirectory,'settings.json'),'utf8')).toBe('{"themeId":"kept"}');
 expect(contents(launch.opencodeDatabasePath)).toEqual(source);
},60_000);
// Stop while a background command had just ended: OpenCode keeps its notice queued. 2.2.6 does not even start with it.
const waitingNoticeFixture=async(name,from,sessions=['ses_stopped'])=>{
 const u=await startupUpgradeFixture(name,{from}),launch=u.binding().descriptor.launch,directory=await fs.realpath(u.f.seed.projectMap[0].targetDirectory);
 const native=(run,file=launch.opencodeDatabasePath)=>{const db=resolveSqliteDriver().open(file);try{return run(db);}finally{db.close();}};
 const session=id=>native(db=>{db.prepare("INSERT INTO session_v2(id,project_id,slug,directory,title,version,time_created,time_updated) VALUES(?,'prj_kept',?,?,?,?,1,1)").run(id,id,directory,id,from);
  const say=db.prepare('INSERT INTO session_message(id,session_id,type,seq,time_created,time_updated,data) VALUES(?,?,?,?,1,1,?)');
  say.run(`msg_${id}`,id,'user',1,JSON.stringify({time:{created:1},text:id}));
  say.run(`msg_${id}_reply`,id,'assistant',2,JSON.stringify({time:{created:1,completed:2},agent:'builder',model:{providerID:'devryan-smoke',id:'smoke-write'},content:[],finish:'stop'}));});
 const enqueue=(id,sessionID,type,payload,delivery='steer')=>native(db=>db.prepare('INSERT INTO session_inbox(id,session_id,type,payload,delivery,enqueued_seq,time_created) VALUES(?,?,?,?,?,900,1)').run(id,sessionID,type,JSON.stringify(payload),delivery));
 native(db=>db.prepare("INSERT INTO project(id,worktree,time_created,time_updated,sandboxes) VALUES('prj_kept',?,1,1,'[]')").run(directory));for(const id of sessions)session(id);
 const root=path.join(launch.webDataDirectory,'harness','session-mutations',changeKey(directory)),keys=[],open=(base=root)=>openChangeStore(base,path.join(base,'git'));
 const hosts=ledgerHosts(),runtime=hosts.create({directory:path.dirname(root)});
 try{
  for(const id of sessions){
   const lease=await runtime.begin({directory,sessionID:id,userMessageID:`msg_${id}`,messageID:`msg_${id}_reply`,callID:`call_${id}`}),job={directory,sessionID:id,jobID:`sh_${id}`,notificationID:`msg_${id}_notice`};
   await runtime.claimLease({directory,token:lease.token,kind:'process'});
   await runtime.bindNativeShellJob({...job,token:lease.token,userMessageID:`msg_${id}`,messageID:`msg_${id}_reply`,callID:`call_${id}`,command:'sleep 4; echo done'});await runtime.bindNativeShellNotification(job);
   await fs.writeFile(path.join(path.dirname(lease.viewDirectory),'termination.json'),JSON.stringify({terminated:true,confined:true,exitCode:0,cancelled:false}),{flag:'wx',mode:0o600});
   await runtime.finish({directory,token:lease.token});await runtime.cleanupLease({directory,token:lease.token});keys.push([id,`leases/${changeKey(lease.token)}.json`]);
   for(const operation of [`shell.complete:sh_${id}`,'shell.complete:sh_unrelated'])await runtime.deferNativeContinuation({directory,sessionID:id,operation});
  }
  await runtime.drain();const db=keys.length&&await open();
  for(const [id,key] of keys){
   const jobID=`sh_${id}`,command='sleep 4; echo done',text=from==='2.2.6'?`<shell id="${jobID}" state="completed" command="${command}">\ndone\n</shell>`:`<background-result kind="shell" id="${jobID}" state="completed">\ndone\n</background-result>`;
   const payload={text,description:command,metadata:{source:'shell',jobID,shellID:jobID,state:'completed',exit:0,devryan:{v:1,origin:'native_shell',planMode:false,admission:{v:1,fingerprint:'a'.repeat(64)}}}};
   enqueue(`msg_${id}_notice`,id,'synthetic',payload);
   db.set(key,{...await db.get(key),nativeShellJob:{jobID,command,notificationID:`msg_${id}_notice`,itemHash:recoveredInputHash({type:'synthetic',delivery:'steer',payload}),itemDelivery:'steer',deliveredID:`msg_${id}_notice`}});
  }
  if(db)await db.commit();
 }finally{await hosts.close();}
 const launched=async()=>{resetStartupFindings();recordStartupBundleUpgradeFailure(null);await u.launch(u.pinned);const code=readStartupBundleUpgradeFailure();recordStartupBundleUpgradeFailure(null);return code;};
 const inbox=(file=launch.opencodeDatabasePath)=>native(db=>db.prepare('SELECT id FROM session_inbox ORDER BY id').all().map(row=>row.id),file);
 // The check `application.js` runs before it serves anything.
 const boot=()=>createRuntimeBundleStore({controlRoot:u.controlRoot,allowRecoveredInputStartup:true,runMigration:async()=>{throw Error('fixture no migration');},
  withQuiescedSource:async()=>{throw Error('fixture no checkpoint');},verifyArtifacts:async()=>{}}).verify({bundleID:u.binding().descriptor.bundleID,phase:'resume'});
 return {u,native,session,enqueue,open,root,keys,launched,inbox,boot,launch};
};
test.each(['2.2.6','2.6.1'])('the waiting notice of a background command that ended never holds back the upgrade of a %s profile',async from=>{
 const w=await waitingNoticeFixture('upgrade-waiting-notice-'+from,from,['ses_stopped','ses_other']),before=w.u.binding(),waiting=['msg_ses_other_notice','msg_ses_stopped_notice'];
 expect(await w.launched()).toBe(null);
 const after=w.u.binding();expect(after.selection).toMatchObject({previousBundleID:before.descriptor.bundleID,transition:'activate'});
 expect(readStartupFindings().filter(row=>row.code==='bundle_inbox_notice_undelivered').map(row=>row.key)).toEqual(waiting);expect(startupNotices()).toEqual([]);
 // The copy leaves the rows out and says so in its ledger; the source keeps everything.
 expect(w.inbox(after.descriptor.launch.opencodeDatabasePath)).toEqual([]);expect(w.inbox()).toEqual(waiting);
 const copy=await w.open(path.join(after.descriptor.launch.webDataDirectory,'harness','session-mutations',path.basename(w.root))),source=await w.open();
 for(const [id,key] of w.keys){
  expect((await source.get(key)).nativeShellJob.deliveredID).toBe(`msg_${id}_notice`);
  const {deliveredID:_left,...job}=(await source.get(key)).nativeShellJob;expect((await copy.get(key)).nativeShellJob).toEqual(job);
  // Only that command's wake is gone, and only in the copy.
  const record=`sessions/${changeKey(id)}.json`;expect((await source.get(record)).nativeAdmission.continuations).toEqual([`shell.complete:sh_${id}`,'shell.complete:sh_unrelated']);
  expect((await copy.get(record)).nativeAdmission.continuations).toEqual(['shell.complete:sh_unrelated']);
 }
 // Every later start is quiet too.
 for(let start=0;start<2;start++){resetStartupFindings();await expect(w.boot()).resolves.toMatchObject({integrity:'verified'});expect(startupNotices()).toEqual([]);}
},60_000);
test('beside a waiting notice, a queued prompt and every row the ledger does not confirm still hold the upgrade back',async()=>{
 const w=await waitingNoticeFixture('upgrade-notice-refused','2.2.6'),before=w.u.binding(),refused='migration_pending_input_unsupported';
 const held=async()=>{const rows=w.inbox();expect(await w.launched()).toBe(refused);expect(w.u.binding().selection).toEqual(before.selection);expect(w.inbox()).toEqual(rows);};
 w.session('ses_prompt');w.enqueue('msg_waiting','ses_prompt','user',{text:'waiting'},'queue');await held();
 expect(startupNotices().find(row=>row.code==='startup_upgrade_not_applied')?.message).toContain('A prompt is still waiting in a session.');
 w.native(db=>db.exec("DELETE FROM session_inbox WHERE id='msg_waiting'"));
 const row=w.native(db=>db.prepare("SELECT payload FROM session_inbox WHERE id='msg_ses_stopped_notice'").get()),payload=JSON.parse(row.payload);
 // No shell notice, and one that claims to be a notice the ledger never bound.
 for(const other of [{text:'anything else'},payload]){w.enqueue('msg_unknown','ses_prompt','synthetic',other);await held();w.native(db=>db.exec("DELETE FROM session_inbox WHERE id='msg_unknown'"));}
 // Other content than the ledger bound, another session, a message of that ID.
 const set=(column,value)=>w.native(db=>db.prepare(`UPDATE session_inbox SET ${column}=? WHERE id='msg_ses_stopped_notice'`).run(value));
 for(const [column,value,back] of [['payload',JSON.stringify({...payload,text:'changed'}),row.payload],['session_id','ses_prompt','ses_stopped'],['delivery','queue','steer']]){set(column,value);await held();set(column,back);}
 w.native(db=>db.exec("INSERT INTO session_message(id,session_id,type,seq,time_created,time_updated,data) VALUES('msg_ses_stopped_notice','ses_stopped','synthetic',3,1,1,'{\"time\":{\"created\":1},\"text\":\"x\"}')"));await held();
 w.native(db=>db.exec("DELETE FROM session_message WHERE id='msg_ses_stopped_notice'"));
 // A command whose end is not proven.
 const db=await w.open(),[[,key]]=w.keys,lease=await db.get(key),proof=path.join(path.dirname(lease.viewDirectory),'termination.json'),ended=await fs.readFile(proof);
 await fs.writeFile(proof,'{"terminated":false}');await held();await fs.writeFile(proof,ended);
 expect(await w.launched()).toBe(null);expect(w.u.binding().selection.previousBundleID).toBe(before.descriptor.bundleID);
},60_000);
test.each([['2.2.6'],['2.6.1'],['2.6.1',true]])('a prompt the person discarded, as the held-back upgrade asks, never holds back the upgrade of a %s profile again (behind a cut-off reply: %s)',async(from,cut)=>{
 const w=await waitingNoticeFixture(`upgrade-discarded-${from}-${Boolean(cut)}`,from,[]),before=w.u.binding(),sessionID='ses_discarded',id='msg_discarded',item={type:'user',delivery:'queue',payload:{text:'waiting'}};
 w.session(sessionID);const directory=w.native(db=>db.prepare('SELECT directory FROM session_v2 WHERE id=?').get(sessionID)).directory,payloadHash=recoveredInputHash(item);
 if(cut)w.native(db=>{const say=db.prepare('INSERT INTO session_message(id,session_id,type,seq,time_created,time_updated,data) VALUES(?,?,?,?,1,1,?)');
  say.run('msg_cut',sessionID,'user',3,JSON.stringify({time:{created:3},text:'cut'}));say.run('msg_cut_reply',sessionID,'assistant',4,JSON.stringify({time:{created:4},agent:'builder',model:{providerID:'devryan-smoke',id:'smoke-write'},content:[]}));
  db.prepare('UPDATE session_v2 SET time_suspended=5 WHERE id=?').run(sessionID);});
 // What Discard leaves: OpenCode's cancellation with DevRyan's receipt, and the session's record still at that prompt.
 const receipt=(over={})=>w.native(db=>{db.prepare("DELETE FROM event WHERE type='devryan.recovered-input.cancelled@1'").run();
  db.prepare("INSERT OR IGNORE INTO event_sequence(aggregate_id,seq) VALUES(?,29)").run(sessionID+':recovered-input-cancellation');
  db.prepare("INSERT INTO event(id,aggregate_id,seq,created,type,data) VALUES('evt_discard:recovered-input',?,29,103,'devryan.recovered-input.cancelled@1',?)").run(sessionID+':recovered-input-cancellation',JSON.stringify({version:1,sessionID,inboxID:id,enqueuedSeq:28,type:'user',delivery:'queue',payloadHash,
   instanceID:'fixture',nativeEvent:{id:'evt_discard',type:'session.inbox.cancelled',version:1,aggregateID:sessionID,seq:29},...over}));});
 receipt();const key=sha256(sessionID),file=path.join(w.launch.webDataDirectory,'harness','provider-recovery',key+'.json');await fs.mkdir(path.dirname(file),{recursive:true});
 const envelope=(over={})=>({version:1,key,record:{version:1,sessionID,directory,anchorID:id,providerID:'devryan-smoke',modelID:'smoke-write',agent:'builder',variant:'high',tools:{},owner:null,executionGeneration:2,state:'cancelled',reason:'stop',
  attemptCount:0,failedID:null,recoveryID:null,stepID:null,requestedAt:null,instanceID:null,guardedIDs:[],createdAt:1,cancellationGeneration:5,revision:12,updatedAt:2,recoverySuppressed:false,
  recoveredInputDispositions:[{inputID:id,payloadHash,enqueuedSeq:28,type:'user',delivery:'queue',phase:'cancelled',eventID:'evt_discard',eventSeq:29}],...over}});
 await fs.writeFile(file,JSON.stringify(envelope()));
 // Without the proof the prompt is lost, not discarded.
 receipt({payloadHash:'0'.repeat(64)});expect(await w.launched()).toBe('migration_pending_input_unsupported');expect(w.u.binding().selection).toEqual(before.selection);
 await fs.writeFile(file,JSON.stringify(envelope({recoveredInputDispositions:undefined})));receipt();expect(await w.launched()).toBe('bundle_message_reference_lost');expect(w.u.binding().selection).toEqual(before.selection);
 await fs.writeFile(file,JSON.stringify(envelope()));expect(await w.launched()).toBe(null);
 expect(w.u.binding().selection).toMatchObject({previousBundleID:before.descriptor.bundleID,transition:'activate'});expect(startupNotices()).toEqual([]);
 for(let start=0;start<2;start++){resetStartupFindings();await expect(w.boot()).resolves.toMatchObject({integrity:'verified'});expect(startupNotices()).toEqual([]);}
},60_000);
// What two everyday ends leave in the ledger, written by the product's own ledger: an undo over
// two messages followed by a new prompt, and Stop after a background shell ended during the reply.
const lostMessagesFixture=async name=>{
 const u=await startupUpgradeFixture(name,{from:'2.6.1'}),launch=u.binding().descriptor.launch,directory=await fs.realpath(u.f.seed.projectMap[0].targetDirectory);
 const native=(run,file=u.binding().descriptor.launch.opencodeDatabasePath)=>{const db=resolveSqliteDriver().open(file);try{return run(db);}finally{db.close();}};
 const say=(db,sessionID,seq,id,type='user')=>db.prepare('INSERT INTO session_message(id,session_id,type,seq,time_created,time_updated,data) VALUES(?,?,?,?,1,1,?)')
  .run(id,sessionID,type,seq,JSON.stringify(type==='user'?{time:{created:1},text:id}:{time:{created:1,completed:2},agent:'builder',model:{providerID:'devryan-smoke',id:'smoke-write'},content:[],finish:'stop'}));
 native(db=>{
  db.prepare("INSERT INTO project(id,worktree,time_created,time_updated,sandboxes) VALUES('prj_kept',?,1,1,'[]')").run(directory);
  for(const id of ['ses_undone','ses_shell'])db.prepare("INSERT INTO session_v2(id,project_id,slug,directory,title,version,time_created,time_updated) VALUES(?,'prj_kept',?,?,?,'2.6.1',1,1)").run(id,id,directory,id);
  // OpenCode deleted msg_two, its reply and msg_three for good when msg_four was sent.
  say(db,'ses_undone',1,'msg_one');say(db,'ses_undone',2,'msg_one_reply','assistant');say(db,'ses_undone',9,'msg_four');
  say(db,'ses_shell',1,'msg_shell');say(db,'ses_shell',2,'msg_shell_reply','assistant');
 });
 const hosts=ledgerHosts(),runtime=hosts.create({directory:path.join(launch.webDataDirectory,'harness','session-mutations')});
 try{
  const edit=async(sessionID,userMessageID,text)=>{
   const lease=await runtime.begin({directory,sessionID,userMessageID,messageID:`${userMessageID}_reply`,callID:`call_${userMessageID}`});
   await runtime.claimLease({directory,token:lease.token,kind:'process'});await fs.writeFile(path.join(lease.viewDirectory,'undone.txt'),text);
   await fs.writeFile(path.join(path.dirname(lease.viewDirectory),'termination.json'),JSON.stringify({terminated:true,confined:true,exitCode:0,cancelled:false}),{flag:'wx',mode:0o600});
   await runtime.finish({directory,token:lease.token});await runtime.cleanupLease({directory,token:lease.token});return lease.token;
  };
  await edit('ses_undone','msg_one','one\n');await edit('ses_undone','msg_two','two\n');
  await runtime.registerPrompt({directory,sessionID:'ses_undone',userMessageID:'msg_three'});
  const undo=await runtime.prepareRevert({directory,sessionID:'ses_undone',messageID:'msg_two'});
  for(const [expectedPhase,phase] of [['prepared','stopped'],['stopped','conversation'],['conversation','files']])
   await runtime.updateTransaction({directory,transactionID:undo.id,expectedPhase,phase,...phase==='stopped'?{boundaries:[{id:'ses_undone',revert:null}]}:{}});
  await runtime.settleRevert({directory,transactionID:undo.id,commit:true});
  await runtime.registerPrompt({directory,sessionID:'ses_undone',userMessageID:'msg_four'});
  const token=await edit('ses_shell','msg_shell','shell\n');await runtime.drain();
  const root=path.join(launch.webDataDirectory,'harness','session-mutations',changeKey(directory)),db=await openChangeStore(root,path.join(root,'git')),key=`leases/${changeKey(token)}.json`;
  db.set(key,{...await db.get(key),nativeShellJob:{jobID:'sh_ended',command:'sleep 2',notificationID:'msg_shell_ended'}});await db.commit();
 }finally{await hosts.close();}
 // The check `application.js` runs before it serves anything.
 const boot=()=>createRuntimeBundleStore({controlRoot:u.controlRoot,allowRecoveredInputStartup:true,runMigration:async()=>{throw Error('fixture no migration');},
  withQuiescedSource:async()=>{throw Error('fixture no checkpoint');},verifyArtifacts:async()=>{}}).verify({bundleID:u.binding().descriptor.bundleID,phase:'resume'});
 return {u,native,boot};
};
const lostMessageCodes=()=>[...new Set(readStartupFindings().filter(row=>row.scope==='bundle_verifier'||row.key?.startsWith('leases/')||row.key?.startsWith('prompts/')).map(row=>row.code))].sort();
test('undo over two messages, and a background command whose end the model never heard of, never hold back a start, the upgrade or a rollback',async()=>{
 const {u,native,boot}=await lostMessagesFixture('upgrade-lost-messages'),before=u.binding();
 // Both explain themselves: nothing a person could act on, at every start again.
 const quiet=()=>{expect(lostMessageCodes()).toEqual(['bundle_shell_notice_undelivered','bundle_undone_message_removed']);expect(startupNotices()).toEqual([]);};
 resetStartupFindings();await expect(boot()).resolves.toMatchObject({integrity:'verified'});quiet();
 await u.launch(u.pinned);expect(readStartupBundleUpgradeFailure()).toBe(null);
 const after=u.binding();expect(after.selection).toMatchObject({previousBundleID:before.descriptor.bundleID,transition:'activate'});
 expect(native(db=>db.prepare('SELECT id FROM session_message WHERE session_id=? ORDER BY seq').all('ses_undone').map(row=>row.id))).toEqual(['msg_one','msg_one_reply','msg_four']);
 resetStartupFindings();await expect(boot()).resolves.toMatchObject({integrity:'verified'});quiet();
 await createRuntimeBundleStore({controlRoot:u.controlRoot,runMigration:async()=>{throw Error('fixture no migration');},captureCredentials,reconcileRollback:reconciledCredentials,readProcessIdentity:()=>null,
  verifyArtifacts:({launch})=>verifyPinned({manifestPath:launch.artifactManifestPath,manifestSha256:launch.artifactManifestSha256}),
  withQuiescedSource:(source,action)=>u.f.withQuiescedSource(source,action,u.controlRoot)}).rollback({targetBundleID:before.descriptor.bundleID,expectedRevision:after.selection.revision});
 expect(u.binding().selection).toMatchObject({selectedBundleID:before.descriptor.bundleID,transition:'rollback',reconciliationRequired:false});await expect(boot()).resolves.toMatchObject({integrity:'verified'});
},60_000);
test('a loss nothing explains is reported in the app, and only a copy that lost more than its source is refused',async()=>{
 const {u,native,boot}=await lostMessagesFixture('upgrade-unexplained-loss'),before=u.binding();
 // An older database put back: msg_one is gone from it and no undo says why.
 native(db=>db.prepare("DELETE FROM session_message WHERE id IN ('msg_one','msg_one_reply')").run());
 resetStartupFindings();await expect(boot()).resolves.toMatchObject({integrity:'verified'});
 expect(lostMessageCodes()).toContain('bundle_message_reference_lost');expect(startupNotices().length).toBeGreaterThan(0);
 // The copy comes out without msg_four, which its source still has.
 let short=0;const mkdir=fs.mkdir,lossy=vi.spyOn(fs,'mkdir').mockImplementation(async(target,...rest)=>{
  if(!short&&path.basename(String(target))==='sources'&&String(target).startsWith(path.join(u.controlRoot,'bundles')))
   short=native(db=>db.prepare("DELETE FROM session_message WHERE id='msg_four'").run().changes,path.join(path.dirname(String(target)),'opencode','opencode.db'));
  return mkdir(target,...rest);
 });
 try{await u.launch(u.pinned);}finally{lossy.mockRestore();}
 expect(short).toBe(1);expect(readStartupBundleUpgradeFailure()).toBe('bundle_message_reference_lost');recordStartupBundleUpgradeFailure(null);
 expect(u.binding().selection).toEqual(before.selection);await expect(boot()).resolves.toMatchObject({integrity:'verified'});
 // What is missing in both holds nothing back.
 await u.launch(u.pinned);expect(readStartupBundleUpgradeFailure()).toBe(null);
 expect(u.binding().selection).toMatchObject({previousBundleID:before.descriptor.bundleID});await expect(boot()).resolves.toMatchObject({integrity:'verified'});
},60_000);
// A crash in the middle of an undo: the session stays fenced in the ledger, the app starts, and
// its revert coordinator finishes the undo or rolls it back. Only the upgrade waits for that.
test.each(['stopped','conversation','files','restoring','materialization'])('an undo cut off in its %s phase never holds back a start, and the upgrade waits until it is settled',async cut=>{
 const {u,native,boot}=await lostMessagesFixture(`upgrade-cut-undo-${cut}`),before=u.binding(),launch=before.descriptor.launch;
 const directory=await fs.realpath(u.f.seed.projectMap[0].targetDirectory),storage=path.join(launch.webDataDirectory,'harness','session-mutations');
 const phase=cut==='materialization'?'files':cut,steps=['prepared','stopped','conversation',...phase==='restoring'?['restoring']:['files']];
 let hosts=ledgerHosts(),runtime=hosts.create({directory:storage});
 const undo=await runtime.prepareRevert({directory,sessionID:'ses_undone',messageID:'msg_one'});
 for(let at=0;steps[at]!==phase;at++)await runtime.updateTransaction({directory,transactionID:undo.id,expectedPhase:steps[at],phase:steps[at+1],...at===0?{boundaries:[{id:'ses_undone',revert:null}]}:{}});
 await hosts.close();
 const marker=value=>native(db=>db.prepare('UPDATE session_v2 SET revert=? WHERE id=?').run(value&&JSON.stringify(value),'ses_undone'));
 if(phase!=='stopped')marker({messageID:'msg_one',files:[]});
 const root=path.join(storage,changeKey(directory)),open=()=>openChangeStore(root,path.join(root,'git')),txKey=`transactions/${changeKey(undo.id)}.json`;
 if(cut==='materialization'){const db=await open();db.set('materialization.json',{id:'cut'});await db.commit();}
 // The start itself, with its cold recovery, leaves the evidence alone and goes through.
 for(let start=0;start<2;start++){
  resetStartupFindings();await u.launch(u.pinned);
  expect(readStartupBundleUpgradeFailure()).toBe(cut==='materialization'?'bundle_materialization_pending':'migration_revert_pending');recordStartupBundleUpgradeFailure(null);
  expect(u.binding().selection).toEqual(before.selection);await expect(boot()).resolves.toMatchObject({integrity:'verified'});
  expect(readStartupFindings().map(row=>row.code)).toContain('migration_revert_pending');
  expect(await (await open()).get(txKey)).toMatchObject({state:'prepared',phase});
 }
 hosts=ledgerHosts();runtime=hosts.create({directory:storage});
 try{
  // Nothing else runs in that session until it is settled; the coordinator finds it by itself.
  await expect(runtime.assertAdmission({directory,sessionID:'ses_undone'})).rejects.toMatchObject({code:'session_reverting'});
  expect((await runtime.pendingTransactions({directory})).map(row=>row.id)).toEqual([undo.id]);
  await runtime.settleRevert({directory,transactionID:undo.id,commit:false});await runtime.assertAdmission({directory,sessionID:'ses_undone'});
 }finally{await hosts.close();}
 marker(null);resetStartupFindings();await u.launch(u.pinned);expect(readStartupBundleUpgradeFailure()).toBe(null);
 expect(u.binding().selection).toMatchObject({previousBundleID:before.descriptor.bundleID,transition:'activate'});await expect(boot()).resolves.toMatchObject({integrity:'verified'});
},90_000);
// What one session holds that DevRyan cannot check blocks that session, never the start.
test.each([
 {name:'a 20 MiB conversation with a waiting prompt',long:1,queue:[['ses_undone',{text:'go on'}]],held:{ses_undone:['session_too_large',true]}},
 {name:'a 20 MiB conversation whose reply was cut by a kill',long:1,cut:true,queue:[],held:{ses_undone:['session_too_large',false]}},
 {name:'two long conversations, each under the limit, with waiting prompts',long:2,queue:[['ses_undone',{text:'go on'}],['ses_shell',{text:'go on too'}]],held:{ses_undone:['unowned_input',true],ses_shell:['unowned_input',true]}},
 {name:'a waiting prompt with a 3 MiB image',queue:[['ses_undone',{text:'see this',files:[{data:'A'.repeat(4*1024*1024),mime:'image/png',name:'shot.png',source:{type:'inline'}}]}]],held:{ses_undone:['input_too_large',true]}},
 {name:'200 waiting prompts over 150 sessions',many:150,queue:Array.from({length:200},(_,at)=>[`ses_many${at%150}`,{text:`waiting ${at}`}]),count:150},
])('$name never holds back a start',async({long=0,cut,many=0,queue,held,count})=>{
 const {u,native,boot}=await lostMessagesFixture('start-limits'),directory=await fs.realpath(u.f.seed.projectMap[0].targetDirectory),before=u.binding();
 native(db=>{db.exec('BEGIN');
  const say=(sessionID,id,seq,type,data)=>db.prepare('INSERT INTO session_message(id,session_id,type,seq,time_created,time_updated,data) VALUES(?,?,?,?,1,1,?)').run(id,sessionID,type,seq,JSON.stringify(data));
  const reply=(text,completed)=>({time:{created:1,...completed?{completed:2}:{}},agent:'builder',model:{providerID:'devryan-smoke',id:'smoke-write'},content:text?[{type:'text',text}]:[],...completed?{finish:'stop'}:{}});
  // One conversation over the limit, or two that only pass it together.
  for(const [index,id] of ['ses_undone','ses_shell'].slice(0,long).entries())for(let at=0;at<10;at++)
   say(id,`msg_long${index}x${at}`,20+at,'assistant',reply('x'.repeat((long===1?2:1)*1024*1024),true));
  if(!long)say('ses_undone','msg_four_reply',10,'assistant',reply('',true));
  if(cut){say('ses_undone','msg_asked',40,'user',{time:{created:1},text:'and then?'});say('ses_undone','msg_cut',41,'assistant',reply('',false));}
  for(let at=0;at<many;at++)db.prepare("INSERT INTO session_v2(id,project_id,slug,directory,title,version,time_created,time_updated) VALUES(?,'prj_kept',?,?,?,'2.6.1',1,1)").run(`ses_many${at}`,`ses_many${at}`,directory,`many ${at}`);
  for(const [at,[sessionID,payload]] of queue.entries())db.prepare("INSERT INTO session_inbox(id,session_id,type,payload,delivery,enqueued_seq,time_created) VALUES(?,?,'user',?,'queue',?,1)").run(`msg_waiting${at}`,sessionID,JSON.stringify(payload),900+at);
  db.exec('COMMIT');
 });
 // The upgrade may wait for the person, with its reason; the runtime they had starts, twice.
 for(let start=0;start<2;start++){
  resetStartupFindings();await u.launch(u.pinned);
  const refused=readStartupBundleUpgradeFailure();recordStartupBundleUpgradeFailure(null);if(queue.length)expect(refused).toBe('migration_pending_input_unsupported');
  if(refused)expect(u.binding().selection).toEqual(before.selection);
  await expect(boot()).resolves.toMatchObject({integrity:'verified'});
  const owner=createNativeRecoveredInputOwner({databasePath:u.binding().descriptor.launch.opencodeDatabasePath,readiness:()=>{},captureAuthorization:async()=>async()=>{},
   withSessionLock:async(_id,action)=>action(),runOwned:async()=>{throw Error('nothing runs');},primaryRuntime:{readRecord:async()=>null,nativeStartupRecords:async()=>[]}});
  const ids=await owner.install('epoch');
  if(count){
   expect(ids.length).toBe(128);
   for(let at=0;at<count;at++){const id=`ses_many${at}`;expect(owner.has(id)).toBe(true);expect((await owner.snapshot(id)).inputs.length).toBe(at<50?2:1);}
  }
  for(const [id,[reason,canDiscard]] of Object.entries(held??{})){
   expect(ids).toContain(id);expect((await owner.snapshot(id)).inputs.map(input=>[input.reason,input.canResume,input.canDiscard])).toEqual([[reason,false,canDiscard]]);
   expect(()=>owner.assertOperation({operation:'session.prompt',sessionID:id})).toThrow('native_recovered_input_fenced');
  }
 }
},90_000);
const artifactFields=({controllerBinary,writerBinary,artifactManifestPath,artifactManifestSha256,...data})=>data;
const repairPinnedController=async(release,text)=>{
 const manifestPath=path.join(release,'native-bundle.json'),manifest=JSON.parse(await fs.readFile(manifestPath,'utf8'));
 const controller=manifest.files.find(file=>file.path==='DevRyan-controller'),bytes=Buffer.from(text);
 await fs.writeFile(path.join(release,controller.path),bytes);controller.sha256=sha256(bytes);controller.size=bytes.length;
 await fs.writeFile(manifestPath,JSON.stringify(manifest)+'\n');
 return sha256(await fs.readFile(manifestPath));
};
// The cold owner the startup upgrade composes, for an explicit rollback.
const coldLifecycle=async(u,binding,credentialProcess=async()=>{throw Error('a rebind rollback projects no credentials');})=>{
 const {createRuntimeBundleLifecycle}=await import('./runtime-bundle-lifecycle.js');
 const {assertNoLiveOwner}=await import('./native-bundle-startup-upgrade.js');
 return createRuntimeBundleLifecycle({binding,neverStarted:true,getController:()=>null,closeAdmission:async()=>{},
  assertAdmissionClosed:()=>assertNoLiveOwner(binding.descriptor.launch),stopProducers:async()=>{},drainStores:async()=>{},executionHost:{drain:async()=>{}},
  artifactDirectory:u.pinned,verifyArtifacts:verifyPinned,credentialProcess});
};
test('artifact rebind rollback refuses cold durable native work before changing selection or closing admission',async()=>{
 const u=await startupUpgradeFixture('startup-managed-job-rebind-home');
 await u.launch(u.pinned);const previous=u.binding();
 const manifestPath=path.join(u.pinned,'native-bundle.json'),manifest=JSON.parse(await fs.readFile(manifestPath,'utf8'));
 manifest.compiledContracts.push(NATIVE_MANAGED_SUBAGENT_JOB_CONTRACT);
 await fs.writeFile(manifestPath,JSON.stringify(manifest)+'\n');
 await repairPinnedController(u.pinned,'fixture native managed jobs controller\n');await u.launch(u.pinned);
 const before=u.binding(),ledgerPath=path.join(before.descriptor.launch.webDataDirectory,'orchestration','ledger.json');
 const bytes=await fs.readFile(ledgerPath).catch(error=>{if(error.code!=='ENOENT')throw error;return null;});
 const ledger=bytes?JSON.parse(bytes.toString('utf8')):{version:1,tasks:[],resultEnvelopes:[]};
 ledger.tasks.push(createManagedTaskRecord({taskId:'dvr_task_native_guard',idempotencyKey:'native-guard',rootSessionId:'ses_native_guard',
   parentTaskId:null,priorTaskId:null,directory:before.descriptor.projectMap[0].targetDirectory,mode:'orchestrator',sequence:1,
   providerId:'sim',modelId:'m1',agent:'fixer',variant:null,label:'Native rollback guard',prompt:'Fixture staged work',
   attempt:1,executionKind:'start',createdAt:Date.now(),timeoutAt:null,executionBackend:'native-job',nativeJobSegments:[]}));
 await fs.mkdir(path.dirname(ledgerPath),{recursive:true});await fs.writeFile(ledgerPath,JSON.stringify(ledger));
 const lifecycle=await coldLifecycle(u,before);
 await expect(lifecycle.rollback({expectedRevision:before.selection.revision})).rejects.toMatchObject({code:'bundle_managed_jobs_incompatible'});
 expect(u.binding().selection).toEqual(before.selection);
 expect((await lifecycle.inspect({checkUpdates:false})).state).toBe('ready');
 if(bytes)await fs.writeFile(ledgerPath,bytes);else await fs.rm(ledgerPath);
 expect(await lifecycle.rollback({expectedRevision:before.selection.revision})).toMatchObject({transition:'rollback'});
 expect(u.binding().descriptor.launch.artifactManifestSha256).toBe(previous.descriptor.launch.artifactManifestSha256);
},60_000);
test('cold startup rebinds repaired host artifacts at the same OpenCode version in place once and retains rollback',async()=>{
 const u=await startupUpgradeFixture('startup-host-repair-home');
 await u.launch(u.pinned);const before=u.binding(),bundles=await fs.readdir(path.join(u.controlRoot,'bundles'));
 const shipped=await repairPinnedController(u.pinned,'fixture repaired controller at unchanged OpenCode version\n');
 const captures=[...u.captures];
 await u.launch(u.pinned,async()=>{throw Error('An unchanged core is never captured or copied');});
 const after=u.binding();
 expect(after.selection).toMatchObject({revision:3,selectedBundleID:before.descriptor.bundleID,previousBundleID:before.selection.previousBundleID,
  transition:'activate',reconciliationRequired:false});
 expect(after.descriptor.launch.artifactManifestSha256).toBe(shipped);
 expect(artifactFields(after.descriptor.launch)).toEqual(artifactFields(before.descriptor.launch));
 // The clone proof is resealed: every boot, resume and rollback check compares its target with the launch.
 const cloneProof=()=>fs.readFile(path.join(u.controlRoot,'bundles',before.descriptor.bundleID,'sources','clone.json'),'utf8').then(JSON.parse);
 expect(before.descriptor.sourceBundleID).toBeTruthy();
 expect((await cloneProof()).compatibility.targetManifestSha256).toBe(shipped);
 expect(await fs.readdir(path.join(u.controlRoot,'bundles'))).toEqual(bundles);expect(u.captures).toEqual(captures);
 await expect(createRuntimeBundleStore({controlRoot:u.controlRoot,allowRecoveredInputStartup:true,runMigration:async()=>{throw Error('fixture no migration');},
  withQuiescedSource:async()=>{throw Error('fixture no checkpoint');},verifyArtifacts:async()=>{}}).verify({bundleID:before.descriptor.bundleID,phase:'resume'})).resolves.toMatchObject({integrity:'verified'});
 // Pruning keeps the journaled previous artifacts however old they are.
 const artifacts=path.join(u.controlRoot,'artifacts'),aged=new Date(Date.now()-2*60*60_000);
 for(const name of await fs.readdir(artifacts))await fs.utimes(path.join(artifacts,name),aged,aged);
 await u.launch(u.pinned,async()=>{throw Error('Identical repaired artifact must not be rebound again');});
 expect(u.binding().selection.revision).toBe(3);
 expect(await fs.stat(before.descriptor.launch.artifactManifestPath).then(stat=>stat.isFile())).toBe(true);
 const lifecycle=await coldLifecycle(u,u.binding());
 expect(await lifecycle.inspect({checkUpdates:false})).toMatchObject({rollbackAvailable:true});
 expect(await lifecycle.rollback({expectedRevision:3})).toMatchObject({transition:'rollback',revision:4,bundleID:before.descriptor.bundleID});
 const restored=u.binding();
 expect(restored.descriptor).toEqual(before.descriptor);
 expect((await cloneProof()).compatibility.targetManifestSha256).toBe(before.descriptor.launch.artifactManifestSha256);
 expect(restored.selection).toMatchObject({revision:4,transition:'rollback',preparedManifestSha256:before.selection.preparedManifestSha256});
 // A selected same-version rollback is an explicit choice, not a stale host to replace.
 await u.launch(u.pinned,async()=>{throw Error('Explicit rollback must be retained');});
 expect(u.binding().selection).toMatchObject({revision:4,selectedBundleID:before.descriptor.bundleID,transition:'rollback'});
},60_000);
test('an installed bundle whose registrations still list the retired Ponytail origin rebinds to the shipped registrations and can roll back',async()=>{
 const u=await startupUpgradeFixture('startup-ponytail-rebind-home');
 const manifestPath=path.join(u.pinned,'native-bundle.json'),manifest=JSON.parse(await fs.readFile(manifestPath,'utf8'));
 const slim={id:'devryan.slim',manifestDigest:'1'.repeat(64),capabilities:['read','write','process','network','control']};
 const ponytail={id:'devryan.ponytail',manifestDigest:'2'.repeat(64),capabilities:['control']};
 // The installed release still compiled the retired registration and its reviewed input.
 await fs.writeFile(manifestPath,JSON.stringify({...manifest,inputs:{...manifest.inputs,reviewedPlugins:[slim,ponytail]}})+'\n');
 await u.launch(u.pinned);const before=u.binding(),launch=before.descriptor.launch;
 const registrations=async()=>JSON.parse(await fs.readFile(launch.reviewedPluginManifestPath,'utf8')).plugins.map(row=>row.id);
 expect(await registrations()).toEqual(['devryan.slim','devryan.ponytail']);
 // Stored Ponytail state in the bundle's configuration is user data, untouched by the rebind.
 await fs.writeFile(path.join(launch.opencodeConfigDirectory,'.ponytail-active'),'ultra');
 await fs.mkdir(path.join(launch.opencodeConfigDirectory,'ponytail'),{recursive:true});
 await fs.writeFile(path.join(launch.opencodeConfigDirectory,'ponytail','config.json'),'{"defaultMode":"lite"}');
 // The next release drops Ponytail only: same OpenCode version and core digest, new artifact identity.
 await fs.writeFile(manifestPath,JSON.stringify({...manifest,inputs:{...manifest.inputs,reviewedPlugins:[slim]}})+'\n');
 const shipped=sha256(await fs.readFile(manifestPath));expect(shipped).not.toBe(launch.artifactManifestSha256);
 await u.launch(u.pinned,async()=>{throw Error('An unchanged core is never captured or copied');});
 const after=u.binding();
 expect(after.selection).toMatchObject({revision:before.selection.revision+1,selectedBundleID:before.descriptor.bundleID,transition:'activate',reconciliationRequired:false});
 expect(after.descriptor.launch.artifactManifestSha256).toBe(shipped);
 expect(artifactFields(after.descriptor.launch)).toEqual(artifactFields(launch));
 expect(await registrations()).toEqual(['devryan.slim']);expect(readStartupBundleUpgradeFailure()).toBe(null);
 expect(await fs.readFile(path.join(launch.opencodeConfigDirectory,'.ponytail-active'),'utf8')).toBe('ultra');
 expect(await fs.readFile(path.join(launch.opencodeConfigDirectory,'ponytail','config.json'),'utf8')).toBe('{"defaultMode":"lite"}');
 await expect(createRuntimeBundleStore({controlRoot:u.controlRoot,allowRecoveredInputStartup:true,runMigration:async()=>{throw Error('fixture no migration');},
  withQuiescedSource:async()=>{throw Error('fixture no checkpoint');},verifyArtifacts:async()=>{}}).verify({bundleID:before.descriptor.bundleID,phase:'resume'})).resolves.toMatchObject({integrity:'verified'});
 // An explicit rollback restores the previous launch documents, Ponytail registration included.
 const lifecycle=await coldLifecycle(u,after);
 expect(await lifecycle.rollback({expectedRevision:after.selection.revision})).toMatchObject({transition:'rollback',bundleID:before.descriptor.bundleID});
 expect(u.binding().descriptor).toEqual(before.descriptor);expect(await registrations()).toEqual(['devryan.slim','devryan.ponytail']);
},60_000);
test('a rebind killed before its selector flips is undone at the next launch, and one killed after it is kept',async()=>{
 const {recoverRuntimeBundleRebind}=await import('./runtime-bundle.js');
 const u=await startupUpgradeFixture('startup-rebind-crash-home');
 await u.launch(u.pinned);const before=u.binding();
 await repairPinnedController(u.pinned,'fixture rebound controller\n');
 await u.launch(u.pinned);const after=u.binding();
 const journal=path.join(u.controlRoot,'rebind'),intentPath=path.join(journal,'intent.json'),selectionPath=path.join(u.controlRoot,'selection.json');
 const intent=JSON.parse(await fs.readFile(intentPath,'utf8'));
 expect(intent).toMatchObject({state:'committed',bundleID:before.descriptor.bundleID,sourceSelection:before.selection,selection:after.selection});
 const root=path.join(u.controlRoot,'bundles',before.descriptor.bundleID);
 // Killed after the selector flipped: the rebound documents are already complete.
 await fs.writeFile(intentPath,JSON.stringify({...intent,state:'pending'})+'\n');
 expect(await recoverRuntimeBundleRebind({controlRoot:u.controlRoot})).toBe('committed');
 expect(u.binding().selection).toEqual(after.selection);
 // Killed between documents: descriptor and plugins rebound, prepared manifest and selector not.
 await fs.writeFile(path.join(root,'prepared.json'),await fs.readFile(path.join(journal,'previous-prepared.json')));
 await fs.writeFile(selectionPath,canonicalJSON(before.selection)+'\n');
 await fs.writeFile(intentPath,JSON.stringify({...intent,state:'pending'})+'\n');
 expect(()=>u.binding()).toThrow();
 expect(await recoverRuntimeBundleRebind({controlRoot:u.controlRoot})).toBe('abandoned');
 expect(u.binding().descriptor).toEqual(before.descriptor);expect(u.binding().selection).toEqual(before.selection);
 expect(await recoverRuntimeBundleRebind({controlRoot:u.controlRoot})).toBe(null);
 // The next launch retries the rebind from the restored selection.
 await u.launch(u.pinned);
 expect(u.binding().selection).toMatchObject({revision:3,selectedBundleID:before.descriptor.bundleID});
 expect(u.binding().descriptor).toEqual(after.descriptor);
 // A rollback killed after it restored one document is completed, never left half-way.
 const committed=JSON.parse(await fs.readFile(intentPath,'utf8')),current=u.binding().selection;
 const restoreSelection={...current,revision:current.revision+1,transition:'rollback',preparedManifestSha256:committed.previous['prepared.json']};
 await fs.writeFile(path.join(root,'descriptor.json'),await fs.readFile(path.join(journal,'previous-descriptor.json')));
 await fs.writeFile(intentPath,JSON.stringify({...committed,state:'restoring',restoreSelection})+'\n');
 expect(await recoverRuntimeBundleRebind({controlRoot:u.controlRoot})).toBe('restored');
 expect(u.binding().descriptor).toEqual(before.descriptor);expect(u.binding().selection).toEqual(restoreSelection);
 // A journal that no longer matches the selector is refused rather than guessed.
 await fs.writeFile(intentPath,JSON.stringify({...committed,state:'pending'})+'\n');
 await expect(recoverRuntimeBundleRebind({controlRoot:u.controlRoot})).rejects.toMatchObject({code:'bundle_rebind_selection_changed'});
},60_000);
test('cold upgrade preserves artifact diagnostics and never publishes a failed candidate',async()=>{
 const u=await startupUpgradeFixture('startup-diagnostic-home'),before=u.binding().selection;
 const {upgradeSelectedNativeBundleAtStartup}=await import('./native-bundle-startup-upgrade.js');
 const {readStartupBundleUpgradeDiagnostic,readStartupRetainedRuntimeVersion}=await import('./bundle-startup-upgrade-status.js');
 const diagnostic={stage:'signature',reason:'signature_failure',artifact:'DevRyan-native-controller',purpose:'current'};
 const error=Object.assign(Error('private exception text'),{code:'native_runtime_artifacts_unverified',diagnostic});
 const result=await upgradeSelectedNativeBundleAtStartup({controlRoot:u.controlRoot,artifactDirectory:u.pinned,env:{},verifyArtifacts:u.f.verifyArtifacts,
  createLifecycle:()=>({upgrade:async()=>{throw error;}}),log:{}});
 expect(result).toEqual({status:'failed',code:error.code,diagnostic});
 expect(readStartupBundleUpgradeDiagnostic()).toEqual(diagnostic);
 // The retained older reviewed runtime runs for this process instead of locking the app out.
 expect(readStartupRetainedRuntimeVersion()).toBe('2.0.20');
 expect(u.binding().selection).toEqual(before);
 await fs.unlink(path.join(u.pinned,'native-bundle.json'));
 const missing=await upgradeSelectedNativeBundleAtStartup({controlRoot:u.controlRoot,artifactDirectory:u.pinned,env:{},log:{}});
 expect(missing).toMatchObject({status:'failed',code:error.code,diagnostic:{stage:'manifest',reason:'manifest_missing',purpose:'current'}});
 expect(u.binding().selection).toEqual(before);
});
test('default startup never upgrades while another process owns the selected bundle and reports the refusal',async()=>{
 const u=await startupUpgradeFixture('startup-owner-home'),launch=u.binding().descriptor.launch;
 const lock=path.join(launch.webDataDirectory,'orchestration','owner.lock');await fs.mkdir(path.dirname(lock),{recursive:true});
 await fs.writeFile(lock,JSON.stringify({version:1,token:'t'.repeat(32),pid:process.pid,acquiredAt:Date.now()}));
 expect(await u.launch(u.pinned)).toBe(u.controlRoot);
 expect(u.binding().selection).toMatchObject({revision:1,selectedBundleID:'default-native'});
 expect(readStartupBundleUpgradeFailure()).toBe('bundle_upgrade_owner_active');expect(u.captures).toEqual([]);
 await fs.rm(lock);
 const registry=path.join(launch.global.state,'managed-opencode-processes.json');
 await fs.writeFile(registry,JSON.stringify({version:2,processes:[{childPid:process.pid,ownerPid:process.pid,port:null,binary:launch.controllerBinary,startedAt:Date.now()}]}));
 recordStartupBundleUpgradeFailure(null);expect(await u.launch(u.pinned)).toBe(u.controlRoot);
 expect(u.binding().selection.revision).toBe(1);expect(readStartupBundleUpgradeFailure()).toBe('bundle_upgrade_owner_active');
 await fs.rm(registry);recordStartupBundleUpgradeFailure(null);
 expect(await u.launch(u.pinned)).toBe(u.controlRoot);expect(u.binding().selection.revision).toBe(2);
},60_000);
// A managed control call whose finish never ran (an earlier build, timeout or crash).
const seedSelectedLease=async(u,lease)=>{
 const launch=u.binding().descriptor.launch,directory=await fs.realpath(u.f.seed.projectMap[0].targetDirectory);
 const native=resolveSqliteDriver().open(launch.opencodeDatabasePath),session={id:'ses_orphaned_control'};
 const messages=[{id:'msg_orphaned_user'},{id:'msg_orphaned_assistant'}];
 try{
  const insertRow=(table,fixed)=>{
   const columns=native.prepare(`PRAGMA table_info(${table})`).all()
    .filter(column=>Object.hasOwn(fixed,column.name)||column.notnull&&column.dflt_value===null);
   const values=columns.map(column=>Object.hasOwn(fixed,column.name)?fixed[column.name]:/INT|REAL|NUM/i.test(column.type)?1:'fixture');
   native.prepare(`INSERT OR IGNORE INTO ${table}(${columns.map(column=>column.name).join(',')}) VALUES(${columns.map(()=>'?').join(',')})`).run(...values);
  };
  const parents={};
  for(const key of native.prepare('PRAGMA foreign_key_list(session_v2)').all()){
   parents[key.from]='fixture';insertRow(key.table,{[key.to]:'fixture'});
  }
  insertRow('session_v2',{...parents,id:session.id,directory});
  const message=native.prepare('INSERT INTO session_message(id,session_id,type,seq,data,time_created,time_updated) VALUES(?,?,?,?,?,?,?)');
  message.run(messages[0].id,session.id,'user',1,JSON.stringify({text:'Start a task',time:{created:1}}),1,1);
  message.run(messages[1].id,session.id,'assistant',2,JSON.stringify({agent:'orchestrator',model:{providerID:'devryan-smoke',id:'smoke-write'},content:[],finish:'tool-calls',time:{created:2,completed:3}}),2,3);
 }finally{native.close();}
 const root=path.join(launch.webDataDirectory,'harness','session-mutations',changeKey(directory)),gitDir=path.join(root,'git');
 await fs.mkdir(root,{recursive:true});try{await fs.access(path.join(gitDir,'HEAD'));}catch{await git(root,['init','--bare','--quiet',gitDir]);}
 const db=await openChangeStore(root,gitDir),token='40000000-0000-4000-8000-000000000004',viewDirectory=path.join(root,'views',token,'worktree');
 if(!await db.get('meta.json'))db.set('meta.json',{version:1,directory,sequence:0});
 const scope={sessionID:session.id,userMessageID:messages[0].id,messageID:messages[1].id,callID:'call_orphaned_control'};
 if(!await db.get(`sessions/${changeKey(session.id)}.json`))db.set(`sessions/${changeKey(session.id)}.json`,{id:session.id,parentID:null,generation:0,pending:null,directory});
 db.set(`calls/${changeKey(`${session.id}\0${scope.callID}`)}.json`,{token});
 db.set(`leases/${changeKey(token)}.json`,{token,scope,directory,projectDirectory:directory,viewDirectory,workingDirectory:viewDirectory,
  auxiliaryDirectory:path.join(root,'context-cache'),generation:0,baseSequence:0,vcs:false,origins:{},promptSequence:0,parentCallID:null,
  executionFingerprint:'a'.repeat(64),reservedAt:1,preparation:'none',executionKind:'control',state:'ready',...lease});
 await db.commit();await fs.mkdir(viewDirectory,{recursive:true});
 return {root,gitDir,token,viewDirectory};
};
test('default startup cancels an unstarted revert before strict verification and upgrades',async()=>{
 const u=await startupUpgradeFixture('startup-unstarted-revert-home'),seeded=await seedSelectedLease(u,{state:'cancelled',cleaned:true,cleanupPending:false});
 const db=await openChangeStore(seeded.root,seeded.gitDir),sessionID='ses_orphaned_control',transactionID='70000000-0000-4000-8000-000000000007';
 const sessionKey=`sessions/${changeKey(sessionID)}.json`,transactionKey=`transactions/${changeKey(transactionID)}.json`;
 db.set(sessionKey,{...await db.get(sessionKey),generation:1,pending:transactionID});
 db.set(transactionKey,{id:transactionID,rootSessionID:sessionID,boundarySequence:0,state:'prepared',phase:'prepared',scope:'tree',
  targets:[{id:sessionID,targetMessageID:'msg_orphaned_user'}],members:[sessionID],redo:false});
 await db.commit();
 const launch=u.binding().descriptor.launch,lock=path.join(launch.webDataDirectory,'orchestration','owner.lock');
 await fs.mkdir(path.dirname(lock),{recursive:true});await fs.writeFile(lock,JSON.stringify({version:1,token:'t'.repeat(32),pid:process.pid,acquiredAt:Date.now()}));
 const {recoverSelectedBundleLeasesAtStartup}=await import('./native-bundle-lease-recovery.js');
 expect(await recoverSelectedBundleLeasesAtStartup({controlRoot:u.controlRoot,log:{}})).toEqual({status:'failed',code:'bundle_upgrade_owner_active'});
 expect(await (await openChangeStore(seeded.root,seeded.gitDir)).get(transactionKey)).toMatchObject({state:'prepared'});
 await fs.rm(lock);
 expect(await u.launch(u.pinned)).toBe(u.controlRoot);
 expect(readStartupBundleUpgradeFailure()).toBe(null);expect(u.binding().selection.revision).toBe(2);
 const recovered=await openChangeStore(seeded.root,seeded.gitDir);
 expect(await recovered.get(transactionKey)).toMatchObject({state:'cancelled',phase:'cancelled'});
 expect(await recovered.get(sessionKey)).toMatchObject({generation:1,pending:null});
 expect(await recoverSelectedBundleLeasesAtStartup({controlRoot:u.controlRoot,log:{}})).toEqual({status:'clean'});
},60_000);
test('default startup settles an abandoned control lease before verification, then upgrades and launches',async()=>{
 const u=await startupUpgradeFixture('startup-orphaned-control-home'),seeded=await seedSelectedLease(u,{});
 // A node_modules input leaves a link overlay in the ledger; the upgrade copy must skip it.
 const overlay=path.join(seeded.root,'module-overlays','0123456789abcdef');await fs.mkdir(overlay,{recursive:true});
 await fs.symlink(path.join(u.controlRoot,'missing-dependency'),path.join(overlay,'dependency'));
 // A parked execution view is disposable: never copied into the new bundle.
 const standby=path.join(seeded.root,'view-standby','parked');await fs.mkdir(standby,{recursive:true});
 await fs.writeFile(path.join(standby,'file.txt'),'copy');await fs.symlink('file.txt',path.join(standby,'link'));
 const ledger=path.relative(u.binding().descriptor.launch.webDataDirectory,seeded.root);
 expect(await u.launch(u.pinned)).toBe(u.controlRoot);
 expect(readStartupBundleUpgradeFailure()).toBe(null);expect(u.binding().selection.revision).toBe(2);
 const upgraded=path.join(u.binding().descriptor.launch.webDataDirectory,ledger);
 expect(upgraded).not.toBe(seeded.root);expect((await fs.stat(path.join(upgraded,'git'))).isDirectory()).toBe(true);
 await expect(fs.lstat(path.join(upgraded,'module-overlays'))).rejects.toMatchObject({code:'ENOENT'});
 await expect(fs.lstat(path.join(upgraded,'view-standby'))).rejects.toMatchObject({code:'ENOENT'});
 const db=await openChangeStore(seeded.root,seeded.gitDir);
 expect(await db.get(`leases/${changeKey(seeded.token)}.json`)).toMatchObject({state:'cancelled',cleaned:true,cleanupPending:false});
 expect(await fs.stat(seeded.viewDirectory).catch(error=>error.code)).toBe('ENOENT');
},60_000);
// The shapes that locked out a used installation on 2026-10-13, together in one
// ledger: none of them is in flight, so startup upgrades and reports them.
test('a used ledger with finished and derived leftovers upgrades and reports them instead of refusing',async()=>{
 resetStartupFindings();
 const u=await startupUpgradeFixture('startup-used-ledger-home'),seeded=await seedSelectedLease(u,{}),launch=u.binding().descriptor.launch;
 const directory=await fs.realpath(u.f.seed.projectMap[0].targetDirectory),storage=path.dirname(seeded.root);
 const db=await openChangeStore(seeded.root,seeded.gitDir),scope={sessionID:'ses_orphaned_control',userMessageID:'msg_orphaned_user',messageID:'msg_orphaned_assistant'};
 // A settled process lease whose supervisor receipt is gone.
 const settled='50000000-0000-4000-8000-000000000005',settledView=path.join(seeded.root,'views',settled,'worktree');
 db.set(`leases/${changeKey(settled)}.json`,{token:settled,scope:{...scope,callID:'call_settled_process'},directory,projectDirectory:directory,viewDirectory:settledView,workingDirectory:settledView,
  auxiliaryDirectory:path.join(seeded.root,'context-cache'),generation:0,baseSequence:0,vcs:false,origins:{},promptSequence:0,parentCallID:null,
  executionFingerprint:'b'.repeat(64),reservedAt:1,executionKind:'process',state:'cancelled',cleaned:true,cleanupPending:false});
 // A deleted child session: no recorded directory, and its removal hold already gone.
 const removal='60000000-0000-4000-8000-000000000006',child={id:'ses_deleted_child',parentID:null,directory,generation:0};
 db.set(`sessions/${changeKey(child.id)}.json`,{id:child.id,generation:0,pending:null,parentID:null,nativeAdmission:{revision:2,holds:[]},nativeRemoved:removal});
 db.set(`native-removals/${changeKey(removal)}.json`,{id:removal,directory,rootSessionID:child.id,ownerID:'earlier-bundle',state:'completed',members:[child],removed:[child.id],
  dispositions:[{sessionID:child.id,inboxIDs:[],pendingIDs:[]}]});
 db.set('operations/deleted-child.json',{scope:{sessionID:child.id,messageID:'msg_deleted_child'}});
 await db.commit();
 await fs.writeFile(path.join(storage,'.DS_Store'),'finder');
 const overlay=path.join(seeded.root,'module-overlays','0123456789abcdef');await fs.mkdir(overlay,{recursive:true});
 await fs.symlink(path.join(u.controlRoot,'missing-dependency'),path.join(overlay,'dependency'));
 await fs.mkdir(path.join(seeded.root,'scratch-links'));await fs.symlink('/nonexistent/derived',path.join(seeded.root,'scratch-links','link'));
 await fs.mkdir(launch.global.cache,{recursive:true});await fs.symlink('/nonexistent/cache',path.join(launch.global.cache,'cache-link'));
 await promisify(execFile)('/usr/bin/mkfifo',[path.join(launch.global.cache,'pipe')]);
 const evidence=path.join(launch.webDataDirectory,'harness','evidence','records');await fs.mkdir(evidence,{recursive:true});await fs.writeFile(path.join(evidence,'notes.txt'),'stray');
 expect(await u.launch(u.pinned)).toBe(u.controlRoot);
 expect(readStartupBundleUpgradeFailure()).toBe(null);expect(u.binding().selection.revision).toBe(2);
 const found=readStartupFindings().map(row=>`${row.source}:${row.code}:${row.key.split('/')[0]}`);
 expect([...new Set(found)].sort()).toEqual(['bundle_copy:bundle_copy_entry_skipped:cache-link','bundle_copy:bundle_copy_entry_skipped:harness','bundle_copy:bundle_copy_entry_skipped:pipe',
  'bundle_verifier:bundle_evidence_layout_invalid:notes.txt','bundle_verifier:bundle_execution_unsettled:leases','bundle_verifier:bundle_harness_layout_invalid:.DS_Store',
  'bundle_verifier:bundle_native_removal_invalid:native-removals']);
 expect(startupNotices()).toMatchObject([{code:'startup_records_isolated'}]);
 resetStartupFindings();recordStartupFindings('bundle_verifier',[{code:'bundle_shell_notice_undelivered',ledger:'l',key:'leases/x'}],{});
 expect(readStartupFindings()).toHaveLength(1);expect(startupNotices()).toEqual([]);
 const upgraded=u.binding().descriptor.launch,ledger=path.join(upgraded.webDataDirectory,path.relative(launch.webDataDirectory,seeded.root));
 expect(ledger).not.toBe(seeded.root);
 for(const gone of [path.join(ledger,'module-overlays'),path.join(ledger,'scratch-links','link'),path.join(upgraded.global.cache,'cache-link'),path.join(upgraded.global.cache,'pipe')])
  await expect(fs.lstat(gone)).rejects.toMatchObject({code:'ENOENT'});
 // In-flight state in the same ledger still refuses.
 resetStartupFindings();
 const next=await openChangeStore(ledger,path.join(ledger,'git')),key=`native-removals/${changeKey(removal)}.json`;
 next.set(key,{...await next.get(key),state:'committed'});await next.commit();
 const ids={sessionIDs:[scope.sessionID],messageIDs:[scope.userMessageID,scope.messageID]};
 await expect(inspectBundleHarness(upgraded.webDataDirectory,ids)).rejects.toMatchObject({code:'bundle_native_removal_invalid'});
 next.set(key,{...await next.get(key),state:'completed'});next.set(`leases/${changeKey(settled)}.json`,{...await next.get(`leases/${changeKey(settled)}.json`),state:'ready'});await next.commit();
 await expect(inspectBundleHarness(upgraded.webDataDirectory,ids)).rejects.toMatchObject({code:'bundle_execution_unsettled'});
},120_000);
test('default startup leaves abandoned leases to the strict gate when a live owner holds the bundle or a process may still run',async()=>{
 const u=await startupUpgradeFixture('startup-live-control-home'),launch=u.binding().descriptor.launch,seeded=await seedSelectedLease(u,{});
 const lock=path.join(launch.webDataDirectory,'orchestration','owner.lock');await fs.mkdir(path.dirname(lock),{recursive:true});
 await fs.writeFile(lock,JSON.stringify({version:1,token:'t'.repeat(32),pid:process.pid,acquiredAt:Date.now()}));
 const {recoverSelectedBundleLeasesAtStartup}=await import('./native-bundle-lease-recovery.js');
 expect(await recoverSelectedBundleLeasesAtStartup({controlRoot:u.controlRoot,log:{}})).toEqual({status:'failed',code:'bundle_upgrade_owner_active'});
 expect(await (await openChangeStore(seeded.root,seeded.gitDir)).get(`leases/${changeKey(seeded.token)}.json`)).toMatchObject({state:'ready'});
 await fs.rm(lock);
 const running=await startupUpgradeFixture('startup-process-lease-home'),spawned=await seedSelectedLease(running,{executionKind:'process',preparation:undefined});
 expect(await recoverSelectedBundleLeasesAtStartup({controlRoot:running.controlRoot,log:{},
  verifyArtifacts:async()=>({controller:running.binding().descriptor.launch.controllerBinary})}))
  .toEqual({status:'failed',code:'mutation_termination_unconfirmed'});
 expect(await running.launch(running.pinned)).toBe(running.controlRoot);
 expect(readStartupBundleUpgradeFailure()).toBe('bundle_execution_unsettled');expect(running.binding().selection.revision).toBe(1);
 expect(await (await openChangeStore(spawned.root,spawned.gitDir)).get(`leases/${changeKey(spawned.token)}.json`)).toMatchObject({state:'ready'});
},90_000);
test('default startup never downgrades and never upgrades to an unpinned shipped version',async()=>{
 const u=await startupUpgradeFixture('startup-pin-home');
 expect(await u.launch(await pinnedRelease(u.f,'2.0.24'))).toBe(u.controlRoot);
 expect(u.binding().selection.revision).toBe(1);expect(readStartupBundleUpgradeFailure()).toBe('bundle_upgrade_unavailable');
 const newer=await startupUpgradeFixture('startup-newer-home');
 const {upgradeSelectedNativeBundleAtStartup}=await import('./native-bundle-startup-upgrade.js');
 const refused=await upgradeSelectedNativeBundleAtStartup({controlRoot:newer.controlRoot,env:{DEVRYAN_QA_OPENCODE_VERSION:'2.0.19'},artifactDirectory:await pinnedRelease(newer.f,'2.0.19'),
  createLifecycle:()=>{throw Error('a newer selected runtime is never replaced');},log:{}});
 expect(refused).toEqual({status:'failed',code:'bundle_runtime_newer_than_application'});expect(newer.binding().selection.revision).toBe(1);
},60_000);
// Aged-profile corpus (scripts/opencode-v2-native/aged-profile-fixture.mjs): the
// shapes behind past upgrade and startup lockouts, written by the product's own
// writers into the selected bundle. Default startup settles what it may, clones
// across the OpenCode pin and selects the candidate, reporting the history it
// set aside; the selection never stays behind.
const agedStartupUpgrade=async(home,scenarios,{files=0}={})=>{
 resetStartupFindings();
 // The claimed process lease is settled only after the real execution launcher
 // probes its dead owner, so the selected bundle's artifacts carry it.
 const u=await startupUpgradeFixture(home,{launcher:true}),launch=u.binding().descriptor.launch;
 const profile=await writeAgedProfile({webDataDirectory:launch.webDataDirectory,directory:u.f.seed.projectMap[0].targetDirectory,scenarios,files});
 const native=resolveSqliteDriver().open(launch.opencodeDatabasePath);try{seedAgedNativeDatabase(native,profile);}finally{native.close();}
 expect(await u.launch(u.pinned)).toBe(u.controlRoot);
 expect(readStartupBundleUpgradeFailure()).toBe(null);expect(u.binding().selection).toMatchObject({revision:2,previousBundleID:AGED_PROFILE_SOURCE_BUNDLE_ID,transition:'activate'});
 // One row per record: a missing or extra finding for any single record fails.
 const rows=source=>[...new Set(readStartupFindings().filter(row=>row.source===source).map(row=>`${row.code} ${row.key}`))].sort();
 expect(rows('bundle_verifier')).toEqual(agedFindingRows(profile.expected.findings));
 expect(rows('bundle_copy')).toEqual(agedFindingRows(profile.expected.copyFindings));
 const upgraded=u.binding().descriptor,expected=profile.expected;
 const ledger=web=>{const root=path.join(web,'harness','session-mutations',changeKey(profile.directory));return openChangeStore(root,path.join(root,'git'));};
 const stores=expected.settledLeases.length||expected.cancelledReverts.length?await Promise.all([ledger(launch.webDataDirectory),ledger(upgraded.launch.webDataDirectory)]):[];
 // Startup recovery settled the in-flight leftovers before the strict gate, in the source and the copy.
 for(const store of stores){
  for(const {key,...state} of expected.settledLeases)expect(await store.get(key)).toMatchObject({...state,cleaned:true,cleanupPending:false});
  for(const {key,sessionKey} of expected.cancelledReverts){
   expect(await store.get(key)).toMatchObject({state:'cancelled',phase:'cancelled'});expect(await store.get(sessionKey)).toMatchObject({pending:null});}
 }
 // The clone leaves exactly the archived session's undeliverable notice behind.
 const copied=resolveSqliteDriver().open(upgraded.launch.opencodeDatabasePath,{readonly:true});
 try{expect(copied.prepare('SELECT id FROM session_inbox ORDER BY id').all().map(row=>row.id))
  .toEqual(profile.native.inbox.map(row=>row.id).filter(id=>!expected.droppedInbox.includes(id)).sort());}
 finally{copied.close();}
 // Derived ledger links stay in the source and never reach the candidate.
 for(const link of expected.derivedLinks){
  expect((await fs.lstat(path.join(launch.webDataDirectory,link))).isSymbolicLink()).toBe(true);
  await expect(fs.lstat(path.join(upgraded.launch.webDataDirectory,link))).rejects.toMatchObject({code:'ENOENT'});
 }
 // The upgraded owner adopts the Cursor intents its source bundle stamped.
 expect(upgraded.sourceBundleID).toBe(AGED_PROFILE_SOURCE_BUNDLE_ID);
 expect(await recoverAgedCursorIntents({webDataDirectory:upgraded.launch.webDataDirectory,directory:profile.directory,ownerID:upgraded.bundleID,sourceOwnerID:upgraded.sourceBundleID}))
  .toEqual({settled:expected.cursorIntents,isolated:[],remaining:[]});
 resetStartupFindings();
 return {u,profile,launch,upgraded:upgraded.launch};
};
// One selected bundle holds every scenario, as an aged installation does. The
// bulk scenario's loose ledger objects are copied as rows of the sidecar, never
// of a sealed document (the incident's 139,493 inline rows passed 32 MiB).
test('the whole aged-profile corpus in one selected bundle upgrades at startup and its sealed documents carry no file rows',async()=>{
 const files=100,{upgraded}=await agedStartupUpgrade('aged-corpus-home',AGED_PROFILE_SCENARIO_NAMES,{files});
 const bundle=path.dirname(upgraded.webDataDirectory),rows=await preparedRows(path.join(bundle,'prepared.json'));
 expect(rows.filter(row=>/^web-data\/harness\/session-mutations\/[a-f0-9]{64}\/git\/objects\/[a-f0-9]{2}\//.test(row.path)).length).toBeGreaterThanOrEqual(files);
 expect(rows.some(row=>row.path.includes('/codex-usage/aged-account/.tmp/'))).toBe(false);
 // A row inline costs at least its path and hash; neither sealed document holds them.
 const inline=rows.reduce((total,row)=>total+row.path.length+row.sha256.length,0);
 for(const file of ['prepared.json','sources/preparation.json'])expect((await fs.stat(path.join(bundle,file))).size*4).toBeLessThan(inline);
},90_000);
test('a startup upgrade killed during its copy leaves an unsealed candidate that the next launch replaces',async()=>{
 const u=await startupUpgradeFixture('startup-interrupted-home'),shipped=sha256(await fs.readFile(path.join(u.pinned,'native-bundle.json')));
 const candidate=path.join(u.controlRoot,'bundles',nativeUpgradeBundleID(shipped,1));
 await fs.mkdir(path.join(candidate,'web-data'),{recursive:true,mode:0o700});await fs.writeFile(path.join(candidate,'web-data','partial'),'interrupted copy');
 expect(await u.launch(u.pinned)).toBe(u.controlRoot);
 expect(u.binding().selection).toMatchObject({revision:2,selectedBundleID:nativeUpgradeBundleID(shipped,1)});
 expect(await fs.stat(path.join(candidate,'web-data','partial')).catch(error=>error.code)).toBe('ENOENT');
 expect((await fs.readdir(path.join(u.controlRoot,'bundles'))).filter(name=>name.startsWith('.stale-'))).toEqual([]);
},60_000);
test('fresh default startup seeds the global OpenCode config directory under an OPENCODE_CONFIG_DIR layer',async()=>{
 const f=await fixture(),home=path.join(f.root,'layered-home'),release=await releaseArtifacts(f,'A'),global=path.join(home,'.config','opencode'),overlay=path.join(f.root,'layered-overlay');
 for(const [file,text] of [[path.join(global,'agents','g.md'),'global'],[path.join(global,'agents','shared.md'),'global'],[path.join(overlay,'agents','shared.md'),'overlay'],[path.join(overlay,'agents','o.md'),'overlay']]){
  await fs.mkdir(path.dirname(file),{recursive:true});await fs.writeFile(file,text);}
 const {provisionDefaultNativeBundle}=await import('./native-default-bundle.js');
 const controlRoot=await provisionDefaultNativeBundle({env:{PATH:process.env.PATH,OPENCODE_CONFIG_DIR:overlay},home,cwd:f.seed.projectMap[0].targetDirectory,artifactDirectory:release,runMigration:f.runMigration,
  verifyArtifacts:async({manifestPath,manifestSha256,launcher})=>{const directory=path.dirname(manifestPath);return {directory,manifestPath,manifestSha256,launcher,
   controller:path.join(directory,'DevRyan-controller'),writer:path.join(directory,'DevRyan-writer'),manifest:JSON.parse(await fs.readFile(manifestPath,'utf8'))};}});
 const agents=path.join(readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:controlRoot}).descriptor.launch.opencodeConfigDirectory,'agents');
 expect((await fs.readdir(agents)).sort()).toEqual(['g.md','o.md','shared.md']);expect(await fs.readFile(path.join(agents,'shared.md'),'utf8')).toBe('overlay');
});
test('the stale sweep keeps a matching sealed draft',async()=>{
 const f=await fixture(),home=path.join(f.root,'sweep-sealed-home'),release=await releaseArtifacts(f,'A'),bundles=path.dirname(draftRoot(home));
 await expect(launchDefault(f,home,release,timedOut)).rejects.toMatchObject({code:'native_migration_timeout'});
 const preparation=path.join(draftRoot(home),'sources','preparation.json'),sealed=await fs.readFile(preparation);
 await fs.mkdir(path.join(bundles,'.stale-left','sources'),{recursive:true});await fs.writeFile(path.join(bundles,'.stale-left','sources','preparation.json'),sealed);
 await launchDefault(f,home,release);
 expect(await fs.readdir(bundles)).toEqual(['default-native']);expect(await fs.readFile(preparation)).toEqual(sealed);
});
const killedBeforeSelect=async(f,home,release)=>{
 const link=fs.link;fs.link=async(source,target)=>{if(path.basename(String(target))==='selection.lock')throw Object.assign(Error('killed before select'),{code:'EKILLED'});return link.call(fs,source,target);};
 try{await expect(launchDefault(f,home,release)).rejects.toMatchObject({code:'EKILLED'});}finally{fs.link=link;}
 expect(await fs.stat(path.join(draftRoot(home),'prepared.json')).then(stat=>stat.isFile())).toBe(true);
};
test('a sealed default draft whose migrated database was reopened before selection relaunches',async()=>{
 const f=await fixture(),home=path.join(f.root,'unselected-home'),release=await releaseArtifacts(f,'A');
 await killedBeforeSelect(f,home,release);
 const opencode=path.join(draftRoot(home),'opencode');expect((await fs.readdir(opencode)).sort()).toEqual(['opencode.db','opencode.db-shm','opencode.db-wal']);
 const preparation=await fs.readFile(path.join(draftRoot(home),'sources','preparation.json'));
 const controlRoot=await launchDefault(f,home,release);
 expect(readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:controlRoot}).descriptor.bundleID).toBe('default-native');
 expect(await fs.readFile(path.join(draftRoot(home),'sources','preparation.json'))).toEqual(preparation);
 // Shared memory is not snapshot content; committed WAL pages still are.
 const rows=await preparedRows(path.join(draftRoot(home),'prepared.json'));
 expect(rows.map(row=>row.path)).toEqual(expect.arrayContaining(['opencode/opencode.db','opencode/opencode.db-wal']));
 expect(rows.some(row=>row.path.endsWith('.db-shm'))).toBe(false);
 const store=createRuntimeBundleStore({controlRoot,runMigration:async()=>{throw Error('fixture no import');},
  withQuiescedSource:async()=>{throw Error('fixture no checkpoint');},verifyArtifacts:async()=>{}});
 await fs.appendFile(path.join(opencode,'opencode.db-wal'),'\0');
 await expect(store.verify({bundleID:'default-native',phase:'prepared'})).rejects.toMatchObject({code:'bundle_snapshot_changed'});
});
test('a tampered sealed default draft is reset before selection, never trusted',async()=>{
 const f=await fixture(),home=path.join(f.root,'tampered-home'),release=await releaseArtifacts(f,'A');
 await killedBeforeSelect(f,home,release);
 const injected=path.join(draftRoot(home),'web-data','injected.json');await fs.writeFile(injected,'{"not":"prepared"}');
 const store=createRuntimeBundleStore({controlRoot:path.dirname(path.dirname(draftRoot(home))),runMigration:async()=>{throw Error('fixture no import');},
  withQuiescedSource:async()=>{throw Error('fixture no checkpoint');},verifyArtifacts:async()=>{}});
 await expect(store.verify({bundleID:'default-native',phase:'prepared'})).rejects.toMatchObject({code:'bundle_snapshot_changed'});
 const controlRoot=await launchDefault(f,home,release);
 expect(readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:controlRoot}).descriptor.bundleID).toBe('default-native');
 expect(await fs.stat(injected).catch(error=>error.code)).toBe('ENOENT');expect(await fs.readdir(path.dirname(draftRoot(home)))).toEqual(['default-native']);
});
test('only the bundle database wal-index is outside the prepared snapshot; any other planted *.db-shm resets the draft',async()=>{
 const f=await fixture(),home=path.join(f.root,'planted-shm-home'),release=await releaseArtifacts(f,'A');
 await killedBeforeSelect(f,home,release);
 const planted=path.join(draftRoot(home),'web-data','evil.db-shm');await fs.writeFile(planted,'tamper');
 const store=createRuntimeBundleStore({controlRoot:path.dirname(path.dirname(draftRoot(home))),runMigration:async()=>{throw Error('fixture no import');},
  withQuiescedSource:async()=>{throw Error('fixture no checkpoint');},verifyArtifacts:async()=>{}});
 await expect(store.verify({bundleID:'default-native',phase:'prepared'})).rejects.toMatchObject({code:'bundle_snapshot_changed'});
 const controlRoot=await launchDefault(f,home,release);
 expect(readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:controlRoot}).descriptor.bundleID).toBe('default-native');
 expect(await fs.stat(planted).catch(error=>error.code)).toBe('ENOENT');
});
test('an interrupted fresh-source removal after selection leaves only a sibling the next launch sweeps',async()=>{
 const f=await fixture(),home=path.join(f.root,'removal-home'),release=await releaseArtifacts(f,'A'),state=path.join(home,'.local','state','devryan');
 const rm=fs.rm;fs.rm=async(target,...rest)=>{
  if(path.basename(String(target)).startsWith('.fresh-native-source.removing-')||String(target)===path.join(state,'fresh-native-source')){
   await rm.call(fs,path.join(String(target),'web-data'),{recursive:true});throw Object.assign(Error('killed during removal'),{code:'EKILLED'});}
  return rm.call(fs,target,...rest);};
 try{await expect(launchDefault(f,home,release)).rejects.toMatchObject({code:'EKILLED'});}finally{fs.rm=rm;}
 const controlRoot=path.join(state,'runtime-bundles'),selection=await fs.readFile(path.join(controlRoot,'selection.json'));
 expect(await fs.stat(path.join(state,'fresh-native-source')).catch(error=>error.code)).toBe('ENOENT');
 expect((await fs.readdir(state)).filter(name=>name.startsWith('.fresh-native-source.removing-'))).toHaveLength(1);
 expect(await launchDefault(f,home,release,timedOut)).toBe(controlRoot);
 expect((await fs.readdir(state)).sort()).toEqual(['runtime-bundles']);expect(await fs.readFile(path.join(controlRoot,'selection.json'))).toEqual(selection);
});
// Counts reads of a lock file: each failed acquisition reads the holder before it waits, so the count is the waiter's poll count.
const countLockReads=lock=>{const read=fs.readFile;let n=0;const spy=vi.spyOn(fs,'readFile').mockImplementation((file,...rest)=>{if(String(file)===lock)n++;return read.call(fs,file,...rest);});return {count:()=>n,restore:()=>spy.mockRestore()};};
test('a concurrent first start waits for a live provisioning holder longer than the default lock timeout',async()=>{
 const f=await fixture(),home=path.join(f.root,'concurrent-home'),release=await releaseArtifacts(f,'A');
 let holding,letGo;const inside=new Promise(resolve=>{holding=resolve;}),gate=new Promise(resolve=>{letGo=resolve;});
 const slow=async request=>{holding();await gate;return f.runMigration(request);};
 const first=launchDefault(f,home,release,slow);
 await inside;
 const reads=countLockReads(bootstrapLock(home)),waiting=launchDefault(f,home,release,timedOut);
 // Jump past the 5 s default lock timeout, then require a poll after the jump: the waiter was not timed out by it.
 const now=Date.now,clockJump=vi.spyOn(Date,'now').mockImplementation(()=>now()+6_000),before=reads.count();
 try{await vi.waitFor(()=>expect(reads.count()).toBeGreaterThan(before+1));}finally{clockJump.mockRestore();reads.restore();}
 letGo();
 const [owner,waiter]=await Promise.all([first,waiting]);
 expect(waiter).toBe(owner);expect(readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:owner}).descriptor.bundleID).toBe('default-native');
},60_000);
const bootstrapLock=home=>path.join(home,'.local','state','devryan','runtime-bundles','bootstrap.lock');
const plantLock=async(home,owner)=>{await fs.mkdir(path.dirname(bootstrapLock(home)),{recursive:true,mode:0o700});
 await fs.writeFile(bootstrapLock(home),JSON.stringify({ownerToken:'f'.repeat(32),...owner})+'\n',{mode:0o600});};
// A pid reused after the lock was written: a live process started after its createdAt.
const reusedPid=async()=>{const c=spawn('/bin/sleep',['60']);await new Promise((resolve,reject)=>{c.once('spawn',resolve);c.once('error',reject);});return c;};
test('a bootstrap lock whose pid a later process reused, or whose holder died, is reclaimed at once',async()=>{
 const f=await fixture(),release=await releaseArtifacts(f,'A'),reused=await reusedPid();
 const dead=spawn(process.execPath,['-e','']),deadPid=await new Promise(resolve=>dead.on('close',()=>resolve(dead.pid)));
 try{for(const pid of [reused.pid,deadPid]){
  const home=path.join(f.root,`reclaimed-lock-${pid}`);await plantLock(home,{pid,createdAt:Date.now()-60_000});
  const started=Date.now(),controlRoot=await launchDefault(f,home,release);expect(Date.now()-started).toBeLessThan(30_000);
  expect(readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:controlRoot}).descriptor.bundleID).toBe('default-native');
  expect(await fs.stat(bootstrapLock(home)).catch(error=>error.code)).toBe('ENOENT');
 }}finally{reused.kill();}
},90_000);
test('a live original bootstrap holder is waited for however old its lock reads, even after a system sleep',async()=>{
 const f=await fixture(),release=await releaseArtifacts(f,'A');
 // This process and launchd both started before their locks were written; a sleep only advances the clock.
 for(const [pid,createdAt,clock] of [[process.pid,Date.now(),11*60_000],[1,Date.now(),11*60_000]]){
  const home=path.join(f.root,`live-lock-${pid}`);await plantLock(home,{pid,createdAt});
  const now=Date.now,clockJump=vi.spyOn(Date,'now').mockImplementation(()=>now()+clock);
  try{
   let settled=false;const launch=launchDefault(f,home,release).finally(()=>{settled=true;});
   const reads=countLockReads(bootstrapLock(home)),before=reads.count();
   try{await vi.waitFor(()=>expect(reads.count()).toBeGreaterThan(before+2));}finally{reads.restore();}
   expect(settled).toBe(false);
   expect(await fs.stat(path.join(draftRoot(home))).catch(error=>error.code)).toBe('ENOENT');
   expect(JSON.parse(await fs.readFile(bootstrapLock(home),'utf8'))).toMatchObject({pid,createdAt});
   await fs.rm(bootstrapLock(home));
   expect(readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:await launch}).descriptor.bundleID).toBe('default-native');
  }finally{clockJump.mockRestore();}
 }
},90_000);
test('five concurrent first starts on a reused-pid bootstrap lock provision exactly once',async()=>{
 const f=await fixture(),release=await releaseArtifacts(f,'A'),home=path.join(f.root,'race-home'),reused=await reusedPid();
 let active=0,overlap=false,calls=0;
 const counted=async request=>{calls++;if(++active>1)overlap=true;try{return await f.runMigration(request);}finally{active--;}};
 try{
  await plantLock(home,{pid:reused.pid,createdAt:Date.now()-60_000});
  const started=Date.now(),roots=await Promise.all(Array.from({length:5},()=>launchDefault(f,home,release,counted)));
  expect(Date.now()-started).toBeLessThan(30_000);expect(new Set(roots).size).toBe(1);expect(overlap).toBe(false);
  expect(readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:roots[0]}).descriptor.bundleID).toBe('default-native');
 }finally{reused.kill();}
 const single=path.join(f.root,'single-home');let singleCalls=0;
 await launchDefault(f,single,release,async request=>{singleCalls++;return f.runMigration(request);});
 expect(calls).toBe(singleCalls);
},120_000);
test('selected default bundle still verifies after its one-shot owner snapshot is consumed',async()=>{
 const f=await fixture(),home=path.join(f.root,'owner-home'),owners={'supabase-local-owner':{id:'10000000-0000-4000-8000-000000000001',scope:'local-admin'}};
 const controlRoot=await launchDefault(f,home,await releaseArtifacts(f,'A'),f.runMigration,async()=>({localOwners:owners}));
 const {restoreNativeSetupOwners}=await import('./native-setup-local-owners.js'),{createSessionVault}=await import('../../multi-user/vault.js');
 const webData=readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:controlRoot}).descriptor.launch.webDataDirectory;
 for(const start of [1,2])await restoreNativeSetupOwners(webData);
 expect((await createSessionVault({dataDirectory:webData})).get('supabase-local-owner').principal).toMatchObject({id:owners['supabase-local-owner'].id,scope:'local-admin'});
 expect(await fs.stat(path.join(webData,'native-setup-local-owners.json')).catch(error=>error.code)).toBe('ENOENT');
 const store=createRuntimeBundleStore({controlRoot,allowRecoveredInputStartup:true,runMigration:async()=>{throw Error('fixture no import');},
  withQuiescedSource:async()=>{throw Error('fixture no checkpoint');},verifyArtifacts:async()=>{}});
 await expect(store.verify({bundleID:'default-native',phase:'resume'})).resolves.toMatchObject({integrity:'verified'});
});
test('fresh default startup refuses to reset a symlinked draft and leaves its target untouched',async()=>{
 const f=await fixture(),home=path.join(f.root,'symlink-home'),outside=path.join(f.root,'outside');
 await fs.mkdir(outside);await fs.writeFile(path.join(outside,'kept.txt'),'kept');
 await fs.mkdir(path.dirname(draftRoot(home)),{recursive:true});await fs.symlink(outside,draftRoot(home));
 await expect(launchDefault(f,home,await releaseArtifacts(f,'A'))).rejects.toMatchObject({code:'bundle_path_invalid'});
 expect(await fs.readFile(path.join(outside,'kept.txt'),'utf8')).toBe('kept');
 await fs.rm(draftRoot(home));await fs.symlink(outside,path.join(path.dirname(draftRoot(home)),'.stale-link'));
 await expect(launchDefault(f,home,await releaseArtifacts(f,'B'))).rejects.toMatchObject({code:'bundle_path_invalid'});
 expect(await fs.readFile(path.join(outside,'kept.txt'),'utf8')).toBe('kept');
});

async function recoveryFixture(reconcileRollback){
 const f=await fixture();await f.store.prepare(f.baselineInput);await f.store.select({bundleID:'baseline',expectedRevision:0});
 const candidate=await f.store.prepare({...f.baselineInput,bundleID:'candidate',source:{kind:'bundle',bundleID:'baseline'}});await f.store.select({bundleID:'candidate',expectedRevision:1});
 const options={controlRoot:f.controlRoot,withQuiescedSource:f.withQuiescedSource,runMigration:f.runMigration,verifyArtifacts:f.verifyArtifacts,captureCredentials,readProcessIdentity:()=>null};
 const store=createRuntimeBundleStore({...options,reconcileRollback});return {...f,candidate,options,store};
}
test('projection exception leaves durable pending B and cold bootstrap cannot open it; local resume CAS bumps B to B',async()=>{
 let projection=0;const f=await recoveryFixture(async({target})=>{projection++;await fs.writeFile(path.join(target.launch.webDataDirectory,'partial-target.txt'),'partial target only');throw Error('simulated projection crash');});
 await expect(f.store.rollback({targetBundleID:'baseline',expectedRevision:2})).rejects.toThrow('simulated projection crash');
 expect(projection).toBe(1);const intent=readRollbackIntentSync(f.controlRoot);expect(intent.state).toBe('pending');expect(intent.revision).toBe(2);
 await expect(f.store.select({bundleID:'baseline',expectedRevision:2})).rejects.toMatchObject({code:'bundle_recovery_resume_required'});
 await expect(f.store.prepare({...f.baselineInput,bundleID:'escape',source:{kind:'bundle',bundleID:'candidate'}})).rejects.toMatchObject({code:'bundle_recovery_resume_required'});
 expect((await f.store.readSelected()).selection).toMatchObject({selectedBundleID:'candidate',revision:2,reconciliationRequired:false});
 const cold=readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:f.controlRoot},{allowHeldInspection:true});expect(cold.admission).toBe('held');expect(cold.rollbackRecovery.reason).toBe('bundle_rollback_pending');
 await expect(f.store.resume({expectedRevision:1})).rejects.toMatchObject({code:'bundle_selection_revision_conflict'});
 const selected=await f.store.resume({expectedRevision:2});expect(selected).toMatchObject({selectedBundleID:'candidate',revision:3,reconciliationRequired:false});
 expect(readRollbackIntentSync(f.controlRoot).state).toBe('resumed');expect(readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:f.controlRoot}).admission).toBe('pending');
 expect(await fs.readFile(path.join(f.controlRoot,'bundles','baseline','web-data','partial-target.txt'),'utf8')).toBe('partial target only');
});
test('resume refuses original live process, modified B, missing receipt and changed credential snapshot without selector writes',async()=>{
 const f=await recoveryFixture(async()=>({status:'blocked',reason:'bundle_credential_conflict'}));await f.store.rollback({targetBundleID:'baseline',expectedRevision:2});
 const before=await fs.readFile(path.join(f.controlRoot,'selection.json'));
 const active=createRuntimeBundleStore({...f.options,readProcessIdentity:pid=>({pid,startIdentity:pid===1000001?'fixture original host':'other process'})});
 await expect(active.resume({expectedRevision:3})).rejects.toMatchObject({code:'bundle_recovery_original_process_active'});
 const changedCredentials=createRuntimeBundleStore({...f.options,captureCredentials:async()=>{const snapshot={...emptyCredentialSnapshot,credentials:[{synthetic:true}]};return {protocol:NATIVE_BUNDLE_CREDENTIAL_CONTRACT,status:'captured',snapshot,sha256:sha256(canonicalJSON(snapshot))};}});
 await expect(changedCredentials.resume({expectedRevision:3})).rejects.toMatchObject({code:'bundle_recovery_candidate_changed'});
 const input=path.join(f.candidate.launch.webDataDirectory,'changed.txt');await fs.writeFile(input,'new B work');
 await expect(f.store.resume({expectedRevision:3})).rejects.toMatchObject({code:'bundle_recovery_candidate_changed'});await fs.rm(input);
 const intent=readRollbackIntentSync(f.controlRoot);await fs.rm(intent.settlement.controller.receipt.path);
 await expect(f.store.resume({expectedRevision:3})).rejects.toMatchObject({code:'bundle_recovery_exit_unverified'});
 expect(await fs.readFile(path.join(f.controlRoot,'selection.json'))).toEqual(before);
});
test('static incompatible A contract never checkpoints, projects or closes B admission',async()=>{
 let projects=0;const f=await recoveryFixture(async input=>{projects++;return reconciledCredentials(input);});
 const source=await f.store.readSelected(),before=f.checkpoints.length;
 const refused=createRuntimeBundleStore({...f.options,verifyArtifacts:async input=>{const result=await f.verifyArtifacts(input);return input.launch.opencodeDatabasePath===source.descriptor.launch.opencodeDatabasePath?result:{manifest:{compiledContracts:['devryan.bundle.credentials/1']}};},reconcileRollback:async()=>{projects++;}});
 await expect(refused.rollback({targetBundleID:'baseline',expectedRevision:2})).rejects.toMatchObject({code:'bundle_credential_contract_incompatible'});
 expect(projects).toBe(0);expect(f.checkpoints).toHaveLength(before);expect(readRollbackIntentSync(f.controlRoot)).toBeNull();expect(readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:f.controlRoot}).admission).toBe('pending');
});
test('verified completion is durable before A CAS and older completed intent does not hold a later valid activation',async()=>{
 const f=await recoveryFixture(reconciledCredentials);const result=await f.store.rollback({targetBundleID:'baseline',expectedRevision:2});
 expect(result.selection).toMatchObject({revision:3,selectedBundleID:'baseline',reconciliationRequired:false});
 const intent=readRollbackIntentSync(f.controlRoot);expect(intent.state).toBe('completed');expect(intent.completion.protocol).toBe(NATIVE_BUNDLE_CREDENTIAL_CONTRACT);
 expect(readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:f.controlRoot}).admission).toBe('pending');
 await f.store.select({bundleID:'candidate',expectedRevision:3});expect(readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:f.controlRoot}).admission).toBe('pending');
});

test('target with only historical native credential contract refuses new clone before checkpoint',async()=>{
 const f=await fixture({compiledContracts:['devryan.bundle.credential-owners/2','devryan.bundle.credentials/1']});await f.store.prepare(f.baselineInput);await f.store.select({bundleID:'baseline',expectedRevision:0});const before=f.checkpoints.length;
 await expect(f.store.prepare({...f.baselineInput,bundleID:'candidate',source:{kind:'bundle',bundleID:'baseline'}})).rejects.toMatchObject({code:'bundle_credential_contract_incompatible'});expect(f.checkpoints).toHaveLength(before);await expect(fs.lstat(path.join(f.controlRoot,'bundles','candidate'))).rejects.toMatchObject({code:'ENOENT'});
});


test('selection writes no Claude activation intent and the store has no cold Claude restore',async()=>{
 const f=await fixture();
 await f.store.prepare(f.baselineInput); await f.store.select({bundleID:'baseline',expectedRevision:0});
 await f.store.prepare({...f.baselineInput,bundleID:'candidate',source:{kind:'bundle',bundleID:'baseline'}});
 // A caller still passing the retired Claude-update flag gets an ordinary activation.
 expect(await f.store.select({bundleID:'candidate',expectedRevision:1,claudeUpdate:true})).toMatchObject({revision:2,selectedBundleID:'candidate',transition:'activate'});
 await expect(fs.lstat(path.join(f.controlRoot,'claude-activation.json'))).rejects.toMatchObject({code:'ENOENT'});
 expect(f.store).not.toHaveProperty('restoreUnstartedClaude');
});

test('a verified clone supplies immutable proof for adopting an inherited preparing deletion',async()=>{
 const f=await fixture(),baseline=await f.store.prepare(f.baselineInput);
 await f.store.select({bundleID:'baseline',expectedRevision:0});
 const db=resolveSqliteDriver().open(baseline.launch.opencodeDatabasePath,{readonly:true});
 let row;try{row=db.prepare('SELECT id,directory,parent_id FROM session_v2 WHERE parent_id IS NULL LIMIT 1').get();}finally{db.close();}
 const {ledgerHosts}=await import('../../../../../harness-runtime/test/ledger-hosts.js');
 // The product's ledger: two hosts, each its own devryan-ledger process, closed when the test ends.
 const ledgers=ledgerHosts();onTestFinished(()=>ledgers.close());
 const source=ledgers.create({directory:path.join(baseline.launch.webDataDirectory,'harness','session-mutations')});
 await source.registerNativeSession({directory:row.directory,sessionID:row.id,parentID:row.parent_id});
 const intent=await source.beginNativeRemoval({directory:row.directory,rootSessionID:row.id,ownerID:'earlier-bundle'});
 const candidate=await f.store.prepare({...f.baselineInput,bundleID:'removal-successor',source:{kind:'bundle',bundleID:'baseline'}});
 await f.store.select({bundleID:candidate.bundleID,expectedRevision:1});
 const verified=await f.store.verify({bundleID:candidate.bundleID,phase:'resume'});
 expect(Object.keys(verified)).not.toContain('removalInheritance');
 const proof=verified.removalInheritance;
 expect(proof.checkpointID).toBe(candidate.checkpoint.checkpointID);
 const ref=proof.refs.find(value=>value.directory===row.directory&&value.ref==='refs/devryan/state');
 expect(ref).toBeDefined();
 const target=ledgers.create({directory:path.join(candidate.launch.webDataDirectory,'harness','session-mutations')});
 const before=await target.nativeAdmissionState({directory:row.directory,sessionID:row.id});
 expect(await target.recoverNativeRemovalOwnership({directory:row.directory,ownerID:candidate.bundleID,checkpointID:proof.checkpointID,sourceOID:ref.oid})).toBe(1);
 expect(await target.nativeAdmissionState({directory:row.directory,sessionID:row.id})).toEqual(before);
 expect(await target.nativeRemoval({directory:row.directory,intentID:intent.id})).toMatchObject({ownerID:candidate.bundleID,state:'preparing',removed:[]});
 expect(await source.nativeRemoval({directory:row.directory,intentID:intent.id})).toEqual(intent);
});
