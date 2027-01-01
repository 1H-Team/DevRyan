import { afterEach, expect, test, vi } from 'vitest';
import fs from 'node:fs/promises';
import path from 'node:path';
import os from 'node:os';
import {createHash} from 'node:crypto';
import {verifyNativeBootMigration} from './native-boot-migration.js';
import {resolveSqliteDriver} from '../sqlite-driver.js';
import { collectionContinuationDiagnostic, createNativeRuntimeOwner, loadNativeRuntimeBundle, readNativeCapabilitySnapshot } from './native-runtime-owner.js';
import * as nativeArtifacts from './native-artifacts.js';
import { createNativeCursorRecovery } from './native-cursor-recovery.js';
import {createCursorSdkRuntime} from '../../../../../cursor-sdk-runtime/index.js';
import {NativeCommandRefusal} from './native-command-refusal.js';
import {NATIVE_MANAGED_SUBAGENT_JOB_CONTRACT} from './native-managed-job-contract.js';

const transport = vi.hoisted(() => ({ create: vi.fn(), start: vi.fn(), stop: vi.fn() }));
const primaryStepOptions = vi.hoisted(() => []);
vi.mock('./primary-step-owner.js', async importOriginal => {
 const original = await importOriginal();
 return {...original, createNativePrimaryStepOwner: options => {
  primaryStepOptions.push(options);
  return original.createNativePrimaryStepOwner(options);
 }};
});
vi.mock('./native-process.js', () => ({ createNativeControllerProcess: transport.create }));
// Managed-job tests replace only the private grant step; every owner check stays real.
const managedJobGrant = vi.hoisted(() => ({ override: null }));
vi.mock('./native-admission-owner.js', async importOriginal => {
 const original = await importOriginal();
 return {...original, createNativeAdmissionOwner: options => {
  const owner = original.createNativeAdmissionOwner(options);
  return {...owner, withManagedJobOperation: (phase, input, action) => managedJobGrant.override
   ? managedJobGrant.override(phase, input, action) : owner.withManagedJobOperation(phase, input, action)};
 }};
});
vi.mock('../../orchestration/private-host.js', () => ({ createManagedOrchestrationPrivateHost: () => ({ start: transport.start, stop: transport.stop }) }));
afterEach(() => { vi.resetAllMocks(); managedJobGrant.override = null; });

const fixture = async (action, cursorRuntime, configure) => {
  const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(),'devryan-native-owner-')));
  try {
    const opencodeDatabasePath=path.join(root,'native.db');await fs.writeFile(opencodeDatabasePath,'');const db=resolveSqliteDriver().open(opencodeDatabasePath);db.exec(`CREATE TABLE session_v2(id TEXT,directory TEXT,time_archived INTEGER,revert TEXT);CREATE TABLE session_inbox(id TEXT,session_id TEXT,enqueued_seq INTEGER);CREATE TABLE session_message(id TEXT,session_id TEXT,type TEXT,seq INTEGER,data TEXT);CREATE TABLE session_pending(id TEXT);`);db.close();
    const migrationReceiptPath = path.join(root, 'migration.json'); await fs.writeFile(migrationReceiptPath, '{}');
    transport.start.mockResolvedValue({ DEVRYAN_ORCHESTRATION_URL: 'http://127.0.0.1:1', DEVRYAN_ORCHESTRATION_TOKEN: 'private-fixture' });
    transport.stop.mockResolvedValue();
    const drain = vi.fn(async () => {}), settleController = vi.fn(async () => {});
    const runtime = { nativeRetentionHolds: async()=>[], nativeRemovals: vi.fn(async () => []), nativeTransactionHolds: async () => [], nativeShellContinuations: async () => [],
      recoverNativeTransientHolds: vi.fn(async () => 0), nativeExecutionContinuations: async () => [] };
    const ownerOptions = {
      bundle: { controlRoot:root,descriptor: { bundleID: 'fixture', preparedManifestPath: path.join(root, 'prepared.json'), migrationReceiptPath,
        launch: {opencodeDatabasePath, webDataDirectory: root, global: { log: root } } }, artifacts: { manifest: { buildId: 'fixture' } }, configuration: {},
        locations: [{ directory: root }], reviewedPlugins: [], verify: async () => {} },
      primaryRuntime:{setRecoveredInputOwner:vi.fn(),nativeStartupRecords:async()=>[],readRecord:async()=>null},
      getManagedRuntime: () => ({ readNativeJobInputDispositions: async () => [], handleRpc: async ({ method }) => {
        expect(method).toBe('harness_capabilities');
        return undefined;
      } }),
      executionHost: { runtime, drain, settleController }, admission: {withSessionLock:async(_id,action)=>action()}, openCodeClient: { sessions: {} },
      authorization: { captureWebAuthorization: async () => async () => {}, authorizeOperation: async () => {} },
      cursorRuntime,
    };
    await configure?.(ownerOptions, root);
    const owner = createNativeRuntimeOwner(ownerOptions);
    await action({ owner, drain, settleController, runtime, root });
  } finally { await fs.rm(root, { recursive: true, force: true }); }
};

test('collection diagnostics retain bounded codes and session scope without unsafe details',()=>{
 const locations=[{directory:'/project'}],input={directory:'/project',sessionID:'ses_root'};
 for(const code of ['provider_recovery_owner_unavailable','execution_reverted'])
  expect(collectionContinuationDiagnostic({...input,code},locations)).toEqual({type:'lifecycle',event:'native_collection_continuation_failed',directory:'/project',sessionID:'ses_root',payload:{code}});
 for(const code of ['private detail','/private/path','a'.repeat(102),{secret:'private'}])
  expect(collectionContinuationDiagnostic({...input,code,sessionID:'ses_/private'},locations)).toEqual({type:'lifecycle',event:'native_collection_continuation_failed',directory:'/project',payload:{code:'native_collection_continuation_failed'}});
 expect(collectionContinuationDiagnostic({...input,code:'execution_reverted',directory:'/other'},locations)).toBeNull();
});

test('a coherent clone reseal after verification cannot replace the selected prepared hash or spawn a controller', async () => {
 let verified = false, boot, reseal;
 const hash = bytes => createHash('sha256').update(bytes).digest('hex');
 await fixture(async ({owner}) => {
  await expect(owner.start()).rejects.toMatchObject({code:'native_clone_evidence_invalid'});
  expect(verified).toBe(true); expect(transport.create).not.toHaveBeenCalled();
  // The replacement is internally coherent; a newly recomputed trust root
  // would accept it. Only the original selection pin must authorize startup.
  const replacement = {...boot,migrationEvidence:{...boot.migrationEvidence,
   sha256:hash(await fs.readFile(boot.migrationEvidence.path)),clone:{...boot.migrationEvidence.clone,
    preparedManifestSha256:hash(await fs.readFile(boot.migrationEvidence.clone.preparedManifestPath))}}};
  await expect(verifyNativeBootMigration(replacement)).resolves.toMatchObject({bundleID:'foreign-origin'});
  await owner.close();
 },undefined,async (options,root) => {
  const descriptor=options.bundle.descriptor;
  await fs.mkdir(path.join(root,'opencode'));await fs.mkdir(path.join(root,'sources'));
  const databasePath=path.join(root,'opencode/opencode.db');await fs.rename(descriptor.launch.opencodeDatabasePath,databasePath);
  descriptor.launch.opencodeDatabasePath=databasePath;descriptor.sourceBundleID='original-A';
  descriptor.migrationReceiptPath=path.join(root,'sources/migration.json');
  options.bundle.artifacts.manifestSha256='b'.repeat(64);
  const write=async (file,value)=>{const bytes=Buffer.from(JSON.stringify(value));await fs.writeFile(path.join(root,file),bytes);return hash(bytes);};
  reseal=async generation=>{
   const origin={bundleID:generation===1?'original-A':'foreign-origin',databasePath:path.join(root,'not-read-A/opencode/opencode.db')};
   await write('descriptor.json',{schema:1,generation:2,bundleID:descriptor.bundleID,sourceBundleID:descriptor.sourceBundleID,createdAt:generation,
    launch:{opencodeDatabasePath:databasePath,artifactManifestSha256:options.bundle.artifacts.manifestSha256},
    preparedManifestPath:descriptor.preparedManifestPath,migrationReceiptPath:descriptor.migrationReceiptPath});
   await write('sources/clone.json',{schema:1,sourceBundleID:descriptor.sourceBundleID,migrationOrigin:origin,
    sourceCredentialSha256:'c'.repeat(64),sourceDescriptorSha256:'d'.repeat(64),sourcePreparedManifestSha256:'e'.repeat(64),
    compatibility:{protocol:'devryan-v2-clone/1',sourceBundleID:descriptor.sourceBundleID,sourceManifestSha256:'a'.repeat(64),targetManifestSha256:options.bundle.artifacts.manifestSha256}});
   await write('sources/migration.json',{protocol:'devryan-native-migration/1',requestID:'migration-A',...origin,status:'completed',nativeVersion:'2.0.20',marker:'not-needed',
    sourceInventorySha256:await write('sources/migration.json.source.json',{generation}),verificationSha256:await write('sources/migration.json.verification.json',{generation})});
   const files=['descriptor.json','sources/clone.json','sources/migration.json','sources/migration.json.source.json','sources/migration.json.verification.json'];
   const immutableFiles=await Promise.all(files.map(async file=>({path:file,sha256:hash(await fs.readFile(path.join(root,file)))})));
   return write('prepared.json',{schema:1,bundleID:descriptor.bundleID,descriptorSha256:immutableFiles[0].sha256,immutableFiles});
  };
  options.bundle.preparedManifestSha256=await reseal(1);
  boot={bundleID:descriptor.bundleID,databasePath,manifestSha256:options.bundle.artifacts.manifestSha256,
   migrationEvidence:{path:descriptor.migrationReceiptPath,sha256:hash(await fs.readFile(descriptor.migrationReceiptPath)),
    clone:{preparedManifestPath:descriptor.preparedManifestPath,preparedManifestSha256:options.bundle.preparedManifestSha256}}};
  options.bundle.verify=async()=>{await verifyNativeBootMigration(boot);verified=true;};
  options.bundle.refreshLocations=async()=>{expect(verified).toBe(true);await reseal(2);};
 });
});

test('launch verifies once before lifecycle configuration and refuses its failure before controller spawn',async()=>{
 const events=[];
 await fixture(async({owner})=>{
  await expect(owner.start({beforeConfiguration:async()=>{events.push('configuration');throw Error('config refused');}})).rejects.toThrow('config refused');
  expect(events).toEqual(['verified','configuration']);expect(transport.create).not.toHaveBeenCalled();
  await owner.close();
 },undefined,options=>{options.bundle.verify=async()=>{events.push('verified');};});
 events.length=0;
 await fixture(async({owner})=>{
  await expect(owner.start({beforeConfiguration:async()=>{events.push('configuration');}})).rejects.toThrow('verify refused');
  expect(events).toEqual(['verified']);expect(transport.create).not.toHaveBeenCalled();await owner.close();
 },undefined,options=>{options.bundle.verify=async()=>{events.push('verified');throw Error('verify refused');};});
});

test('adaptive capability snapshot uses owner evidence and never exposes preview URL', async () => {
 const scope = { sessionID: 'ses_root', directory: '/project' }, resolvePreview = vi.fn(async () => ({ previewUrl: 'http://127.0.0.1:1234/private' }));
 const input = { scope, artifacts: { manifest: { opencodeVersion: '2.6.6', buildId: 'build-a' } }, reviewedBrowser: {}, browserOperation: () => {},
   getBrowserLeaseRuntime: () => ({ resolvePreview }), primaryRuntime: { readRecord: async () => ({ sessionID: 'ses_root', directory: '/project', anchorID: 'msg_user', agent: 'builder' }) },
   policies: { adaptiveDelegation: true, contextProjection: false, untrusted: 'secret' } };
 expect(await readNativeCapabilitySnapshot({ ...input, policies: {} })).toBeNull();
 const snapshot = await readNativeCapabilitySnapshot(input);
 expect(snapshot).toMatchObject({ runtime: { version: '2.6.6', artifact: 'build-a' }, shell: { defaultDeadlineMs: 240000, maxDeadlineMs: 3600000, sessionScratch: 'session', callScratch: 'call' }, browser: { available: true, previewReady: true }, policies: { adaptiveDelegation: true, contextProjection: false } });
 expect(resolvePreview).toHaveBeenCalledWith({ opencodeSessionID: 'ses_root', messageID: 'msg_user', directory: '/project', agent: 'builder' });
 expect(JSON.stringify(snapshot)).not.toContain('127.0.0.1'); expect(snapshot.policies).not.toHaveProperty('untrusted');
 expect((await readNativeCapabilitySnapshot({ ...input, getBrowserLeaseRuntime: () => ({ resolvePreview: async () => ({ previewUrl: null }) }) })).browser).toEqual({ available: true, previewReady: false });
 expect((await readNativeCapabilitySnapshot({ ...input, getBrowserLeaseRuntime: () => ({ resolvePreview: async () => { throw Error('unknown'); } }) })).browser).toEqual({ available: null, previewReady: null });
 expect((await readNativeCapabilitySnapshot({ ...input, reviewedBrowser: undefined })).browser).toEqual({ available: false, previewReady: false });
});

test.each([false, true])('controller receives authoritative managed tool policies: %s', async enabled => {
  await fixture(async ({ owner }) => {
    let launch, exited = false;
    transport.create.mockImplementation(async options => {
      launch = options;
      return { bound: { catalog: { asserted: true } }, hasExited: () => exited, call: async () => null,
        close: async () => { exited = true; await options.afterExit({}); } };
    });
    await owner.start();
    expect(launch.environment.DEVRYAN_MANAGED_WAIT_ANY).toBe(enabled ? '1' : '0');
    expect(launch.environment.DEVRYAN_TASK_CONTEXT_PROJECTION).toBe(enabled ? '1' : '0');
    expect(launch.environment.DEVRYAN_ADAPTIVE_DELEGATION).toBe(enabled ? '1' : '0');
    await owner.close();
  }, undefined, options => {
    options.environment = { DEVRYAN_MANAGED_WAIT_ANY: enabled ? '0' : '1', DEVRYAN_TASK_CONTEXT_PROJECTION: enabled ? '0' : '1', DEVRYAN_ADAPTIVE_DELEGATION: enabled ? '0' : '1' };
    options.getManagedRuntime = () => ({ readNativeJobInputDispositions: async () => [], handleRpc: async ({ method }) => {
      expect(method).toBe('harness_capabilities');
      return { policies: { waitAny: enabled, contextProjection: enabled, adaptiveDelegation: enabled } };
    } });
  });
});

test('startup passes fresh original Cursor declarations without account discovery or secret fields',async()=>{
 const cursor=createCursorSdkRuntime({storageDir:path.join(os.tmpdir(),'devryan-unused-cursor-declarations'),env:{},ripgrepPath:'/usr/bin/true',nativeWarming:false,
  readAuth:()=>{throw Error('Unexpected credential read');},loadSdk:async()=>{throw Error('Unexpected SDK load');}});
 try{await fixture(async({owner})=>{
  let launch,exited=false;
  const child={bound:{catalog:{asserted:true}},hasExited:()=>exited,call:async()=>null,
   close:async()=>{exited=true;await launch.afterExit({});},killForRecovery:async()=>{}};
  transport.create.mockImplementation(async options=>{launch=options;return child;});
  cursor.getCachedVirtualProvider().models.foreign={id:'foreign'};
  await owner.start();
  expect(launch.boot.cursorCatalog.id).toBe('cursor-acp');
  expect(launch.boot.cursorCatalog.models.find(row=>row.id==='composer-2.5')).toEqual({id:'composer-2.5',variants:[]});
  expect(launch.boot.cursorCatalog.models.some(row=>row.id==='foreign')).toBe(false);
  expect(launch.boot.cursorCatalog.models.every(row=>Object.keys(row).sort().join(',')==='id,variants')).toBe(true);
  await owner.close();
 },cursor);}finally{await cursor.dispose();}
});

test('verified replacement recovers only current and proved source holds before fresh admission', async () => {
  const events = [];
  await fixture(async ({ owner, runtime, root }) => {
    let launch, exited = false;
    transport.create.mockImplementation(async options => {
      launch = options; events.push('bound');
      return { bound: { catalog: { asserted: true } }, hasExited: () => exited,
        call: async input => { events.push(input.action); return null; },
        close: async () => { exited = true; await launch.afterExit({}); }, killForRecovery: async () => {} };
    });
    runtime.recoverNativeTransientHolds.mockImplementation(async input => {
      expect(input.directory).toBe(root); events.push(`recover:${input.ownerID}`); return 0;
    });
    await owner.start();
    // Each owner also releases the session pauses its Cursor recovery placed, before recovery re-examines them.
    expect(events).toEqual(['verified', 'bound', 'open-recovery', 'recover:fixture', 'recover:original-A',
      'recover:fixture-cursor-recovery', 'recover:original-A-cursor-recovery', 'open']);
    await owner.close();
  }, undefined, async options => {
    const descriptor = options.bundle.descriptor;
    descriptor.sourceBundleID = 'original-A'; descriptor.checkpoint = { generation: 2, ownerID: 'original-A' };
    await fs.writeFile(descriptor.preparedManifestPath, '{}');
    options.bundle.preparedManifestSha256 = createHash('sha256').update('{}').digest('hex');
    options.bundle.verify = async () => { events.push('verified'); };
  });
});

test('only the selected artifact exact Stop contract enables the primary handoff disposition', async () => {
 for (const [contracts, expected] of [[undefined,false], [['devryan.foreign-stop/1'],false], [['devryan.primary-step-stop/1'],true]]) {
  primaryStepOptions.length = 0;
  await fixture(async ({owner}) => {
   let launch, exited = false;
   transport.create.mockImplementation(async options => {
    launch = options;
    return {bound:{catalog:{asserted:true}},hasExited:()=>exited,call:async()=>null,
     close:async()=>{exited=true;await launch.afterExit({});},killForRecovery:async()=>{}};
   });
   try {
    await owner.start();
    expect(primaryStepOptions).toHaveLength(1);
    expect(primaryStepOptions[0].allowStopHandoff).toBe(expected);
   } finally {await owner.close();}
  }, undefined, options => {options.bundle.artifacts.manifest.compiledContracts = contracts;});
 }
});

test('bundle controllers always use the selected verified supervisor and preserve only additional denied roots', async () => {
 for (const mode of ['default', 'disabled', 'additional-denials']) {
  let selectedLauncher, deniedReadDirectories;
  await fixture(async ({owner, root}) => {
   let launch, exited = false;
   transport.create.mockImplementation(async options => {
    launch = options;
    return {bound:{catalog:{asserted:true}},hasExited:()=>exited,call:async()=>null,
     close:async()=>{exited=true;await launch.afterExit({});},killForRecovery:async()=>{}};
   });
   try {
    await owner.start();
    expect(launch.supervisor).toEqual({launcher:selectedLauncher,deniedReadDirectories});
    expect(launch.boot.buildId).toBe('fixture');
    expect(launch.boot.databasePath).toBe(path.join(root,'native.db'));
   } finally {await owner.close();}
  }, undefined, (options, root) => {
   selectedLauncher = path.join(root,'selected-artifact','DevRyan-execution-darwin-arm64');
   options.bundle.artifacts.launcher = selectedLauncher;
   deniedReadDirectories = mode === 'additional-denials' ? [path.join(root,'private-control')] : [];
   if (mode === 'disabled') options.supervisedController = false;
   if (mode === 'additional-denials') options.supervisedController = {
    launcher:path.join(root,'foreign-launcher'),deniedReadDirectories,
   };
  });
 }
});

test('concurrent close finishes private cleanup after a settled startup rejection', () => fixture(async ({ owner, drain }) => {
  let entered, release, exited = false, launch;
  const spawning = new Promise(resolve => { entered = resolve; });
  const blocked = new Promise(resolve => { release = resolve; });
  const child = { bound: { catalog: { asserted: false } }, hasExited: () => exited,
    close: async () => { exited = true; await launch.afterExit({}); }, killForRecovery: async () => {} };
  transport.create.mockImplementation(async options => { launch = options; entered(); await blocked; return child; });
  const started = expect(owner.start()).rejects.toMatchObject({ code: 'native_catalog_mismatch' });
  await spawning;
  const closed = expect(owner.close()).rejects.toMatchObject({ code: 'native_catalog_mismatch' });
  release(); await Promise.all([started, closed]);
  expect(drain).toHaveBeenCalledTimes(1); expect(transport.stop).toHaveBeenCalledTimes(1);
  await owner.close(); expect(transport.stop).toHaveBeenCalledTimes(1);
}));

test('catalog refusal retains exact unsupported Cursor effort without opening readiness',()=>fixture(async({owner})=>{
 let launch,exited=false;
 const models=[{providerID:'cursor-acp',id:'composer-2.5',variant:'unsupported'}];
 const child={bound:{catalog:{asserted:false,missing:{models}}},hasExited:()=>exited,
  close:async()=>{exited=true;await launch.afterExit({});},killForRecovery:async()=>{}};
 transport.create.mockImplementation(async options=>{launch=options;return child;});
 await expect(owner.start()).rejects.toMatchObject({code:'native_catalog_mismatch',missingCatalog:{models}});
 expect(owner.isReady()).toBe(false);expect(exited).toBe(true);await owner.close();
}));

test('unconfirmed boot keeps private authority alive until actual exit recovery permits close', () => fixture(async ({ owner, drain }) => {
  let launch;
  const failure = Object.assign(new Error('Unconfirmed exit'), { nativeProcessUnsettled: true });
  transport.create.mockImplementation(async options => { launch = options; throw failure; });
  await expect(owner.start()).rejects.toBe(failure);
  await expect(owner.close()).rejects.toBe(failure);
  expect(transport.stop).not.toHaveBeenCalled(); expect(drain).not.toHaveBeenCalled();
  await launch.afterExit({});
  await owner.close();
  expect(drain).toHaveBeenCalledTimes(1); expect(transport.stop).toHaveBeenCalledTimes(1);
}));

test('native startup journals failure before binding and excludes arbitrary error payloads', async () => {
 for (const code of ['native_catalog_read_failed_model_http_500_model_normalize_failed', 'private secret config']) {
  const records=[];
  await fixture(async({owner})=>{
   transport.create.mockRejectedValue(Object.assign(new Error(code),{secret:'private credential'}));
   await expect(owner.start()).rejects.toThrow(code);
   const events=records.filter(row=>row.event==='native_startup');
   expect(events.map(row=>row.payload.phase)).toEqual(['starting','failed']);
   expect(events[1].payload).toMatchObject({stage:'controller',bundleID:'fixture',buildId:'fixture',code:code.startsWith('native_catalog_')?code:'native_startup_failed'});
   expect(events[1].payload.controllerInstanceID).toMatch(/^[a-f0-9-]{36}$/);
   expect(events[1].payload.durationMs).toBeGreaterThanOrEqual(0);
   expect(JSON.stringify(records)).not.toContain('private');
   await owner.close();
  },undefined,options=>{options.recordDiagnostic=entry=>records.push(entry);});
 }
});

test('native startup records bound, ready and physical exit before fallible cleanup', async()=>{
 const records=[];
 await fixture(async({owner,settleController})=>{
  let launch,exited=false;
  transport.create.mockImplementation(async options=>{
   launch=options;return {bound:{catalog:{asserted:true}},hasExited:()=>exited,call:async()=>null,
    close:async()=>{exited=true;await launch.afterExit({pid:123,code:0,signal:null,expected:true,startedAt:Date.now()});},killForRecovery:async()=>{}};
  });
  await owner.start();
  expect(records.filter(row=>row.event==='native_startup').map(row=>row.payload.phase)).toEqual(['starting','bound','ready']);
  settleController.mockRejectedValueOnce(new Error('private cleanup details'));
  await expect(owner.close()).rejects.toThrow('private cleanup details');
  const exit=records.find(row=>row.event==='opencode_process_exit');
  expect(exit.payload).toMatchObject({pid:123,code:0,signal:null,expected:true,bundleID:'fixture',buildId:'fixture'});
  expect(JSON.stringify(records)).not.toContain('private');
 },undefined,options=>{options.recordDiagnostic=entry=>records.push(entry);});
});

test('catalog startup failure is recorded once before cleanup can replace its exception',async()=>{
 const records=[];
 await fixture(async({owner})=>{
  let exited=false;
  transport.create.mockResolvedValue({bound:{catalog:{asserted:false}},hasExited:()=>exited,
   close:async()=>{exited=true;throw new Error('private cleanup failure');},killForRecovery:async()=>{}});
  await expect(owner.start()).rejects.toThrow('private cleanup failure');
  const failures=records.filter(row=>row.event==='native_startup'&&row.payload.phase==='failed');
  expect(failures).toHaveLength(1);expect(failures[0].payload.code).toBe('native_catalog_mismatch');
  expect(JSON.stringify(records)).not.toContain('private');
  await owner.close();
 },undefined,options=>{options.recordDiagnostic=entry=>records.push(entry);});
});

test('startup keeps readiness and web grants closed through durable removal recovery', () => fixture(async ({ owner, runtime, root }) => {
  let entered, release, launch, exited = false;
  const observed = new Promise(resolve => { entered = resolve; });
  const barrier = new Promise(resolve => { release = resolve; });
  // The first read abandons uncommitted automatic retention before opening.
  // Keep this barrier at the original committed-removal recovery phase.
  runtime.nativeRemovals.mockResolvedValueOnce([]).mockImplementation(async () => { entered(); await barrier; return []; });
  const commands = [];
  const child = { bound: { catalog: { asserted: true } }, hasExited: () => exited,
    call: async input => { commands.push(input.action); },
    close: async () => { exited = true; await launch.afterExit({}); }, killForRecovery: async () => {} };
  transport.create.mockImplementation(async options => { launch = options; return child; });
  const starting = owner.start();
  await observed;
  try {
    expect(owner.isReady()).toBe(false);
    expect(owner.isExecutionReady()).toBe(true);
    expect(commands).toEqual(['open-recovery']);
    const spec = { operation: 'sessions.create', method: 'POST', path: '/api/session', directory: root, body: { location: { directory: root } } };
    await expect(owner.nativeOwner.withWebOperation(spec, async () => true)).rejects.toMatchObject({ code: 'native_runtime_not_ready' });
    release(); await starting;
    expect(commands).toEqual(['open-recovery', 'open']);
    expect(owner.isReady()).toBe(true);
    await expect(owner.nativeOwner.withWebOperation(spec, async () => true)).resolves.toBe(true);
  } finally { release(); await starting; await owner.close(); }
  expect(owner.isReady()).toBe(false);
  expect(owner.isExecutionReady()).toBe(false);
}));

test('startup cannot open past an unresolved durable Cursor process intent', () => fixture(async ({ owner, runtime, root }) => {
  runtime.leaseForCall = async () => null;
  runtime.executionOutcomes = async () => [{ outcome: 'uncertain' }];
  const directory = path.join(root, 'harness', 'native-cursor');
  const recovery = createNativeCursorRecovery({ directory, ownerID: 'fixture', runtime });
  const scope = { controllerInstanceID: 'old-fixture', directory: root, sessionID: 'ses_cursor',
    userMessageID: 'msg_user', assistantMessageID: 'msg_cursor', agent: 'build', modelID: 'composer' };
  await recovery.stage({ scope, revision: 0 }); await recovery.starting(scope);
  let launch, exited = false; const commands = [];
  const child = { bound: { catalog: { asserted: true } }, hasExited: () => exited,
    call: async input => { commands.push(input.action); },
    close: async () => { exited = true; await launch.afterExit({}); }, killForRecovery: async () => {} };
  transport.create.mockImplementation(async options => { launch = options; return child; });
  await expect(owner.start()).rejects.toMatchObject({ code: 'native_cursor_recovery_termination_unconfirmed' });
  expect(commands).toEqual(['open-recovery']); expect(owner.isReady()).toBe(false);
  expect((await fs.readdir(directory)).filter(name => name.endsWith('.json'))).toHaveLength(1);
  await owner.close();
}));

test('replacement settles the old controller without terminal host drain; final close stays terminal', () => fixture(async ({ owner, drain, settleController }) => {
  const children = [];
  transport.create.mockImplementation(async launch => {
    let exited = false;
    const child = { instanceID: launch.boot.instanceID, bound: { catalog: { asserted: true } }, hasExited: () => exited,
      call: async () => null,
      close: async () => { if (!exited) { exited = true; await launch.afterExit({}); } },
      killForRecovery: async () => {} };
    children.push(child); return child;
  });
  const first = await owner.start();
  await first.close();
  expect(settleController).toHaveBeenCalledTimes(1); expect(drain).not.toHaveBeenCalled();
  const second = await owner.start(); expect(second).not.toBe(first);
  expect(owner.isReady()).toBe(true); expect(children).toHaveLength(2);
  await owner.close();
  expect(settleController).toHaveBeenCalledTimes(2); expect(drain).toHaveBeenCalledTimes(1);
  expect(owner.isReady()).toBe(false); await owner.close(); expect(drain).toHaveBeenCalledTimes(1);
}));

test('context capture seals same-page native turn anchor and active genuine parts across awaits',async()=>{
 let raw,directory,revoked=false;
 await fixture(async({owner,root})=>{
  directory=root;let launch,exited=false;
  transport.create.mockImplementation(async options=>{launch=options;return {bound:{catalog:{asserted:true}},hasExited:()=>exited,call:async()=>null,
   close:async()=>{exited=true;await launch.afterExit({});},killForRecovery:async()=>{}};});
  await owner.start();vi.spyOn(owner.nativeOwner,'captureSessionHookAuthorization').mockResolvedValue(async()=>{if(revoked)throw Error('original_grant_revoked');});
  const user={id:'msg_actual',type:'user',text:'accepted',files:[{mime:'image/png',data:'eA==',name:'image.png'}],time:{created:1}};
  const shell={id:'msg_shell',type:'synthetic',text:'original completed shell',metadata:{source:'shell',jobID:'job_owned'},time:{created:2}};
  raw=[shell,user];const scope={sessionID:'ses_context',directory:root,messageID:shell.id,messageIDs:[user.id,shell.id],permit:{token:'private'}};
  try{
   const captured=await owner.captureContextAssets(scope);
   expect(captured.anchor).toMatchObject({id:shell.id,type:'synthetic'});expect(captured.messages.map(row=>row.info.id)).toEqual([user.id]);await captured.recheck();
   raw=[{...shell,text:'changed same-ID shell body'},user];await expect(captured.recheck()).rejects.toMatchObject({code:'native_context_message_changed'});
   raw=[shell,user];const parts=await owner.captureContextAssets(scope);raw=[shell,{...user,files:[{...user.files[0],data:'eQ=='}]}];
   await expect(parts.recheck()).rejects.toMatchObject({code:'native_context_message_changed'});
   raw=[{...user,id:'msg_new'},shell,user];await expect(owner.captureContextAssets(scope)).rejects.toMatchObject({code:'native_context_message_stale'});
   const summary={id:'msg_summary',type:'compaction',status:'completed',reason:'auto',summary:'Actual text summary',recent:'',time:{created:3}};
   raw=[summary,shell,user];const summaryScope={...scope,messageID:summary.id,messageIDs:[summary.id]};const empty=await owner.captureContextAssets(summaryScope);
   expect(empty.messages).toEqual([]);expect(empty.anchor).toMatchObject({id:summary.id,type:'compaction'});await empty.recheck();
   raw=[{...summary,summary:'changed same-ID summary'},shell,user];await expect(empty.recheck()).rejects.toMatchObject({code:'native_context_message_changed'});
   raw=[summary,shell,user];revoked=true;await expect(owner.captureContextAssets(summaryScope)).rejects.toThrow('original_grant_revoked');revoked=false;
  }finally{await owner.close();}
 },undefined,(options,root)=>{
  options.withCredentialMutationQueue=async action=>action();
  options.bundle.reviewedPlugins=[{id:'devryan.slim',manifestDigest:'a'.repeat(64),capabilities:['read','write','process','network','control']}];
  options.bundle.descriptor.launch.global={log:root,state:root,cache:root,tmp:root};
  options.bundle.resolveConfiguration=async()=>({locations:[{directory:root,configuration:{},compatibility:{slim:{mergedConfig:{image_routing:'auto'}}}}]});
  options.openCodeClient.sessions.get=async()=>({id:'ses_context',directory:root});
  options.clientDependencies={getRuntime:()=>({generation:2,baseUrl:'http://127.0.0.1:1'}),fetchImpl:async url=>Response.json(new URL(url).pathname.endsWith('/message')?{data:raw}:{data:{id:'ses_context',location:{directory},agent:'build',model:{providerID:'fixture',model:'fixture'}}})};
 });
});

test('checkpoint startup binds the real controller without opening recovery or execution admission',()=>fixture(async({owner,runtime,drain})=>{
 let launch,exited=false;const commands=[];
 const child={bound:{catalog:{asserted:true}},hasExited:()=>exited,call:async input=>{commands.push(input.action);},
  close:async()=>{exited=true;await launch.afterExit({});},killForRecovery:async()=>{}};
 transport.create.mockImplementation(async options=>{launch=options;return child;});
 expect(()=>owner.checkpointController()).toThrow('bundle_checkpoint_controller_unknown');
 await expect(owner.assertCheckpointAdmissionClosed()).rejects.toMatchObject({code:'bundle_checkpoint_admission_open'});
 await owner.start({admission:'checkpoint'});
 expect(owner.checkpointController()).toBe(child);expect(commands).toEqual([]);expect(owner.isReady()).toBe(false);expect(owner.isExecutionReady()).toBe(false);
 expect(runtime.nativeRemovals).not.toHaveBeenCalled();
 await owner.assertCheckpointAdmissionClosed();await owner.closeAdmissionForCheckpoint();expect(commands).toEqual(['close-startup']);
 await expect(owner.start()).rejects.toMatchObject({code:'native_checkpoint_admission_held'});
 await owner.drainCredentialOwners();await owner.close();expect(exited).toBe(true);expect(drain).toHaveBeenCalledTimes(1);
 await owner.assertCheckpointAdmissionClosed();
}));

test('checkpoint close races an ordinary startup without publishing admission',()=>fixture(async({owner})=>{
 let launch,exited=false,release,entered;const began=new Promise(resolve=>{entered=resolve;});const blocked=new Promise(resolve=>{release=resolve;});const commands=[];
 const child={bound:{catalog:{asserted:true}},hasExited:()=>exited,call:async input=>{commands.push(input.action);},
  close:async()=>{exited=true;await launch.afterExit({});},killForRecovery:async()=>{}};
 transport.create.mockImplementation(async options=>{launch=options;entered();await blocked;return child;});
 const started=owner.start();await began;const closed=owner.closeAdmissionForCheckpoint();release();await Promise.all([started,closed]);
 expect(commands).toEqual(['close-startup']);expect(owner.isReady()).toBe(false);await owner.assertCheckpointAdmissionClosed();await owner.close();
}));

test('core startup exposes no Meridian Claude inspection or enrollment and reads recorded Claude Code usage',()=>fixture(async({owner,root})=>{
 let launch,exited=false;const commands=[];
 const child={bound:{catalog:{asserted:true}},hasExited:()=>exited,call:async input=>{commands.push(input.action);},close:async()=>{exited=true;await launch.afterExit({});}};
 transport.create.mockImplementation(async options=>{launch=options;return child;});
 expect(owner).not.toHaveProperty('inspectClaude');expect(owner).not.toHaveProperty('getClaudeEnrollmentOwner');
 expect(owner.readClaudeAgentUsage()).toBeUndefined();
 // Usage Claude Code reported in an earlier run is read back before the claude-agent host starts.
 const usageFile=path.join(root,'runtime','claude-agent-usage.json');await fs.mkdir(path.dirname(usageFile),{recursive:true});
 await fs.writeFile(usageFile,JSON.stringify({version:1,windows:{five_hour:{utilization:0.5,resetsAt:1790000000}},updatedAt:1}));
 expect(owner.readClaudeAgentUsage()).toMatchObject({version:1,windows:{five_hour:{utilization:0.5}}});
 await fs.writeFile(usageFile,JSON.stringify({version:2,windows:{}}));expect(owner.readClaudeAgentUsage()).toBeUndefined();
 await owner.start();expect(owner.isReady()).toBe(true);expect(commands).toContain('open');
 await owner.close();
}));

test('normal close retains the physical controller until the credential queue has drained',()=>{
 let release,entered;const blocked=new Promise(resolve=>{release=resolve;}),draining=new Promise(resolve=>{entered=resolve;});const order=[];
 return fixture(async({owner})=>{
  let launch,exited=false;
  const child={bound:{catalog:{asserted:true}},hasExited:()=>exited,call:async()=>{},close:async()=>{order.push('controller-exit');exited=true;await launch.afterExit({});}};
  transport.create.mockImplementation(async options=>{launch=options;return child;});
  await owner.start();const closing=owner.close();await draining;expect(exited).toBe(false);release();await closing;
  expect(order).toEqual(['queue-drained','controller-exit']);
 },undefined,options=>{options.withCredentialMutationQueue=async action=>{entered();await blocked;await action();order.push('queue-drained');};});
});

const loaderBinding=()=>({admission:'pending',selection:{transition:'activate'},descriptor:{bundleID:'selected',generation:2,
  // A relative manifest path makes the artifact check refuse immediately after the bundle gate.
  launch:{artifactManifestPath:'relative-manifest.json',artifactManifestSha256:'0'.repeat(64)}}});

test('fresh verified artifacts are reused only for the exact selected launch and supervisor',async()=>{
 const root=await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(),'devryan-native-loader-')));
 const verifyArtifacts=vi.spyOn(nativeArtifacts,'verifyNativeRuntimeArtifacts').mockRejectedValue(Error('unexpected artifact rescan'));
 try{
  const launch={artifactManifestPath:path.join(root,'native-bundle.json'),artifactManifestSha256:'a'.repeat(64),controllerBinary:path.join(root,'controller'),writerBinary:path.join(root,'writer'),
   reviewedNativeConfigPath:path.join(root,'reviewed-native.json'),reviewedPluginManifestPath:path.join(root,'reviewed-plugins.json'),opencodeConfigDirectory:(await import('../shared.js')).OPENCODE_CONFIG_DIR,global:{tmp:root,home:root}};
  await fs.writeFile(launch.reviewedNativeConfigPath,JSON.stringify({schema:1,configuration:{},catalogRequirements:{agents:[],plugins:[],tools:[],models:[]},locations:[{directory:root}]}));
  await fs.writeFile(launch.reviewedPluginManifestPath,JSON.stringify({schema:1,plugins:[]}));
  const descriptor={bundleID:'selected',generation:2,launch,projectMap:[{targetDirectory:root}]};
  const artifacts={manifestPath:launch.artifactManifestPath,manifestSha256:launch.artifactManifestSha256,controller:launch.controllerBinary,writer:launch.writerBinary,launcher:path.join(root,'supervisor'),manifest:{inputs:{reviewedPlugins:[]}}};
  const verified={descriptor,phase:'resume',integrity:'verified',admission:'held',artifacts};
  const binding={controlRoot:root,admission:'pending',descriptor,selection:{preparedManifestSha256:'b'.repeat(64)}};
  const loaded=await loadNativeRuntimeBundle({binding,launcher:artifacts.launcher,verified});
  expect(loaded.artifacts).toBe(artifacts);expect(verifyArtifacts).not.toHaveBeenCalled();
  // The boot configuration is written for the runtime in that manifest, not for the version this app ships.
  await fs.mkdir(launch.opencodeConfigDirectory,{recursive:true});
  for(const [opencodeVersion,compaction] of [['2.2.6',undefined],['2.6.1',{background:false}]]){
   const retained=await loadNativeRuntimeBundle({binding,launcher:artifacts.launcher,verified:{...verified,artifacts:{...artifacts,manifest:{...artifacts.manifest,opencodeVersion}}}});
   expect((await retained.resolveConfiguration(1)).locations[0].configuration.compaction).toEqual(compaction);
  }
  await expect(loaded.resolveConfiguration(1)).rejects.toMatchObject({code:'native_opencode_version_unknown'});
  for(const mutation of [{manifestPath:path.join(root,'other.json')},{manifestSha256:'c'.repeat(64)},{launcher:path.join(root,'other-supervisor')},{controller:path.join(root,'other-controller')},{writer:path.join(root,'other-writer')}]){
   await expect(loadNativeRuntimeBundle({binding,launcher:artifacts.launcher,verified:{...verified,artifacts:{...artifacts,...mutation}}})).rejects.toMatchObject({code:'native_runtime_artifacts_unverified'});
  }
 }finally{verifyArtifacts.mockRestore();await fs.rm(root,{recursive:true,force:true});}
});

test('boot hands its fresh verification to the loader instead of rescanning the bundle',async()=>{
  const verify=vi.fn(async()=>{throw new Error('unexpected second verification');});
  await expect(loadNativeRuntimeBundle({binding:loaderBinding(),launcher:'/launcher',verify,
    verified:{descriptor:{bundleID:'selected'},phase:'resume',integrity:'verified',admission:'held'}}))
    .rejects.toMatchObject({code:'native_runtime_artifacts_unverified'});
  expect(verify).not.toHaveBeenCalled();
});

test('the loader verifies itself without a hand-off and fails closed on a mismatched one',async()=>{
  const verify=vi.fn(async()=>({descriptor:{bundleID:'selected'},phase:'resume',integrity:'verified',admission:'held'}));
  await expect(loadNativeRuntimeBundle({binding:loaderBinding(),launcher:'/launcher',verify}))
    .rejects.toMatchObject({code:'native_runtime_artifacts_unverified'});
  expect(verify).toHaveBeenCalledTimes(1);
  verify.mockClear();
  for(const verified of [null,{descriptor:{bundleID:'other'},phase:'resume',integrity:'verified'},
    {descriptor:{bundleID:'selected'},phase:'prepared',integrity:'verified'},{descriptor:{bundleID:'selected'},phase:'resume'}]){
    await expect(loadNativeRuntimeBundle({binding:loaderBinding(),launcher:'/launcher',verify,verified}))
      .rejects.toMatchObject({code:'runtime_bundle_recomposition_required'});
  }
  await expect(loadNativeRuntimeBundle({binding:{...loaderBinding(),admission:'held'},launcher:'/launcher',verify,
    verified:{descriptor:{bundleID:'selected'},phase:'resume',integrity:'verified'}})).rejects.toMatchObject({code:'runtime_bundle_reconciliation_required'});
  expect(verify).not.toHaveBeenCalled();
});

test('verified inherited removal recovery runs before fresh admission opens',async()=>{
 const events=[];
 await fixture(async({owner,runtime,root})=>{
  let launch,exited=false;
  transport.create.mockImplementation(async options=>{launch=options;return {bound:{catalog:{asserted:true}},hasExited:()=>exited,
   call:async input=>{events.push(input.action);return null;},close:async()=>{exited=true;await launch.afterExit({});}};});
  runtime.recoverNativeRemovalOwnership=vi.fn(async input=>{
   expect(input).toEqual({directory:root,ownerID:'fixture',checkpointID:'settled-source',sourceOID:'a'.repeat(40)});
   events.push('inherit');return 2;
  });
  await owner.start();
  expect(events.indexOf('inherit')).toBeGreaterThan(events.indexOf('open-recovery'));
  expect(events.indexOf('inherit')).toBeLessThan(events.indexOf('open'));
  await owner.close();
 },undefined,async(options,root)=>{
  options.bundle.verify=async()=>({removalInheritance:{checkpointID:'settled-source',refs:[{directory:root,ref:'refs/devryan/state',oid:'a'.repeat(40)}]}});
 });
});

test('stopped-controller task recovery reuses exact drained epoch before verification and survives a failed save', async () => {
 const events=[];let refuse=true,stoppedProof;
 await fixture(async({owner,settleController})=>{
  settleController.mockImplementation(async()=>{events.push('drained');});
  transport.create.mockImplementation(async launch=>{
   let exited=false;return {bound:{catalog:{asserted:true}},hasExited:()=>exited,call:async()=>null,
    close:async()=>{exited=true;await launch.afterExit({});},killForRecovery:async()=>{}};
  });
  const first=await owner.start();events.length=0;await first.close();
  await expect(owner.start()).rejects.toThrow('save refused');
  expect(events).toEqual(['drained','tasks']);expect(transport.create).toHaveBeenCalledTimes(1);
  refuse=false;await owner.start();expect(events).toEqual(['drained','tasks','tasks','verify']);
  await expect(stoppedProof()).rejects.toMatchObject({code:'native_controller_settlement_unconfirmed'});
  await owner.close();
 },undefined,options=>{
  options.bundle.verify=async()=>{events.push('verify');};
  options.recoverStoppedManagedTasks=async assertStopped=>{stoppedProof=assertStopped;await assertStopped();events.push('tasks');if(refuse)throw Error('save refused');};
 });
});

const jobPermit={token:'a'.repeat(64),sessionID:'ses_child',revision:0};
const jobInput=index=>({taskId:'dvr_task_job',leaseToken:'lease_one',rootSessionId:'ses_root',directory:'/fixture',sessionID:'ses_child',
 providerId:'fixture',modelId:'saved',agent:'fixer',variant:null,messageID:`msg_input_${index}`,jobID:`dvr_job_${index}`,notificationID:`msg_notice_${index}`});
const jobReply=input=>({jobID:input.jobID,messageID:input.messageID,notificationID:input.notificationID,status:'running'});
const busy=()=>new NativeCommandRefusal('native_process_busy',503,'not-dispatched');
const capacity=()=>new NativeCommandRefusal('native_command_capacity',503,'reply');
const managedJobFixture=(action,configure)=>fixture(async context=>{
 managedJobGrant.override=async(_phase,_input,run)=>run(jobPermit);
 let launch,exited=false;const state={managed:null,exited:()=>exited,exit:()=>{exited=true;}};
 const child={instanceID:'ctl_one',bound:{catalog:{asserted:true}},hasExited:()=>exited,
  call:async input=>input.action==='managed-job-owned'?state.managed(input):null,
  close:async()=>{exited=true;await launch.afterExit({});},killForRecovery:async()=>{}};
 transport.create.mockImplementation(async options=>{launch=options;return child;});
 await action({...context,state,child});
},undefined,async(options,root)=>{options.bundle.artifacts.manifest.compiledContracts=[NATIVE_MANAGED_SUBAGENT_JOB_CONTRACT];await configure?.(options,root);});

test('64 concurrent prepares through a full 32-command window are all admitted without cleanup',()=>managedJobFixture(async({owner,state})=>{
 await owner.start();expect(owner.nativeManagedJobs.readiness()).toBe('ready');
 let inFlight=0,peak=0,refused=0;const ran=[];
 state.managed=async input=>{
  if(inFlight>=32){refused++;throw refused%2?busy():capacity();}
  inFlight++;peak=Math.max(peak,inFlight);await new Promise(resolve=>setTimeout(resolve,5));inFlight--;ran.push(input.phase);return jobReply(input.input);
 };
 const results=await Promise.all(Array.from({length:64},(_,index)=>owner.nativeManagedJobs.prepare(jobInput(index),{deadlineAt:Date.now()+30_000})));
 expect(results.map(result=>result.jobID)).toEqual(Array.from({length:64},(_,index)=>`dvr_job_${index}`));
 expect(refused).toBeGreaterThan(0);expect(peak).toBe(32);expect(ran).toEqual(Array(64).fill('prepare'));
 await owner.close();
}));

test('Stop during a count wait leaves no dispatched command',()=>managedJobFixture(async({owner,state})=>{
 await owner.start();let refusals=0;
 state.managed=async()=>{refusals++;throw busy();};
 const stop=new AbortController();
 const prepared=owner.nativeManagedJobs.prepare(jobInput(0),{signal:stop.signal,deadlineAt:Date.now()+30_000});
 await vi.waitFor(()=>expect(refusals).toBeGreaterThan(1));stop.abort(new Error('Managed task cancelled'));
 await expect(prepared).rejects.toThrow('Managed task cancelled');
 const seen=refusals;await new Promise(resolve=>setTimeout(resolve,100));expect(refusals).toBe(seen);
 await owner.close();
}));

test('a count retry stops at a controller change and proves the command never ran there',()=>managedJobFixture(async({owner,state})=>{
 await owner.start();let calls=0;
 state.managed=async()=>{calls++;state.exit();throw busy();};
 const error=await owner.nativeManagedJobs.prepare(jobInput(0),{deadlineAt:Date.now()+30_000}).catch(cause=>cause);
 expect(error).toBeInstanceOf(NativeCommandRefusal);expect(error).toMatchObject({code:'native_managed_job_controller_changed',settlement:'not-dispatched'});
 expect(calls).toBe(1);
}));

test('cleanup, task cancellation and acknowledgement retry count refusals instead of failing',()=>managedJobFixture(async({owner,state})=>{
 await owner.start();const attempts=new Map();
 state.managed=async input=>{
  const seen=(attempts.get(input.phase)??0)+1;attempts.set(input.phase,seen);
  if(seen<3)throw seen===1?capacity():busy();
  return input.phase==='cancelTask'?{aborted:true}:jobReply(input.input);
 };
 const {jobID:_jobID,notificationID:_notificationID,messageID:_messageID,...task}=jobInput(0);
 await expect(owner.nativeManagedJobs.cancelSegment(jobInput(0))).resolves.toMatchObject({jobID:'dvr_job_0'});
 await expect(owner.nativeManagedJobs.cancelTask({...task,segments:[{jobID:'dvr_job_0',notificationID:'msg_notice_0',messageID:'msg_input_0'}]})).resolves.toEqual({aborted:true});
 await expect(owner.nativeManagedJobs.acknowledge({...jobInput(0),envelopeID:'env_one'})).resolves.toMatchObject({jobID:'dvr_job_0'});
 expect(Object.fromEntries(attempts)).toEqual({cancelSegment:3,cancelTask:3,acknowledge:3});
 // An ordinary reply refusal ran and is never retried.
 state.managed=async()=>{throw new NativeCommandRefusal('native_managed_job_unsettled',409,'reply');};
 await expect(owner.nativeManagedJobs.acknowledge({...jobInput(1),envelopeID:'env_two'})).rejects.toMatchObject({code:'native_managed_job_unsettled'});
 await owner.close();
}));

test('a permit-count refusal before the command action is retried; one after it is not',()=>managedJobFixture(async({owner,state})=>{
 await owner.start();let grants=0,calls=0;
 managedJobGrant.override=async(_phase,_input,run)=>{
  if(++grants===1)throw Object.assign(new Error('native_permit_capacity'),{code:'native_permit_capacity',status:503});
  return run(jobPermit);
 };
 state.managed=async input=>{calls++;return jobReply(input.input);};
 await expect(owner.nativeManagedJobs.activate(jobInput(0),{deadlineAt:Date.now()+30_000})).resolves.toMatchObject({status:'running'});
 expect(grants).toBe(2);expect(calls).toBe(1);
 managedJobGrant.override=async(_phase,_input,run)=>{await run(jobPermit);throw Object.assign(new Error('native_permit_capacity'),{code:'native_permit_capacity',status:503});};
 await expect(owner.nativeManagedJobs.activate(jobInput(0),{deadlineAt:Date.now()+30_000})).rejects.toMatchObject({code:'native_permit_capacity'});
 expect(calls).toBe(2);
 await owner.close();
}));

test('managed-job commands wait for a starting controller; a timed-out wait is journaled as backend fallback',()=>{
 const diagnostics=[];
 return managedJobFixture(async({owner,state})=>{
  let release;const blocked=new Promise(resolve=>{release=resolve;});const create=transport.create.getMockImplementation();
  transport.create.mockImplementation(async options=>{await blocked;return create(options);});
  const started=owner.start();
  expect(owner.nativeManagedJobs.readiness()).toBe('pending');
  await expect(owner.nativeManagedJobs.awaitReady({timeoutMs:20,fallback:{rootSessionId:'ses_root',directory:'/fixture'}})).resolves.toBe('timeout');
  expect(diagnostics).toEqual([expect.objectContaining({type:'lifecycle',event:'managed_backend_fallback',sessionID:'ses_root',directory:'/fixture',
   payload:expect.objectContaining({reason:'controller_not_ready',backend:'legacy-session',phase:'closed',waitedMs:expect.any(Number)})})]);
  state.managed=async input=>jobReply(input.input);
  const acknowledged=owner.nativeManagedJobs.acknowledge({...jobInput(0),envelopeID:'env_one'});
  await new Promise(resolve=>setTimeout(resolve,30));release();await started;
  await expect(acknowledged).resolves.toMatchObject({jobID:'dvr_job_0'});
  expect(await owner.nativeManagedJobs.awaitReady({timeoutMs:0})).toBe('ready');
  await owner.close();
  expect(owner.nativeManagedJobs.readiness()).toBe('unsupported');
  await expect(owner.nativeManagedJobs.acknowledge({...jobInput(0),envelopeID:'env_one'})).rejects.toMatchObject({code:'native_managed_job_capability_unavailable'});
 },options=>{options.recordDiagnostic=entry=>{if(entry.event==='managed_backend_fallback')diagnostics.push(entry);};});
});

test('a ready controller without the managed-job contract is unsupported, never a wait',()=>fixture(async({owner})=>{
 let launch,exited=false;
 transport.create.mockImplementation(async options=>{launch=options;return {bound:{catalog:{asserted:true}},hasExited:()=>exited,call:async()=>null,
  close:async()=>{exited=true;await launch.afterExit({});},killForRecovery:async()=>{}};});
 await owner.start();expect(owner.nativeManagedJobs.readiness()).toBe('unsupported');
 await expect(owner.nativeManagedJobs.awaitReady({timeoutMs:10_000})).resolves.toBe('unsupported');
 await expect(owner.nativeManagedJobs.prepare(jobInput(0))).rejects.toMatchObject({code:'native_managed_job_capability_unavailable'});
 await owner.close();
}));

test('recovering and checkpoint phases are pending readiness, not missing capability',()=>managedJobFixture(async({owner,child})=>{
 let release;const opened=new Promise(resolve=>{release=resolve;});let entered;const recovering=new Promise(resolve=>{entered=resolve;});
 const call=child.call;child.call=async input=>{if(input.action==='open'){entered();await opened;}return call(input);};
 const started=owner.start();await recovering;
 expect(owner.nativeManagedJobs.readiness()).toBe('pending');expect(owner.nativeManagedJobs.available()).toBe(false);
 release();await started;expect(owner.nativeManagedJobs.readiness()).toBe('ready');
 await owner.closeAdmissionForCheckpoint();
 expect(owner.nativeManagedJobs.readiness()).toBe('pending');
 await expect(owner.nativeManagedJobs.awaitReady({timeoutMs:20})).resolves.toBe('timeout');
 await owner.close();
}));

test('projects that do not fit are left out of the launch and named, and the boot carries the form its runtime reads', async () => {
  let refreshes;
  for (const shared of [true, false]) await fixture(async ({ owner, root }) => {
    let launch, exited = false;
    transport.create.mockImplementation(async options => {
      launch = options;
      return { bound: { catalog: { asserted: true } }, hasExited: () => exited, call: async () => null,
        close: async () => { exited = true; await launch.afterExit({}); }, killForRecovery: async () => {} };
    });
    try {
      await owner.start();
      expect(launch.boot.locations.map(location => location.directory)).toEqual([root]);
      expect(owner.getProjectsLeftOut()).toEqual({ directories: [path.join(root, 'left-out')], faults: { [path.join(root, 'left-out')]: 'INVALID_JSONC' }, notices: {} });
      expect(launch.boot.configurationSnapshot).not.toHaveProperty('faults');
      // The first read missed a worktree; both reads were made again.
      expect(refreshes).toBe(2);
      expect(launch.boot.configurationSnapshot).not.toHaveProperty('leftOut');
      expect(launch.boot.configurationSnapshot).not.toHaveProperty('wire');
      expect(launch.boot.configurationSnapshot.schema).toBe(shared ? 2 : 1);
    } finally { await owner.close(); }
  }, undefined, (options, root) => {
    options.withCredentialMutationQueue = async action => action();
    options.bundle.descriptor.launch.global = { log: root, state: root, cache: root, tmp: root };
    const first = options.bundle.locations[0], leftOut = path.join(root, 'left-out');
    const body = { schema: 1, revision: 1, sourceStamp: 'a'.repeat(64), digest: 'b'.repeat(64), registrationManifestDigest: 'c'.repeat(64),
      locations: [{ directory: root, configuration: {}, skills: [], aliases: [], instructions: [], textReferences: [], activePlugins: [], activeRegistrationIDs: [],
        compatibility: { legacy: {}, agents: {}, commands: {}, slim: {}, mcp: {} }, requiredCatalogs: { agents: [], plugins: [], tools: [], models: [], skills: [], commands: [], mcp: [] } }] };
    refreshes = 0;
    options.bundle.refreshLocations = async () => { options.bundle.locations.splice(0, options.bundle.locations.length, first, { ...first, directory: leftOut }, ...(++refreshes === 1 ? [{ ...first, directory: path.join(root, 'gone') }] : [])); };
    options.bundle.resolveConfiguration = async () => ({ ...body, leftOut: [leftOut], faults: { [leftOut]: 'INVALID_JSONC' }, ...(shared ? { wire: { ...body, schema: 2, shared: [] } } : {}) });
  });
});

test('whether an added project can open is answered beside the running controller', async () => {
  let registered, leftOut, faults = {}, reads = 0, kept;
  await fixture(async ({ owner, root }) => {
    let launch, exited = false;
    const at = name => name ? path.join(root, name) : root;
    transport.create.mockImplementation(async options => {
      launch = options;
      return { bound: { catalog: { asserted: true } }, hasExited: () => exited, call: async () => null,
        close: async () => { exited = true; await launch.afterExit({}); }, killForRecovery: async () => {} };
    });
    registered = ['', 'out']; leftOut = ['out'];
    try {
      await owner.start();
      expect(kept).toEqual([root]);
      const start = reads;
      // The answer of the last start holds while the list is the same.
      expect(await owner.canOpenProject(at('out'))).toBe(false);
      expect(reads).toBe(start);
      registered = ['', 'out', 'added']; leftOut = ['out', 'added'];
      const answers = Promise.all([owner.canOpenProject(at('added')), owner.canOpenProject(at('added'))]);
      await owner.waitForProjectCheck();
      expect(owner.getProjectsLeftOut().directories).toContain(at('added'));
      expect(await answers).toEqual([false, false]);
      expect(reads).toBe(start + 1);
      expect(owner.getProjectsLeftOut().directories).toEqual([at('out'), at('added')]);
      // One removed and one added: as many as before, and now there is room.
      registered = ['', 'added', 'small']; leftOut = ['small'];
      expect(await owner.canOpenProject(at('added'))).toBe(true);
      // What is wrong with the files of a project can be repaired, so it is looked at again, but not for every request.
      registered = ['', 'faulty']; leftOut = ['faulty']; faults = { faulty: 'INVALID_JSONC' };
      const before = reads, clock = vi.spyOn(Date, 'now');
      try {
        expect(await owner.canOpenProject(at('faulty'))).toBe(false);
        expect(owner.getProjectsLeftOut().faults).toEqual({ [at('faulty')]: 'INVALID_JSONC' });
        leftOut = []; faults = {};
        expect(await owner.canOpenProject(at('faulty'))).toBe(false);
        expect(reads).toBe(before + 1);
        const now = Date.now();
        clock.mockImplementation(() => now + 10_000);
        expect(await owner.canOpenProject(at('faulty'))).toBe(true);
        expect(reads).toBe(before + 2);
      } finally { clock.mockRestore(); }
      registered = ['', 'broken']; leftOut = null;
      await expect(owner.canOpenProject(at('broken'))).rejects.toMatchObject({ code: 'native_skill_catalog_too_large' });
      expect(owner.isReady()).toBe(true);
      expect(transport.create).toHaveBeenCalledTimes(1);
    } finally { await owner.close(); }
  }, undefined, (options, root) => {
    options.withCredentialMutationQueue = async action => action();
    options.bundle.descriptor.launch.global = { log: root, state: root, cache: root, tmp: root };
    const first = options.bundle.locations[0], list = () => registered.map(name => ({ ...first, directory: name ? path.join(root, name) : root }));
    options.bundle.refreshLocations = async () => { options.bundle.locations.splice(0, options.bundle.locations.length, ...list()); };
    options.bundle.prepareLocations = async () => list();
    options.bundle.keepOpen = directories => { kept = directories; };
    options.bundle.resolveConfiguration = async () => {
      reads += 1;
      if (!leftOut) throw Object.assign(new Error('native_skill_catalog_too_large'), { code: 'native_skill_catalog_too_large' });
      return { schema: 1, revision: 1, sourceStamp: 'a'.repeat(64), digest: 'b'.repeat(64), registrationManifestDigest: 'c'.repeat(64),
        locations: [{ directory: root, configuration: {}, skills: [], aliases: [], instructions: [], textReferences: [], activePlugins: [], activeRegistrationIDs: [],
          compatibility: { legacy: {}, agents: {}, commands: {}, slim: {}, mcp: {} }, requiredCatalogs: { agents: [], plugins: [], tools: [], models: [], skills: [], commands: [], mcp: [] } }],
        leftOut: leftOut.map(name => path.join(root, name)), faults: Object.fromEntries(Object.entries(faults).map(([name, code]) => [path.join(root, name), code])) };
    };
  });
});
