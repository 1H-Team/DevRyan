import {afterEach,expect,test} from 'vitest';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import {randomUUID} from 'node:crypto';
import {git} from '../../../../../harness-runtime/lib/session-changes-git.js';
import {openChangeStore,changeKey as storeChangeKey} from '../../../../../harness-runtime/lib/session-changes-store.js';
import {openLedgerReader,changeKey} from '../../../../../harness-runtime/lib/ledger-plumbing-reader.js';
import {ledgerHosts} from '../../../../../harness-runtime/test/ledger-hosts.js';
import {PER_FILE_RECORD,inspectBundleHarness} from './bundle-harness-integrity.js';
import {recoverAbandonedControlLeases} from './native-bundle-lease-recovery.js';
import {AGED_PROFILE_DEAD_OWNER_ID,agedNativeIdentity,writeAgedProfile} from '../../../../../../scripts/opencode-v2-native/aged-profile-fixture.mjs';
import {initGitRepository} from '../../../../../../scripts/test-git-template.mjs';

// Differential: the startup readers' plumbing reader (ledger-plumbing-reader.js)
// against the JavaScript change store it replaces (session-changes-store.js),
// on stores the frozen JavaScript ledger wrote (the aged-profile corpus), on
// stores the native ledger (devryan-ledger) wrote, and on planted shapes no
// writer makes. Every answer the startup readers use is compared: existence
// and tree, every record (all and per-file-filtered), `get` of every key and of
// absent and invalid keys, `entries` and `list` of every prefix, errors by
// code, status and name. Writes (bundle relocation and reboot recovery) are
// compared on two copies of the same ledger: the same tree, the same ref.

const ledgers=ledgerHosts();
const roots=[];
afterEach(async()=>{await ledgers.close();await Promise.all(roots.splice(0).map(root=>fs.rm(root,{recursive:true,force:true})));});
const scratch=async name=>{const root=await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(),name)));roots.push(root);return root;};

/** A call's answer, or its error by the fields callers read (a JSON SyntaxError's text is the engine's). */
const outcome=async work=>{
  try{return{value:await work()};}
  catch(error){return{error:{name:error?.name,code:error?.code,status:error?.status,...(error?.name==='SyntaxError'?{}:{message:error?.message})}};}
};
const drain=async rows=>{const all=[];for await(const row of rows)all.push(row);return all;};
const openBoth=async(root,ref)=>{
  const gitDirectory=path.join(root,'git'),options=ref?{ref}:{};
  return {store:await openChangeStore(root,gitDirectory,options),reader:await openLedgerReader(root,gitDirectory,options)};
};
const prefixesOf=keys=>{
  const prefixes=new Set(['absent','leases','transactions','prompts','sessions']);
  for(const key of keys){const parts=key.split('/');for(let end=1;end<parts.length;end++)prefixes.add(parts.slice(0,end).join('/'));}
  return [...prefixes].sort();
};
/** Every read the startup readers make, on `ref` of the ledger at `root`; returns how many answers were compared. */
async function compareReads(root,ref){
  const {store,reader}=await openBoth(root,ref);
  expect(reader.exists).toBe(store.exists);expect(reader.tree).toBe(store.tree);
  let compared=2;
  const all=await outcome(()=>drain(store.records()));
  expect(await outcome(()=>drain(reader.records()))).toEqual(all);compared++;
  const include={include:key=>!PER_FILE_RECORD.test(key)};
  expect(await outcome(()=>drain(reader.records(undefined,include)))).toEqual(await outcome(()=>drain(store.records(undefined,include))));compared++;
  // Keys as Git lists them, so a ledger whose records fail still has every key and prefix compared.
  const keys=store.tree?(await git(root,['--git-dir',path.join(root,'git'),'ls-tree','-r','-z','--name-only',store.tree])).toString().split('\0').filter(Boolean):[];
  for(const key of [...keys,'meta.json','materialization.json','absent/none.json','../meta.json','a//b.json','meta.txt',7]){
    expect(await outcome(()=>reader.get(key)),`get ${key}`).toEqual(await outcome(()=>store.get(key)));compared++;
  }
  for(const prefix of prefixesOf(keys)){
    expect(await outcome(()=>drain(reader.entries(prefix))),`entries ${prefix}`).toEqual(await outcome(()=>drain(store.entries(prefix))));
    expect(await outcome(()=>drain(reader.list(prefix))),`list ${prefix}`).toEqual(await outcome(()=>drain(store.list(prefix))));
    compared+=2;
  }
  return compared;
}
/** Every ref the startup readers open in each ledger under `storage`: the state ref and each lease's snapshot ref. */
async function compareLedgers(storage){
  let compared=0,stores=0;
  for(const name of (await fs.readdir(storage)).sort()){
    const root=path.join(storage,name);
    const refs=(await git(root,['--git-dir',path.join(root,'git'),'for-each-ref','--format=%(refname)','refs/devryan/leases/'])).toString().trim().split('\n').filter(Boolean);
    for(const ref of [undefined,...refs]){compared+=await compareReads(root,ref);stores++;}
  }
  return {compared,stores};
}
/**
 * The relocation write (bundle-harness-integrity) and the reboot write
 * (native-bundle-reboot-recovery) on two copies of `root`: every record read
 * through `records()`, a changed value set for some, an unchanged value for
 * the rest, a new key; then one commit. Both copies end on the same tree, and a
 * second pass that changes nothing moves neither ref.
 */
async function compareWrites(root){
  const parent=await scratch('ledger-reader-copies-'),copies=[path.join(parent,'store'),path.join(parent,'reader')];
  for(const copy of copies)await fs.cp(root,copy,{recursive:true});
  const store=await openChangeStore(copies[0],path.join(copies[0],'git')),reader=await openLedgerReader(copies[1],path.join(copies[1],'git'));
  const rewrite=async db=>{
    let index=0;
    for await(const {key,value} of db.records())db.set(key,index++%2?value:{...value,relocated:index});
    db.set('relocation/marker.json',{at:'copy'});
    expect(await outcome(()=>db.set('relocation/too-large.json','x'.repeat(512*1024)))).toMatchObject({error:{code:'change_record_too_large',status:503}});
    expect(await outcome(()=>db.set('../escape.json',{}))).toMatchObject({error:{code:'invalid_change_record'}});
    expect(await db.get('relocation/marker.json')).toEqual({at:'copy'});
    await db.commit();
    return db.tree;
  };
  const [storeTree,readerTree]=[await rewrite(store),await rewrite(reader)];
  expect(readerTree).toBe(storeTree);
  const refOf=async copy=>(await git(copy,['--git-dir',path.join(copy,'git'),'rev-parse','refs/devryan/state'])).toString().trim();
  expect(await refOf(copies[1])).toBe(await refOf(copies[0]));
  // Unchanged rewrites stage nothing and move nothing.
  const again=await openLedgerReader(copies[1],path.join(copies[1],'git'));
  for await(const {key,value} of again.records())again.set(key,value);
  await again.commit();
  expect(again.tree).toBe(storeTree);expect(await refOf(copies[1])).toBe(storeTree);
  // Both stores read the other's tree the same way.
  await compareReads(copies[0]);await compareReads(copies[1]);
  // A ref moved after opening fails the compare-and-swap; nothing is lost.
  const stale=await openLedgerReader(copies[1],path.join(copies[1],'git')),mover=await openLedgerReader(copies[1],path.join(copies[1],'git'));
  mover.set('relocation/marker.json',{at:'mover'});await mover.commit();
  stale.set('relocation/marker.json',{at:'stale'});
  await expect(stale.commit()).rejects.toMatchObject({code:'capture_git_failed'});
  expect(await (await openChangeStore(copies[1],path.join(copies[1],'git'))).get('relocation/marker.json')).toEqual({at:'mover'});
  const left=(await fs.readdir(copies[1])).filter(name=>name.includes('metadata-index'));
  expect(left).toEqual([]);
}

test('the reader names keys as the store does',()=>{
  for(const value of ['','meta','ses_a\0msg_b','é'])expect(changeKey(value)).toBe(storeChangeKey(value));
});

test('the reader answers what the store answered on the whole aged-profile corpus, before and after startup recovery and relocation',async()=>{
  const root=await scratch('ledger-reader-aged-');
  const directory=path.join(root,'project'),web=path.join(root,'web'),storage=path.join(web,'harness','session-mutations');
  await initGitRepository(directory);
  const profile=await writeAgedProfile({webDataDirectory:web,directory,files:32});
  const written=await compareLedgers(storage);
  expect(written.stores).toBeGreaterThan(1);expect(written.compared).toBeGreaterThan(250);
  for(const name of await fs.readdir(storage))await compareWrites(path.join(storage,name));
  // Startup recovery commits through the native ledger; the reader reads what it left.
  await recoverAbandonedControlLeases({launch:{webDataDirectory:web},assertOwnerAbsent:async()=>{},
    verifyArtifacts:async()=>({controller:undefined}),ownerLost:async({id})=>id===AGED_PROFILE_DEAD_OWNER_ID});
  expect((await compareLedgers(storage)).compared).toBeGreaterThan(250);
  // The clone's relocation now commits through the reader; the store reads what it left.
  const ids=agedNativeIdentity(profile);
  await inspectBundleHarness(web,{...ids,relocate:true,projectMap:[{sourceDirectory:profile.directory,targetDirectory:profile.directory}]});
  expect((await compareLedgers(storage)).compared).toBeGreaterThan(250);
},240_000);

test('the reader answers what the store answered on a ledger the native ledger wrote',async()=>{
  const root=await scratch('ledger-reader-native-');
  const directory=path.join(root,'project'),storage=path.join(root,'session-mutations');
  await initGitRepository(directory);await fs.mkdir(storage,{recursive:true});
  const host=ledgers.create({directory:storage});
  for(const index of [1,2,3]){
    const sessionID=`ses_reader_${index}`,user=`msg_reader_${index}_user`,assistant=`msg_reader_${index}_assistant`;
    await host.registerPrompt({directory,sessionID,userMessageID:user});
    const lease=await host.begin({directory,sessionID,userMessageID:user,messageID:assistant,callID:`call_reader_${index}`,...(index===3?{kind:'control'}:{})});
    if(index===3)continue; // left reserved: a lease the startup readers see unsettled
    await host.claimLease({directory,token:lease.token,kind:'process'});
    await fs.appendFile(path.join(lease.viewDirectory,`file-${index}.txt`),'native edit\n');
    await fs.writeFile(path.join(path.dirname(lease.viewDirectory),'termination.json'),JSON.stringify({terminated:true,confined:true,exitCode:0,cancelled:false}),{flag:'wx',mode:0o600});
    await host.finish({directory,token:lease.token});
    await host.cleanupLease({directory,token:lease.token});
  }
  await ledgers.close();
  const written=await compareLedgers(storage);
  expect(written.stores).toBeGreaterThanOrEqual(1);expect(written.compared).toBeGreaterThan(20);
  for(const name of await fs.readdir(storage))await compareWrites(path.join(storage,name));
},120_000);

/** Commits `entries` (`{ key, data }` blobs, or `{ key, mode, oid }`) onto the state ref through Git's index, beside what it holds. */
async function plant(root,entries){
  const gitDirectory=path.join(root,'git'),index=path.join(root,'plant.index'),env={GIT_INDEX_FILE:index};
  const current=(await git(root,['--git-dir',gitDirectory,'for-each-ref','--format=%(objectname)','refs/devryan/state'])).toString().trim();
  await git(root,['--git-dir',gitDirectory,'read-tree',...(current?[current]:['--empty'])],{env});
  const lines=[];
  for(const {key,mode='100644',data,oid} of entries){
    const id=oid??(await git(root,['--git-dir',gitDirectory,'hash-object','-w','--stdin'],{input:data})).toString().trim();
    lines.push(`${mode} ${id}\t${key}\0`);
  }
  await git(root,['--git-dir',gitDirectory,'update-index','-z','--index-info'],{env,input:lines.join('')});
  const tree=(await git(root,['--git-dir',gitDirectory,'write-tree'],{env})).toString().trim();
  await git(root,['--git-dir',gitDirectory,'update-ref','refs/devryan/state',tree]);
  await fs.rm(index,{force:true});
}

test('the reader fails as the store did on planted shapes, absent refs and invalid refs',async()=>{
  for(const format of ['sha1','sha256']){
    const root=await scratch(`ledger-reader-planted-${format}-`);
    await git(root,['init','--bare','--quiet',`--object-format=${format}`,path.join(root,'git')]);
    // No state ref yet: nothing exists, every key is absent.
    await compareReads(root);
    const lease=`refs/devryan/leases/${randomUUID()}`;
    await compareReads(root,lease);
    for(const ref of ['refs/heads/main','refs/devryan/leases/not-a-token','refs/devryan/state/x']){
      expect(await outcome(()=>openLedgerReader(root,path.join(root,'git'),{ref}))).toEqual(await outcome(()=>openChangeStore(root,path.join(root,'git'),{ref})));
    }
    const empty=(await git(root,['--git-dir',path.join(root,'git'),'hash-object','-w','-t','tree','--stdin'],{input:''})).toString().trim();
    const commit=(await git(root,['--git-dir',path.join(root,'git'),'hash-object','-w','-t','commit','--stdin'],
      {input:`tree ${empty}\nauthor t <t> 0 +0000\ncommitter t <t> 0 +0000\n\nx\n`})).toString().trim();
    await plant(root,[
      {key:'meta.json',data:JSON.stringify({version:1,directory:'/project'})},
      {key:'pages/0000000000.json',data:JSON.stringify([1,2])},{key:'pages/0000000001.json',data:JSON.stringify([3])},
      {key:'not-a-list/0000000000.json',data:JSON.stringify({page:false})},
      {key:'broken/x.json',data:'{not json'},
      {key:'large/x.json',data:JSON.stringify('y'.repeat(512*1024))},
      {key:'linked/x.json',mode:'160000',oid:commit},
      {key:'tree.json/inner.json',data:'{}'},
      // Names whose Git tree order and code-unit order could differ if Git sorted by name alone.
      ...['order/a/x.json','order/a-b.json','order/a.b/y.json','order/a0.json','order/a.json','order/A/z.json','order/a_/w.json','order/ab/v.json']
        .map((key,index)=>({key,data:JSON.stringify({index})})),
    ]);
    // Every planted shape, read through each call: the same values and the same errors.
    await compareReads(root);
    for(const key of ['tree.json','large/x.json','broken/x.json','linked/x.json']){
      expect(await outcome(()=>openLedgerReader(root,path.join(root,'git')).then(db=>db.get(key))),key)
        .toEqual(await outcome(()=>openChangeStore(root,path.join(root,'git')).then(db=>db.get(key))));
    }
    const {reader}=await openBoth(root);
    expect(await outcome(()=>drain(reader.records()))).toMatchObject({error:{code:'invalid_change_record',status:503}});
    expect(await outcome(()=>drain(reader.list('not-a-list')))).toMatchObject({error:{code:'invalid_change_record',status:409}});
    expect(await outcome(()=>drain(reader.list('pages')))).toEqual({value:[1,2,3]});
    // The same ledger as a lease snapshot, read by a packed ref.
    await git(root,['--git-dir',path.join(root,'git'),'update-ref',lease,(await git(root,['--git-dir',path.join(root,'git'),'rev-parse','refs/devryan/state'])).toString().trim()]);
    await git(root,['--git-dir',path.join(root,'git'),'pack-refs','--all']);
    await compareReads(root,lease);await compareReads(root);
  }
},120_000);
