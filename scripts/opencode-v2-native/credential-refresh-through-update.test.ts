import {expect,test} from 'bun:test';
import {Effect,Schema} from 'effect';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import {LayerNode} from '@opencode/util/effect/layer-node';
import {Global} from '@opencode/util/global';
import {Credential} from '@opencode/core/credential';
import {Integration} from '@opencode/core/integration';
import {refreshThroughUpdate} from '../../packages/web/server/lib/opencode/runtime-host/credential-mutation-contract.js';

// 2.6's Credential.refresh saves through core's own update; DevRyan's gates sit on the decorated update.
const id=Schema.decodeUnknownSync(Integration.ID);
const oauth=Schema.decodeUnknownSync(Credential.OAuth);
const stale=oauth({type:'oauth',methodID:'device',access:'old-access',refresh:'old-refresh',expires:1});
const rotated=oauth({type:'oauth',methodID:'device',access:'new-access',refresh:'new-refresh',expires:Date.now()+3_600_000});
type Updates=Parameters<Credential.Interface['update']>[1];
const decorate=(inner:Credential.Interface,updates:Updates[],refuse=false):Credential.Interface=>{
  const decorated:Credential.Interface={...inner,
    update:(credentialID,input)=>Effect.suspend(()=>{updates.push(input);
      return refuse?Effect.die(Error('refused_by_decorator')):inner.update(credentialID,input);}),
    refresh:refreshThroughUpdate(inner,()=>decorated.update)};
  return decorated;
};
const withStore=async(action:(raw:Credential.Interface)=>Effect.Effect<void,unknown>)=>{
  const root=await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(),'devryan-credential-refresh-')));
  const layer=LayerNode.compile(Credential.node,{replacements:[Global.node.replace(Global.layerWith({home:root,data:root,cache:root,config:root,state:root,tmp:root,bin:root,log:root,repos:root}))]});
  try{await Effect.runPromise(Effect.scoped(Effect.gen(function*(){yield* action(yield* Credential.Service);}).pipe(Effect.provide(layer))));}
  finally{await fs.rm(root,{recursive:true,force:true});}
};
const fresh=(current:Credential.OAuth,now:number)=>current.expires!==0&&current.expires<=now;

test('a refresh saves once through the outermost decorated update and nested decorators pass it through',async()=>{
  await withStore(raw=>Effect.gen(function*(){
    const created=yield* raw.create({integrationID:id('xai'),value:stale});
    const inner:Updates[]=[],outer:Updates[]=[];
    const credentials=decorate(decorate(raw,inner),outer);
    const result=yield* credentials.refresh(created.id,{stale:fresh,refresh:()=>Effect.succeed(rotated)});
    expect(result).toMatchObject({access:'new-access',refresh:'new-refresh'});
    expect(outer).toEqual([{value:rotated}]);
    // The outer update reaches the inner decorator once, as 2.2.6's Credential.update did.
    expect(inner).toEqual([{value:rotated}]);
    expect((yield* raw.get(created.id))?.value).toMatchObject({access:'new-access'});
    // A second call finds a current token and saves nothing.
    yield* credentials.refresh(created.id,{stale:fresh,refresh:()=>Effect.die(Error('unexpected refresh'))});
    expect(outer).toHaveLength(1);
  }));
});

test('a refused decorated update fails the refresh and leaves the stored credential unchanged',async()=>{
  await withStore(raw=>Effect.gen(function*(){
    const created=yield* raw.create({integrationID:id('xai'),value:stale});
    const updates:Updates[]=[];
    const exit=yield* Effect.exit(decorate(raw,updates,true).refresh(created.id,{stale:fresh,refresh:()=>Effect.succeed(rotated)}));
    expect(exit._tag).toBe('Failure');
    expect(updates).toEqual([{value:rotated}]);
    expect((yield* raw.get(created.id))?.value).toMatchObject({access:'old-access',refresh:'old-refresh'});
  }));
});
