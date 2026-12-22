import {expect,test} from 'bun:test';
import {Database as Sqlite} from 'bun:sqlite';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import {Effect,Layer} from 'effect';
import {Database} from '@opencode/core/database/database';
import {Global} from '@opencode/util/global';
import {inspectNativeCloneLayout,REVIEWED_NATIVE_AUTOMATION_FRESH_CLONE_LAYOUT,REVIEWED_NATIVE_CLONE_RELEASES,REVIEWED_NATIVE_DOORBELL_FRESH_CLONE_LAYOUT,REVIEWED_NATIVE_JOB_FRESH_CLONE_LAYOUT,verifyNativeCloneCompatibility} from '../../packages/web/server/lib/opencode/runtime-host/native-bundle-compatibility.js';

const fixtures=path.join(import.meta.dirname,'../../packages/web/server/lib/opencode/runtime-host/test-fixtures/native-clone-layouts');
// The nine migrations 2.2.x applied on top of the retained 2.0.32 schema (level 7).
const LEVEL_7=['20261024002554_session_allowance','20261024175301_drop_session_allowance','20261025123711_blob','20261025154125_drop_session_pending','20261026223005_schedule','20261029002625_session_part','20261029073502_session_time_busy','20261029165540_schedule_checks','20261030054400_job'];
// The 19 migrations 2.6.1 added (level 8).
const LEVEL_8=['20261116043204_automation','20261116181958_automation_event_position','20261116213417_automation_active_index','20261119211416_machine','20261120004954_machine-key','20261123115523_space','20261125001949_artifact','20261125002931_artifact-provider','20261130201611_blob_catalog','20261201211559_inbox_wake_on_restart','20261202041631_blob_hash','20261202051500_blob_hash_cleanup','20261203211648_session_parent_time_updated','20261206024613_codemode_repl','20261206082423_codemode_repl_metadata','20261209143635_add_env_secret','20261209191917_session_media_blobs','20261210063519_automation_timeout','20261211112203_session_asset'];

// The one migration 2.6.6 adds (level 9).
const LEVEL_9=['20261218030000_session_doorbell'];

test('2.6.6 migrates the retained 2.0.32 schema and level 7 and 8 databases in place to the level 9 fresh layout, and every pending wake becomes one doorbell',async()=>{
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
  expect(inspectNativeCloneLayout(fresh)).toEqual(REVIEWED_NATIVE_DOORBELL_FRESH_CLONE_LAYOUT);
  expect(migrations(fresh).slice(-LEVEL_8.length-1).map(row=>row.id)).toEqual([...LEVEL_8,...LEVEL_9]);
  // A 2.2.6 database: the retained schema with the installed package's own 2.2.x migration statements.
  const previous=path.join(root,'previous.sqlite');await retainedSchema(previous);
  const apply=async(file:string,ids:readonly string[])=>{const db=new Sqlite(file);
   try{for(const id of ids){
    const migration:{statements:string[]}=(await import(`@opencode/core/database/migration/${id}`)).default;
    for(const statement of migration.statements)db.exec(statement);
    db.query('INSERT INTO migration (id,time_completed) VALUES (?,?)').run(id,1);
   }}finally{db.close();}};
  await apply(previous,LEVEL_7);
  expect(inspectNativeCloneLayout(previous)).toEqual(REVIEWED_NATIVE_JOB_FRESH_CLONE_LAYOUT);
  expect(()=>verifyNativeCloneCompatibility({left:manifest('2.2.6'),right:manifest('2.6.6'),databasePath:previous})).not.toThrow();
  expect(()=>verifyNativeCloneCompatibility({left:manifest('2.6.6'),right:manifest('2.2.6'),databasePath:fresh})).toThrow('bundle_v2_upgrade_compatibility_required');
  const before=migrations(previous);
  await initialize(previous);
  expect(inspectNativeCloneLayout(previous)).toEqual(REVIEWED_NATIVE_DOORBELL_FRESH_CLONE_LAYOUT);
  const after=migrations(previous);
  expect(after.slice(0,before.length)).toEqual(before);
  expect(after.slice(before.length).map(row=>row.id)).toEqual([...LEVEL_8,...LEVEL_9]);
  // Once migrated, the database is no longer a 2.2.6 source.
  expect(()=>verifyNativeCloneCompatibility({left:manifest('2.2.6'),right:manifest('2.6.6'),databasePath:previous})).toThrow('bundle_v2_upgrade_compatibility_required');
  // A 2.6.1 database (v2.0.14, v2.0.15): one session with a pending wake, one with work nobody asked to
  // start, one without work and one reverted.
  const shipped=path.join(root,'shipped.sqlite');await initialize(shipped);
  // Several level 8 migrations are code, so the level 8 schema is the current one without the doorbell; its layout is the reviewed 2.6.1 one.
  const undoDoorbell=`DROP INDEX session_v2_doorbell_idx;ALTER TABLE session_v2 DROP COLUMN doorbell;DELETE FROM migration WHERE id='${LEVEL_9[0]}'`;
  {const db=new Sqlite(shipped);try{db.exec(undoDoorbell);}finally{db.close();}}
  expect(inspectNativeCloneLayout(shipped)).toEqual(REVIEWED_NATIVE_AUTOMATION_FRESH_CLONE_LAYOUT);
  expect(()=>verifyNativeCloneCompatibility({left:manifest('2.6.1'),right:manifest('2.6.6'),databasePath:shipped})).not.toThrow();
  const sessions=['ses_idle','ses_queued','ses_reverted','ses_woken'];
  {const db=new Sqlite(shipped);try{db.exec('PRAGMA foreign_keys=OFF');
   for(const id of sessions)db.query("INSERT INTO session_v2(id,project_id,slug,directory,title,version,time_created,time_updated,revert) VALUES (?,'p','s','/fixture',?,'2.6.1',1,7,?)").run(id,id,id==='ses_reverted'?'{"messageID":"msg_x"}':null);
   for(const [id,session,wake,seq] of [['msg_a','ses_woken',1,1],['msg_b','ses_woken',0,2],['msg_c','ses_queued',0,1],['msg_d','ses_reverted',1,1]] as const)
    db.query("INSERT INTO session_inbox(id,session_id,type,payload,delivery,enqueued_seq,time_created,wake_on_restart) VALUES (?,?,'user','{\"text\":\"kept\"}','queue',?,1,?)").run(id,session,seq,wake);
  }finally{db.close();}}
  const inbox=(file:string)=>{const db=new Sqlite(file,{readonly:true});try{return db.query('SELECT id,session_id,type,payload,delivery,enqueued_seq,time_created FROM session_inbox ORDER BY id').all();}finally{db.close();}};
  const queued=inbox(shipped);await initialize(shipped);
  expect(inspectNativeCloneLayout(shipped)).toEqual(REVIEWED_NATIVE_DOORBELL_FRESH_CLONE_LAYOUT);
  expect(migrations(shipped).slice(-1).map(row=>row.id)).toEqual(LEVEL_9);expect(inbox(shipped)).toEqual(queued);
  {const db=new Sqlite(shipped);try{
   expect(db.query('SELECT id,doorbell,time_updated FROM session_v2 ORDER BY id').all()).toEqual(sessions.map(id=>({id,doorbell:['ses_reverted','ses_woken'].includes(id)?1:0,time_updated:7})));
   expect(db.query('SELECT count(*) AS n FROM session_inbox WHERE wake_on_restart<>0').get()).toEqual({n:0});
   // Killed inside the migration: SQLite rolls all of it back, and the next start does it once.
   db.exec(undoDoorbell+";UPDATE session_inbox SET wake_on_restart=1 WHERE id='msg_a'");
   const migration:{statements:string[]}=(await import('@opencode/core/database/migration/'+LEVEL_9[0])).default;
   db.exec('BEGIN');db.exec(migration.statements[0]);db.exec(migration.statements[2]);db.exec('ROLLBACK');
  }finally{db.close();}}
  expect(inspectNativeCloneLayout(shipped)).toEqual(REVIEWED_NATIVE_AUTOMATION_FRESH_CLONE_LAYOUT);
  await initialize(shipped);await initialize(shipped);
  {const db=new Sqlite(shipped,{readonly:true});try{expect(db.query('SELECT id FROM session_v2 WHERE doorbell=1').all()).toEqual([{id:'ses_woken'}]);}finally{db.close();}}
  expect(inbox(shipped)).toEqual(queued);
  const retained=path.join(root,'retained.sqlite');await retainedSchema(retained);
  const retainedBefore=migrations(retained);expect(retainedBefore.length).toBeGreaterThan(0);
  await initialize(retained);
  expect(inspectNativeCloneLayout(retained)).toEqual(REVIEWED_NATIVE_DOORBELL_FRESH_CLONE_LAYOUT);
  const retainedAfter=migrations(retained);
  expect(retainedAfter.slice(0,retainedBefore.length)).toEqual(retainedBefore);
  expect(retainedAfter.slice(retainedBefore.length).map(row=>row.id)).toEqual([...LEVEL_7,...LEVEL_8,...LEVEL_9]);
  await initialize(retained);
  expect(migrations(retained)).toEqual(retainedAfter);
 }finally{await fs.rm(root,{recursive:true,force:true});}
});
