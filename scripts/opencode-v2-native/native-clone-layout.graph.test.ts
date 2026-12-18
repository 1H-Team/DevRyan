import {expect,test} from 'bun:test';
import {Database as Sqlite} from 'bun:sqlite';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import {Effect,Layer} from 'effect';
import {Database} from '@opencode/core/database/database';
import {Global} from '@opencode/util/global';
import {inspectNativeCloneLayout,REVIEWED_NATIVE_AUTOMATION_FRESH_CLONE_LAYOUT,REVIEWED_NATIVE_CLONE_RELEASES,REVIEWED_NATIVE_JOB_FRESH_CLONE_LAYOUT,verifyNativeCloneCompatibility} from '../../packages/web/server/lib/opencode/runtime-host/native-bundle-compatibility.js';

const fixtures=path.join(import.meta.dirname,'../../packages/web/server/lib/opencode/runtime-host/test-fixtures/native-clone-layouts');
// The nine migrations 2.2.x applied on top of the retained 2.0.32 schema (level 7).
const LEVEL_7=['20261024002554_session_allowance','20261024175301_drop_session_allowance','20261025123711_blob','20261025154125_drop_session_pending','20261026223005_schedule','20261029002625_session_part','20261029073502_session_time_busy','20261029165540_schedule_checks','20261030054400_job'];
// The 19 migrations 2.6.1 adds (level 8).
const LEVEL_8=['20261116043204_automation','20261116181958_automation_event_position','20261116213417_automation_active_index','20261119211416_machine','20261120004954_machine-key','20261123115523_space','20261125001949_artifact','20261125002931_artifact-provider','20261130201611_blob_catalog','20261201211559_inbox_wake_on_restart','20261202041631_blob_hash','20261202051500_blob_hash_cleanup','20261203211648_session_parent_time_updated','20261206024613_codemode_repl','20261206082423_codemode_repl_metadata','20261209143635_add_env_secret','20261209191917_session_media_blobs','20261210063519_automation_timeout','20261211112203_session_asset'];

test('2.6.1 migrates the retained 2.0.32 schema and a level 7 database in place to the level 8 fresh layout, adding only its 19 migrations',async()=>{
 const root=await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(),'devryan-clone-layout-')));
 const globals={home:root,data:root,cache:root,config:root,state:root,tmp:root,bin:root,log:root,repos:root};
 const initialize=(databasePath:string)=>Effect.runPromise(Effect.scoped(Effect.gen(function*(){
  yield* Database.Service;
 })).pipe(Effect.provide(Database.layer({path:databasePath}).pipe(Layer.provide(Global.layerWith(globals))))));
 const migrations=(file:string)=>{const db=new Sqlite(file,{readonly:true});try{return db.query<{id:string;time_completed:number},[]>('SELECT * FROM migration ORDER BY id').all();}finally{db.close();}};
 const retainedSchema=async(file:string)=>{const db=new Sqlite(file);
  try{db.exec(await fs.readFile(path.join(fixtures,'2.0.32-fresh.sql'),'utf8'));
   const ids: string[]=JSON.parse(await fs.readFile(path.join(fixtures,'2.0.32-migrations.json'),'utf8'));
   expect(ids).toHaveLength(50);
   for(const id of ids)db.query('INSERT INTO migration (id,time_completed) VALUES (?,?)').run(id,1);
  }finally{db.close();}};
 const manifest=(opencodeVersion:keyof typeof REVIEWED_NATIVE_CLONE_RELEASES)=>({opencodeVersion,inputs:{coreDigest:REVIEWED_NATIVE_CLONE_RELEASES[opencodeVersion]},compiledContracts:['devryan-v2-clone/1','devryan.bundle.credentials/2','devryan.bundle.credential-owners/2']});
 try{
  const fresh=path.join(root,'fresh.sqlite');await initialize(fresh);
  expect(inspectNativeCloneLayout(fresh)).toEqual(REVIEWED_NATIVE_AUTOMATION_FRESH_CLONE_LAYOUT);
  expect(migrations(fresh).slice(-LEVEL_8.length).map(row=>row.id)).toEqual(LEVEL_8);
  // A 2.2.6 database: the retained schema with the installed package's own 2.2.x migration statements.
  const previous=path.join(root,'previous.sqlite');await retainedSchema(previous);
  {const db=new Sqlite(previous);
   try{for(const id of LEVEL_7){
    const migration:{statements:string[]}=(await import(`@opencode/core/database/migration/${id}`)).default;
    for(const statement of migration.statements)db.exec(statement);
    db.query('INSERT INTO migration (id,time_completed) VALUES (?,?)').run(id,1);
   }}finally{db.close();}}
  expect(inspectNativeCloneLayout(previous)).toEqual(REVIEWED_NATIVE_JOB_FRESH_CLONE_LAYOUT);
  expect(()=>verifyNativeCloneCompatibility({left:manifest('2.2.6'),right:manifest('2.6.1'),databasePath:previous})).not.toThrow();
  expect(()=>verifyNativeCloneCompatibility({left:manifest('2.6.1'),right:manifest('2.2.6'),databasePath:fresh})).toThrow('bundle_v2_upgrade_compatibility_required');
  const before=migrations(previous);
  await initialize(previous);
  expect(inspectNativeCloneLayout(previous)).toEqual(REVIEWED_NATIVE_AUTOMATION_FRESH_CLONE_LAYOUT);
  const after=migrations(previous);
  expect(after.slice(0,before.length)).toEqual(before);
  expect(after.slice(before.length).map(row=>row.id)).toEqual(LEVEL_8);
  // Once migrated, the database is no longer a 2.2.6 source.
  expect(()=>verifyNativeCloneCompatibility({left:manifest('2.2.6'),right:manifest('2.6.1'),databasePath:previous})).toThrow('bundle_v2_upgrade_compatibility_required');
  const retained=path.join(root,'retained.sqlite');await retainedSchema(retained);
  const retainedBefore=migrations(retained);expect(retainedBefore.length).toBeGreaterThan(0);
  await initialize(retained);
  expect(inspectNativeCloneLayout(retained)).toEqual(REVIEWED_NATIVE_AUTOMATION_FRESH_CLONE_LAYOUT);
  const retainedAfter=migrations(retained);
  expect(retainedAfter.slice(0,retainedBefore.length)).toEqual(retainedBefore);
  expect(retainedAfter.slice(retainedBefore.length).map(row=>row.id)).toEqual([...LEVEL_7,...LEVEL_8]);
  await initialize(retained);
  expect(migrations(retained)).toEqual(retainedAfter);
 }finally{await fs.rm(root,{recursive:true,force:true});}
});
