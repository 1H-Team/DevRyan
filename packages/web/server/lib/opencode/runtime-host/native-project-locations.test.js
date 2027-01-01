import {afterEach,expect,it} from 'vitest';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import {createNativeProjectLocations} from './native-project-locations.js';
import {createSettingsRuntime} from '../settings-runtime.js';
import {createSettingsNormalizationRuntime} from '../settings-normalization-runtime.js';
const roots=[];
afterEach(async()=>{await Promise.all(roots.splice(0).map(root=>fs.rm(root,{recursive:true,force:true})));});
async function fixture(){
 const root=await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(),'registered-native-')));roots.push(root);
 const base=path.join(root,'first'),second=path.join(root,'second'),privateRoot=path.join(root,'private');
 for(const folder of [base,second,privateRoot])await fs.mkdir(folder);
 let projects=[];
 const launch={webDataDirectory:privateRoot,webConfigDirectory:privateRoot,opencodeConfigDirectory:privateRoot,global:{tmp:privateRoot,home:privateRoot}};
 return {base,second,privateRoot,set:values=>{projects=values;},read:createNativeProjectLocations({baseLocations:[{directory:base,readRoots:[base],protectedRoots:[privateRoot]}],launch,getRegisteredProjects:async()=>projects})};
}
it('rederives only registered canonical projects and preserves exact protected roots',async()=>{
 const f=await fixture();expect((await f.read()).map(location=>location.directory)).toEqual([f.base]);
 f.set([{path:f.second}]);const locations=await f.read();expect(locations.map(location=>location.directory)).toEqual([f.base,f.second]);
 expect(locations[1].readRoots[0]).toBe(f.second);expect(locations[1].readRoots).not.toContain(path.dirname(f.second));expect(locations[1].protectedRoots).toContain(f.privateRoot);
 f.set([]);expect((await f.read()).map(location=>location.directory)).toEqual([f.base]);
});
it('leaves out a malformed, linked or protected project without turning its path into a grant, and keeps the others',async()=>{
 const f=await fixture();const alias=f.second+'-alias';await fs.symlink(f.second,alias);
 for(const [directory,code] of [['relative','native_project_directory_invalid'],[f.second+'/..','native_project_directory_invalid'],[alias,'native_project_directory_link'],[f.privateRoot,'native_project_directory_protected']]){
  f.set([{path:directory},{path:f.second}]);expect((await f.read()).map(row=>row.directory)).toEqual([f.base,f.second]);
  expect([...f.read.faults()]).toEqual([[directory,code]]);
 }
 f.set([]);await f.read();expect([...f.read.faults()]).toEqual([]);
 f.set({length:1});await expect(f.read()).rejects.toMatchObject({code:'native_project_directory_invalid'});
});

it('keeps a removed saved project inspectable without granting its missing location',async()=>{
 const f=await fixture();f.set([{path:f.second+'-missing'}]);expect((await f.read()).map(row=>row.directory)).toEqual([f.base]);
});


it('original application project callbacks accept missing settings without weakening location guards',async()=>{
 const f=await fixture();
 const settings=createSettingsRuntime({fsPromises:fs, path, SETTINGS_FILE_PATH:path.join(f.privateRoot,'missing-settings.json')});
 const normalization=createSettingsNormalizationRuntime({os, path, processLike:process, homeDirectory:f.privateRoot});
 const source=await fs.readFile(new URL('../../../application.js',import.meta.url),'utf8');
 const expressions=[...source.matchAll(/getRegisteredProjects:\s*async\s*\(\)\s*=>\s*(sanitizeProjects\(\(await readSettingsFromDisk(?:Migrated)?\(\)\)\?\.projects\)(?:\s*\?\?\s*\[\])?)/g)].map(match=>match[1]);
 expect(expressions).toHaveLength(2);
 const AsyncFunction=Object.getPrototypeOf(async function(){}).constructor;
 for(const expression of expressions){
  const readProjects=new AsyncFunction('sanitizeProjects','readSettingsFromDisk','readSettingsFromDiskMigrated',`return ${expression};`);
  const projects=await readProjects(normalization.sanitizeProjects,settings.readSettingsFromDisk,settings.readSettingsFromDisk);
  expect(projects).toEqual([]);
  f.set(projects);expect((await f.read()).map(row=>row.directory)).toEqual([f.base]);
  const alias=f.second+'-composition-alias';
  await fs.symlink(f.second,alias).catch(error=>{if(error.code!=='EEXIST')throw error;});
  const malformed=await readProjects(normalization.sanitizeProjects,async()=>({projects:[{id:'alias',path:alias}]}),async()=>({projects:[{id:'alias',path:alias}]}));
  f.set(malformed);expect((await f.read()).map(row=>row.directory)).toEqual([f.base]);expect([...f.read.faults()]).toEqual([[alias,'native_project_directory_link']]);
 }
});

it('protects the target of a sealed root that is now a compatibility link',async()=>{
 const root=await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(),'registered-native-link-')));roots.push(root);
 const base=path.join(root,'first'),data=path.join(root,'devryan'),legacy=path.join(root,'openchamber'),inside=path.join(data,'projects');
 for(const folder of [base,inside])await fs.mkdir(folder,{recursive:true});
 await fs.symlink('devryan',legacy);
 const launch={webDataDirectory:base,webConfigDirectory:base,opencodeConfigDirectory:base,global:{tmp:base,home:base}};
 const read=createNativeProjectLocations({baseLocations:[{directory:base,readRoots:[base],protectedRoots:[legacy]}],launch,getRegisteredProjects:async()=>[{path:inside}]});
 expect((await read()).map(row=>row.directory)).toEqual([base]);expect([...read.faults()]).toEqual([[inside,'native_project_directory_protected']]);
});

it('admits listed worktrees of a location and skips unsafe ones without failing the list',async()=>{
 const f=await fixture();const worktree=path.join(path.dirname(f.base),'worktree-one'),alias=worktree+'-alias';
 await fs.mkdir(worktree);await fs.symlink(worktree,alias);
 const launch={webDataDirectory:f.privateRoot,webConfigDirectory:f.privateRoot,opencodeConfigDirectory:f.privateRoot,global:{tmp:f.privateRoot,home:f.privateRoot}};
 const listed=[];
 const read=createNativeProjectLocations({baseLocations:[{directory:f.base,readRoots:[f.base],protectedRoots:[f.privateRoot]}],launch,
  getRegisteredProjects:async()=>[{path:f.second}],
  listProjectWorktrees:async directory=>{listed.push(directory);if(directory===f.second)throw new Error('git unavailable');
   return [f.base,worktree,alias,'relative',worktree+'-missing',path.join(f.privateRoot,'inside')];}});
 await fs.mkdir(path.join(f.privateRoot,'inside'));
 const locations=await read();
 expect(listed).toEqual([f.base,f.second]);
 expect(locations.map(location=>location.directory)).toEqual([f.base,f.second,worktree]);
 expect(locations[2].readRoots[0]).toBe(worktree);expect(locations[2].protectedRoots).toContain(f.privateRoot);
});

it('lists every one of 200 registered projects',async()=>{
 const f=await fixture();const directories=Array.from({length:200},(_,index)=>path.join(f.second,`project-${index}`));
 await Promise.all(directories.map(directory=>fs.mkdir(directory)));f.set(directories.map(directory=>({path:directory})));
 expect((await f.read()).map(location=>location.directory)).toEqual([f.base,...directories]);
});

it('orders the projects for a start: the one open last, waiting work, the last used; an added one never before an open one',async()=>{
 const f=await fixture(),names=['never','older','waits','newest','last','added','tree'];
 const at=name=>path.join(f.second,name);await Promise.all(names.map(name=>fs.mkdir(at(name))));
 const launch={webDataDirectory:f.privateRoot,webConfigDirectory:f.privateRoot,opencodeConfigDirectory:f.privateRoot,global:{tmp:f.privateRoot,home:f.privateRoot}};
 let projects=['never','older','waits','newest','last'].map(name=>({path:at(name)})),open=[],readUse=async()=>({last:at('last'),waiting:new Set([at('waits')]),used:new Map([[at('older'),1],[at('newest'),5],[at('tree'),9]])});
 projects[1].lastOpenedAt=2;
 const read=createNativeProjectLocations({baseLocations:[{directory:f.base,readRoots:[f.base],protectedRoots:[]}],launch,getRegisteredProjects:async()=>projects,
  listProjectWorktrees:async directory=>directory===at('older')?[at('tree')]:[],getLocationUse:()=>readUse(),getOpenDirectories:()=>open});
 const ordered=async()=>(await read({ordered:true})).map(location=>location.directory===f.base?'first':path.basename(location.directory));
 expect(await ordered()).toEqual(['first','last','waits','tree','newest','older','never']);
 // Everything above is open now; the project the person adds is the last one they opened.
 open=['last','waits','tree','newest','older','never'].map(at);projects=[...projects,{path:at('added'),lastOpenedAt:99}];
 const {waiting,used}=await readUse();readUse=async()=>({last:at('added'),waiting,used});
 expect((await ordered()).at(-1)).toBe('added');
 // Without an answer the list keeps its own order.
 open=[];readUse=async()=>{throw new Error('unreadable');};projects.forEach(project=>delete project.lastOpenedAt);
 expect(await ordered()).toEqual(['first','never','older','waits','newest','last','added','tree']);
});
