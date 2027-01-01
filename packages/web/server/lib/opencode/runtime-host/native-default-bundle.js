import {readDevRyanEnv} from '@devryan/shared-runtime/lib/legacy-environment.js';
import {resolveDevRyanDataRoot} from '@devryan/shared-runtime/node/data-root.js';
import fs from 'node:fs/promises';
import path from 'node:path';
import os from 'node:os';
import {createHash,randomBytes} from 'node:crypto';
import {executionArtifacts} from '../execution-artifacts.js';
import {resolveSqliteDriver} from '../sqlite-driver.js';
import {DEVRYAN_MANAGED_PLUGINS} from '../managed-plugins.js';
import {verifyNativeRuntimeArtifacts,readNativeRuntimeManifest} from './native-artifacts.js';
import {timeStartupPhase} from '../startup-timing.js';
import {runNativeMigrationProcess} from './native-migration-process.js';
import {createRuntimeBundleStore,recoverRuntimeBundleRebind} from './runtime-bundle.js';
import {createRuntimeBundleCheckpoint} from './bundle-checkpoint.js';
import {withCrossProcessFileLock} from '../../../../../harness-runtime/lib/atomic-file.js';
import {nativeBundleFileOperations} from './native-bundle-file-operations.js';
import {seedNativeSetup} from './native-setup-seed.js';
import {readRuntimeBundleBinding} from './runtime-bundle-binding.js';
import {resolveRuntimeBundleRoot} from './runtime-bundle-root.js';
import {pruneRetainedNativeArtifacts,retainNativeArtifacts} from './retained-native-artifacts.js';
import {protectNativeSetupSource,removeNativeSetupSource,resetAbandonedNativeSetupSource,sweepRemovedNativeSetupSources} from './native-setup-source.js';
import {canonicalJSON,isRecord,readBundleJSON,sha256} from './bundle-migration-inventory.js';
import {reclaimReusedLock} from './native-setup-local-owners.js';
import {upgradeSelectedNativeBundleAtStartup} from './native-bundle-startup-upgrade.js';
import {settleStoppedRuntimeAtStartup} from './native-bundle-stopped-runtime.js';
import {recordStartupBundleUpgradeFailure} from './bundle-startup-upgrade-status.js';
import {recoverSelectedBundleLeasesAtStartup} from './native-bundle-lease-recovery.js';
import {recoverSelectedBundleTasksAtStartup} from './native-bundle-task-recovery.js';

const hash=bytes=>createHash('sha256').update(bytes).digest('hex');
const fail=code=>Object.assign(new Error(code),{code,status:503});
// A live holder may be provisioning the real artifacts (retention copy, several
// artifact verifications, a migration spawn); a dead or reused holder pid is reclaimed at once.
const BOOTSTRAP_LOCK_TIMEOUT_MS=5*60_000;
const exists=async file=>{try{await fs.lstat(file);return true;}catch(error){if(error.code==='ENOENT')return false;throw error;}};
const nativePluginIDs={
 '@rama_nigg/open-cursor':['devryan.provider-compat'],
 'opencode-gpt-imagegen':['opencode-gpt-imagegen'],
 'devryan-skill-context':['devryan.reviewed-skills'],'devryan-document-reader':['devryan.document-reader'],
};
const syncDirectory=async directory=>{const handle=await fs.open(directory,'r');try{await handle.sync();}catch{}finally{await handle.close();}};
const owned=async(directory,parent)=>{
 const stat=await fs.lstat(directory);
 if(path.dirname(directory)!==parent||!stat.isDirectory()||stat.isSymbolicLink()||await fs.realpath(directory)!==directory
  ||typeof process.getuid==='function'&&stat.uid!==process.getuid())throw fail('bundle_path_invalid');
};
/** Call inside the bootstrap lock, only while no selection.json exists. Before any
 * selection nothing under bundles/ is user data: v1 sources are only read and v2
 * conversations exist only after selection. store.prepare resumes a default draft
 * only when its sources/preparation.json seals this exact input (whose hash covers
 * the artifact manifest, source paths and project map); any other draft, such as an
 * interrupted copy or one sealed by an earlier build or cwd, fails every launch.
 * So does a matching draft whose prepared.json no longer verifies (changed after
 * its seal); it is reset, never trusted. Remove it with the source files derived
 * from its manifest and cwd. */
const resetStaleDefaultDraft=async({controlRoot,sourceRoot,inputSha256,verifySealed})=>{
 const bundles=path.join(controlRoot,'bundles'),root=path.join(bundles,'default-native');
 if(await exists(root)){
  await owned(bundles,controlRoot);await owned(root,bundles);
  let draft;try{draft=await readBundleJSON(path.join(root,'sources','preparation.json'));}
  catch(error){if(!['ENOENT','ENOTDIR','bundle_document_invalid'].includes(error.code)&&!(error instanceof SyntaxError))throw error;}
  if(isRecord(draft)&&[1,2].includes(draft.schema)&&draft.inputSha256===inputSha256){
   if(!await exists(path.join(root,'prepared.json')))return false;
   try{await verifySealed();return false;}catch{}
  }
 }
 for(const name of ['reviewed-native.json','reviewed-plugins.json']){
  const file=path.join(sourceRoot,name);if(!await exists(file))continue;
  await owned(sourceRoot,path.dirname(controlRoot));const stat=await fs.lstat(file);
  if(!stat.isFile()||typeof process.getuid==='function'&&stat.uid!==process.getuid())throw fail('bundle_path_invalid');
  await fs.rm(file);
 }
 if(!await exists(root))return false;
 // Never remove in place: an interrupted removal leaves only a sibling the next launch sweeps.
 const stale=path.join(bundles,`.stale-${randomBytes(8).toString('hex')}`);
 await fs.rename(root,stale);await syncDirectory(bundles);await fs.rm(stale,{recursive:true});return true;
};
/** Call inside the bootstrap lock before any draft or seed decision while no
 * selection.json exists (the abandoned-seed reset refuses while any bundles/* entry
 * exists), or through sweepSelectedLeftovers once one does. */
const sweepStaleDrafts=async controlRoot=>{
 const bundles=path.join(controlRoot,'bundles');let names;
 try{names=(await fs.readdir(bundles)).filter(name=>name.startsWith('.stale-'));}catch(error){if(error.code==='ENOENT')return;throw error;}
 if(names.length)await owned(bundles,controlRoot);
 for(const name of names){const entry=path.join(bundles,name);await owned(entry,bundles);await fs.rm(entry,{recursive:true});}
};
const optionalJSON=async file=>{try{return await readBundleJSON(file);}catch(error){if(error.code==='ENOENT')return null;throw error;}};
/** Inside selection.lock of an unheld selection. Each clone upgrade leaves its source
 * bundle behind (a full copy of the user's data). Removed are only the bundles whose
 * content was carried forward: the selected bundle's ancestors, following
 * `sourceBundleID` as far as descriptors exist. A bundle that was rolled back is
 * nobody's source and may hold the only copy of what was written in it, so it stays.
 * Also kept: the selected bundle, its rollback target (previousBundleID), any
 * bundle created at or after the selected one (a pending upgrade candidate), and
 * every entry without a valid descriptor (an interrupted or concurrent copy).
 * The oldest ancestor goes first, so an interrupted run leaves the chain whole.
 * Nothing is pruned while a rebind is unsettled. Clone origins and source bundle IDs
 * are only compared as strings, never opened. Removal renames aside first, so an
 * interrupted removal is swept as a stale draft at the next launch. */
export const pruneSupersededBundles=async controlRoot=>{
 const rebind=await optionalJSON(path.join(controlRoot,'rebind','intent.json'));
 if(rebind!==null&&(!isRecord(rebind)||['pending','restoring'].includes(rebind.state)))return [];
 const selection=await readBundleJSON(path.join(controlRoot,'selection.json'));
 if(!isRecord(selection)||typeof selection.selectedBundleID!=='string'||selection.reconciliationRequired)return [];
 const keep=new Set([selection.selectedBundleID,selection.previousBundleID].filter(id=>typeof id==='string'));
 const bundles=path.join(controlRoot,'bundles');
 const descriptors=new Map();
 for(const name of (await fs.readdir(bundles)).sort()){
  if(name.startsWith('.'))continue;
  try{const value=await readBundleJSON(path.join(bundles,name,'descriptor.json'));
   if(isRecord(value)&&value.bundleID===name&&Number.isFinite(value.createdAt))descriptors.set(name,value);}
  catch{}
 }
 const selected=descriptors.get(selection.selectedBundleID);
 if(!selected)return [];
 const chain=new Map([[selection.selectedBundleID,selected]]);
 for(let source=selected.sourceBundleID;typeof source==='string'&&descriptors.has(source)&&!chain.has(source);source=chain.get(source).sourceBundleID)
  chain.set(source,descriptors.get(source));
 const pruned=[];
 for(const [name,value] of [...chain].reverse()){
  if(keep.has(name)||value.createdAt>=selected.createdAt)continue;
  const entry=path.join(bundles,name);await owned(entry,bundles);
  const stale=path.join(bundles,`.stale-${randomBytes(8).toString('hex')}`);
  await fs.rename(entry,stale);await syncDirectory(bundles);await fs.rm(stale,{recursive:true});
  pruned.push(name);
 }
 return pruned;
};
/** Inside the bootstrap lock of an unheld selection. It never waits for a lifecycle
 * operation: while one holds selection.lock, a later launch sweeps instead. Storage
 * hygiene never blocks a verified selected launch; its failure is only reported. */
const sweepSelectedLeftovers=async controlRoot=>{
 try{
  await withCrossProcessFileLock(path.join(controlRoot,'selection.lock'),async()=>{
   if(readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:controlRoot},{allowHeldInspection:true}).admission==='held')return;
   await sweepStaleDrafts(controlRoot);
   const pruned=await pruneSupersededBundles(controlRoot);
   if(pruned.length)console.info(`[runtime-bundle] removed ${pruned.length} superseded runtime bundle(s)`);
   await pruneRetainedNativeArtifacts({controlRoot});
  },{timeoutMs:0});
 }catch(error){
  if(error.code==='LOCK_TIMEOUT')return;
  console.warn(`[runtime-bundle] selected install cleanup deferred: ${/^[a-z][a-z0-9_]{1,100}$/i.test(error.code??'')?error.code:'cleanup_failed'}`);
 }
};
export function defaultNativeRegistrations(origins) {
 return origins.map(origin=>({...origin,legacySpecs:DEVRYAN_MANAGED_PLUGINS.filter(plugin=>nativePluginIDs[plugin.id]?.includes(origin.id))
  .flatMap(plugin=>[plugin.registrationPath,...plugin.legacySpecs,...plugin.legacyRegistrationPaths]),
 }));
}

/** Called by the application entrypoint before importing data owners.
 * Old conversations and journals are not imported. Existing native selections
 * retain their complete state; setup seeding applies only to the first bundle.
 * A selected bundle whose OpenCode version misses the application pin is
 * upgraded from the shipped artifacts first (native-bundle-startup-upgrade.js).
 * The first bundle's base location is the home directory, as in the desktop
 * app (which changes to it at launch), never the launch directory: a launch from
 * inside a repository (a dev server in packages/web) would make that subfolder
 * the base while OpenCode runs git discovery at the work-tree root outside it.
 * Constructor seams are for disposable fixtures, never environment metadata.
 */
export async function provisionDefaultNativeBundle({env=process.env,home=os.homedir(),cwd=home,
 artifactDirectory=executionArtifacts().directory,verifyArtifacts=verifyNativeRuntimeArtifacts,runMigration,credentialProcess,
 defaultConfigRoot=new URL('../../../default-config/',import.meta.url),captureLogicalSetup}={}) {
 recordStartupBundleUpgradeFailure(null);
 if(env.OPENCODE_DB!==undefined&&!path.isAbsolute(env.OPENCODE_DB)||env.OPENCODE_HOST||env.OPENCODE_SKIP_START==='true'||readDevRyanEnv(env,'DEVRYAN_SKIP_OPENCODE_START')==='true'||env.OPENCODE_BINARY
  ||env.DEVRYAN_OPENCODE_GENERATION!==undefined&&env.DEVRYAN_OPENCODE_GENERATION!=='2')throw fail('native_runtime_configuration_unsupported');
 const controlRoot=resolveRuntimeBundleRoot(env,home);
 if(env.DEVRYAN_RUNTIME_BUNDLE_ROOT!==undefined)return controlRoot;
 const dataRoot=resolveDevRyanDataRoot({env,home});
 const sourceRoot=path.join(path.dirname(controlRoot),'fresh-native-source');
 await fs.mkdir(controlRoot,{recursive:true,mode:0o700});
 if(await fs.realpath(controlRoot)!==controlRoot)throw fail('bundle_path_invalid');
 await fs.chmod(controlRoot,0o700);
 const operations=nativeBundleFileOperations();
 const lock=path.join(controlRoot,'bootstrap.lock');
 const provision=async()=>{
  await sweepRemovedNativeSetupSources({controlRoot,sourceRoot});
  if(await exists(path.join(controlRoot,'selection.json'))){
   // A crash inside an artifact rebind leaves documents the binding below refuses.
   await recoverRuntimeBundleRebind({ controlRoot });
   const selected=readRuntimeBundleBinding({DEVRYAN_RUNTIME_BUNDLE_ROOT:controlRoot},{allowHeldInspection:true});
   if(selected.admission==='held'||selected.selection.reconciliationRequired)return controlRoot;
   const stopped=await settleStoppedRuntimeAtStartup({controlRoot,verifyArtifacts});
   // Every verification below refuses an unsettled lease of the selected bundle.
   const leases=await recoverSelectedBundleLeasesAtStartup({controlRoot,verifyArtifacts});
   const tasks=await recoverSelectedBundleTasksAtStartup({controlRoot});
   // The verification would refuse too, without saying what helps.
   if(leases.status==='failed'||tasks.status==='failed'){
    if(stopped.status==='owned')throw fail('bundle_upgrade_owner_active');
    if(stopped.restartRequired)throw fail('bundle_restart_required');
   }
   if(await exists(sourceRoot))await removeNativeSetupSource({controlRoot,sourceRoot,verifySelected:async()=>{
    const store=createRuntimeBundleStore({controlRoot,allowRecoveredInputStartup:true,runMigration:async()=>{throw fail('bundle_migration_generation_invalid');},
     withQuiescedSource:async()=>{throw fail('bundle_quiescence_unverified');},
     verifyArtifacts:async({launch:value,purpose})=>{const verified=await verifyArtifacts({manifestPath:value.artifactManifestPath,manifestSha256:value.artifactManifestSha256,launcher:executionArtifacts(path.dirname(value.artifactManifestPath)).launcher,...purpose?{purpose}:{}});
      if(verified.controller!==value.controllerBinary||verified.writer!==value.writerBinary)throw fail('bundle_artifact_generation_mismatch');}});
    await store.verify({bundleID:selected.descriptor.bundleID,phase:'resume',artifactPurpose:'bundle-source'});
   }});
   // An application update can pin a newer OpenCode than the selected bundle runs.
   await upgradeSelectedNativeBundleAtStartup({controlRoot,env,artifactDirectory,verifyArtifacts,credentialProcess});
   await sweepSelectedLeftovers(controlRoot);
   return controlRoot;
  }
  await sweepStaleDrafts(controlRoot);
  const manifestPath=path.join(artifactDirectory,'native-bundle.json');
  const {bytes:manifestBytes}=await readNativeRuntimeManifest(manifestPath);
  const manifestSha256=hash(manifestBytes),launcher=executionArtifacts(artifactDirectory).launcher;
  await verifyArtifacts({manifestPath,manifestSha256,launcher});
  const artifacts=await timeStartupPhase('bundle_artifact_retention',()=>retainNativeArtifacts({controlRoot,manifestPath,manifestSha256,verifyArtifacts}));
  const retainedManifestPath=artifacts.manifestPath;
  const retainedLauncher=artifacts.launcher;
  const launch={opencodeDatabasePath:path.join(sourceRoot,'empty.db'),webDataDirectory:path.join(sourceRoot,'web-data'),
   webConfigDirectory:path.join(sourceRoot,'web-config'),opencodeConfigDirectory:path.join(sourceRoot,'opencode-config'),global:{home:path.join(sourceRoot,'home')}};
  const directory=await fs.realpath(cwd);
  const reviewedNativeConfigPath=path.join(sourceRoot,'reviewed-native.json'),reviewedPluginManifestPath=path.join(sourceRoot,'reviewed-plugins.json');
  const launchArtifacts={controllerBinary:artifacts.controller,writerBinary:artifacts.writer,artifactManifestPath:retainedManifestPath,
   artifactManifestSha256:manifestSha256,reviewedNativeConfigPath,reviewedPluginManifestPath};
  const input={bundleID:'default-native',generation:2,source:{kind:'legacy',launch},projectMap:[{sourceDirectory:directory,targetDirectory:directory,mode:'identity'}],auxiliary:{kind:'absent'},launchArtifacts};
  const checkpoint=createRuntimeBundleCheckpoint({ownerID:'fresh-source',generation:1,launch,neverStarted:true,
   closeAdmission:async()=>{},getController:()=>null,stopProducers:async()=>{},drainStores:async()=>{},executionHost:{drain:async()=>{}}});
  const importer=runMigration??(request=>runNativeMigrationProcess({binary:artifacts.controller,cwd:sourceRoot,request,
   environment:{PATH:env.PATH,LANG:env.LANG||'en_US.UTF-8',HOME:path.join(request.isolatedRoot,'home'),
    XDG_CONFIG_HOME:path.join(request.isolatedRoot,'config'),XDG_DATA_HOME:path.join(request.isolatedRoot,'data'),
    XDG_STATE_HOME:path.join(request.isolatedRoot,'state'),XDG_CACHE_HOME:path.join(request.isolatedRoot,'cache'),TMPDIR:path.join(request.isolatedRoot,'tmp')},
   beforeSpawn:()=>verifyArtifacts({manifestPath:retainedManifestPath,manifestSha256,launcher:retainedLauncher})}));
  let candidate;
  const store=createRuntimeBundleStore({controlRoot,runMigration:importer,
   verifyArtifacts:async({generation,launch:value})=>{
    if(generation!==2)throw fail('bundle_artifact_generation_mismatch');
    const verified=await verifyArtifacts({manifestPath:value.artifactManifestPath,manifestSha256:value.artifactManifestSha256,launcher:executionArtifacts(path.dirname(value.artifactManifestPath)).launcher});
    if(verified.controller!==value.controllerBinary||verified.writer!==value.writerBinary)throw fail('bundle_artifact_generation_mismatch');
   },withQuiescedSource:(source,action)=>{
   if(source.kind==='legacy')return checkpoint(source,action);
   if(source.bundleID!==candidate?.bundleID)throw fail('bundle_checkpoint_source_mismatch');
   return createRuntimeBundleCheckpoint({ownerID:candidate.bundleID,generation:2,launch:candidate.launch,neverStarted:true,
    closeAdmission:async()=>{},getController:()=>null,stopProducers:async()=>{},drainStores:async()=>{},executionHost:{drain:async()=>{}}})(source,action);
  }});
  // No selection exists here. A stale draft goes first: the abandoned-seed reset
  // below refuses while any bundles/* entry exists.
  await resetStaleDefaultDraft({controlRoot,sourceRoot,inputSha256:sha256(canonicalJSON(input)),verifySealed:()=>store.verify({bundleID:input.bundleID,phase:'prepared'})});
  // A stamped seed that never pinned its marker is reseeded.
  await resetAbandonedNativeSetupSource({controlRoot,sourceRoot});
  await protectNativeSetupSource({controlRoot,sourceRoot});
  for(const directory of [launch.webDataDirectory,launch.webConfigDirectory,launch.opencodeConfigDirectory,launch.global.home])await operations.ensureDirectory(directory);
  // Only this privately created source is eligible for an automatic checkpoint.
  if(!await exists(launch.opencodeDatabasePath))await operations.withSqliteOutput(launch.opencodeDatabasePath,async file=>{
   await operations.writeFresh(file,'');
   const db=resolveSqliteDriver().open(file);
   db.close();
   await fs.chmod(file,0o600);
  });
  await seedNativeSetup({source:{webDataDirectory:dataRoot,webConfigDirectory:resolveDevRyanDataRoot({env:{},home}),
   // OpenCode always loads its global config directory; OPENCODE_CONFIG_DIR is one more layer over it.
   opencodeConfigDirectory:path.resolve(env.XDG_CONFIG_HOME||path.join(home,'.config'),'opencode'),
   opencodeConfigOverlayDirectory:env.OPENCODE_CONFIG_DIR?path.resolve(env.OPENCODE_CONFIG_DIR):undefined,
   opencodeConfigFile:env.OPENCODE_CONFIG?path.resolve(env.OPENCODE_CONFIG):undefined,
   opencodeDataDirectory:path.resolve(env.XDG_DATA_HOME||path.join(home,'.local','share'),'opencode'),home},target:launch,environment:env,captureLogicalSetup});
  if(!await exists(path.join(launch.opencodeConfigDirectory,'opencode.json')))await operations.writeFresh(path.join(launch.opencodeConfigDirectory,'opencode.json'),await fs.readFile(new URL('opencode.json',defaultConfigRoot)));
  if(!await exists(reviewedNativeConfigPath))await operations.writeFresh(reviewedNativeConfigPath,JSON.stringify({schema:1,configuration:{},
   catalogRequirements:{agents:[],models:[],plugins:[],tools:[]},locations:[{directory,readRoots:[directory],protectedRoots:[controlRoot,dataRoot]}]})+'\n');
  if(!await exists(reviewedPluginManifestPath))await operations.writeFresh(reviewedPluginManifestPath,JSON.stringify({schema:1,
   plugins:defaultNativeRegistrations(artifacts.manifest.inputs.reviewedPlugins)})+'\n');
  // This includes copied defaults created by copyFile, before any native spawn.
  await protectNativeSetupSource({controlRoot,sourceRoot});
  candidate=await timeStartupPhase('bundle_candidate_preparation',()=>store.prepare(input));
  await timeStartupPhase('bundle_selection',()=>store.select({bundleID:candidate.bundleID,expectedRevision:0}));
  await removeNativeSetupSource({controlRoot,sourceRoot,verifySelected:async()=>{
   const selected=await store.readSelected();if(selected?.descriptor.bundleID!==candidate.bundleID)throw fail('bundle_selection_revision_conflict');
   await store.verify({bundleID:candidate.bundleID,phase:'resume'});
  }});
  return controlRoot;
 };
 await reclaimReusedLock(lock);
 try{return await withCrossProcessFileLock(lock,provision,{timeoutMs:BOOTSTRAP_LOCK_TIMEOUT_MS});}
 catch(error){
  // A holder pid reused while this launch waited is reclaimed once; a live holder never.
  if(error.code!=='LOCK_TIMEOUT'||!await reclaimReusedLock(lock))throw error;
  return withCrossProcessFileLock(lock,provision,{timeoutMs:BOOTSTRAP_LOCK_TIMEOUT_MS});
 }
}
