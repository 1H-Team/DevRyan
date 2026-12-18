import {expect,test} from 'bun:test';
import {Context,Effect,Layer,Schema} from 'effect';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import {LayerNode} from '@opencode/util/effect/layer-node';
import {Node} from '@opencode/util/effect/app-node';
import {Global} from '@opencode/util/global';
import {Credential} from '@opencode/core/credential';
import {Database} from '@opencode/core/database/database';
import {KV} from '@opencode/core/kv';
import {Instance} from '@opencode/core/instance';
import {Integration} from '@opencode/core/integration';
import {Location} from '@opencode/core/location';
import {LocationServiceMap} from '@opencode/core/location-service-map';
import {Session} from '@opencode/core/session';
import {SessionSchema} from '@opencode/core/session/schema';
import {createAdmissionGates} from '../../packages/web/server/lib/opencode/runtime-host/admission-gates.js';
import {createControllerIntegrations} from '../../packages/web/server/lib/opencode/runtime-host/controller-integrations.js';
import {runWithHostRefusal} from '../../packages/web/server/lib/opencode/runtime-host/host-refusal.js';
import type {NativeAdmissionBridge} from '../../packages/web/server/lib/opencode/runtime-host/native-admission-contract.js';
import type {NativeConfigurationSnapshot} from '../../packages/web/server/lib/opencode/runtime-host/native-configuration-snapshot.js';

// 2.6 builds its global host from every global node the graph reaches (`LayerNode.tagged`), not
// from the graph's roots, and location graphs borrow global services from that host context by
// key (`LayerNode.compileChild`). A decorator's own copy of the node it wraps is reachable too, so
// it must never expose the undecorated service: the later root wins the merged host context.
const global=Node.tags.values.global;
const isolated=(root:string)=>Global.node.replace(Global.layerWith({home:root,data:root,cache:root,config:root,state:root,tmp:root,bin:root,log:root,repos:root}));
const scratch=async(name:string)=>fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(),`devryan-${name}-`)));
// What every 2.6 host builds: the global nodes `roots` reaches, compiled with the same replacements.
const host=(root:Parameters<typeof LayerNode.tagged>[0],replacements:LayerNode.Replacements)=>LayerNode.compile(
  LayerNode.group(LayerNode.tagged(root,global,replacements)),{replacements});
const read=<S,I>(context:Context.Context<never>,key:Context.Key<I,S>):S=>{
  const value=Context.getOrUndefined(key)(context);
  if(value===undefined)throw Error('Host context is missing a service');
  return value;
};
const noLocation=()=>Effect.die(Error('No location boots in a host-context fixture'));

test('the 2.6 host context exposes the decorated Session, so location plugin contexts reach admission',async()=>{
  const root=await scratch('session-host-context');
  const bridge:NativeAdmissionBridge={awaitReady:async()=>{},authorize:async()=>{throw Error('No admission in a host-context fixture');},
    recheck:async()=>{},release:async()=>{},sealPrompt:async()=>({}),verifyAccepted:async()=>{},registerShellJob:async()=>{},
    sealSynthetic:async()=>({}),deferContinuation:async()=>{},hold:async()=>{},releaseHold:async()=>{},isHeld:async()=>false};
  const gates=createAdmissionGates({bridge,nativePlugins:new Map(),executeOwned:()=>Effect.die('No tool execution')});
  // A global consumer resolves Session.node through the replacement: the decorated service.
  class Probe extends Context.Service<Probe,{readonly session:Session.Interface}>()('DevRyan/Test/SessionProbe'){}
  const probe=Node.makeGlobalNode({service:Probe,deps:[Session.node],layer:Layer.effect(Probe,Effect.map(Session.Service,session=>({session})))});
  // The host substitutes these two with its own location map (`buildLocationServiceMap`); nothing here boots a location.
  const replacements=[isolated(root),Instance.node.mock({provide:()=>noLocation}),
    LocationServiceMap.node.mock({get:()=>Layer.unwrap(noLocation())}),...gates.overrides];
  try{
    const result=await Effect.runPromise(Effect.scoped(Effect.gen(function*(){
      const context=yield* Layer.build(host(LayerNode.group([Session.node,probe]),replacements));
      const exposed=read(context,Session.Service),decorated=read(context,Probe).session;
      // The plugin host (`PluginHost.makeFactory`) and every other location service read this one.
      return {same:exposed===decorated,removal:yield* Effect.promise(()=>runWithHostRefusal(()=>Effect.runPromise(
        exposed.remove(SessionSchema.ID.make('ses_host_context')))))};
    })));
    expect(result.same).toBe(true);
    expect(result.removal.ok).toBe(false);
    if(result.removal.ok)throw Error('Undecorated Session removed a session');
    expect(result.removal.refusal.code).toBe('native_owned_lifecycle_required');
  }finally{await fs.rm(root,{recursive:true,force:true});}
});

test('the 2.6 host context exposes the seeded, decorated Credential to location graphs',async()=>{
  const state=await scratch('credential-host-context');
  const directory=path.join(state,'project');await fs.mkdir(directory);
  const snapshot:NativeConfigurationSnapshot={schema:1,revision:1,sourceStamp:'a'.repeat(64),digest:'b'.repeat(64),registrationManifestDigest:'c'.repeat(64),locations:[{
    directory,configuration:{providers:{}},skills:[],instructions:[],textReferences:[],aliases:[],activePlugins:[],
    compatibility:{legacy:{},agents:{},commands:{},slim:{},mcp:{}},requiredCatalogs:{agents:[],plugins:[],tools:[],models:[],skills:[],commands:[],mcp:[]}}]};
  let bootstraps=0,seededThrough:Credential.Interface|undefined;
  const factory=createControllerIntegrations({controllerInstanceID:'controller-host-context',configurationSnapshot:snapshot,
    registrationOrigin:{kind:'native',id:'devryan.remote-mcp',manifestDigest:'c'.repeat(64),capabilities:['network']},reviewedConfigurationOrigins:new Map(),
    isBound:()=>false,isExecutionReady:()=>false,rpc:async()=>{throw Error('No controller RPC in a host-context fixture');},
    executeOwnedFallback:invocation=>invocation.executeNative(),authorizeMcpCall:(_i,_b,a)=>a,
    bootstrapCredentials:()=>Effect.gen(function*(){bootstraps++;seededThrough=yield* Credential.Service;yield* Database.Service;yield* KV.Service;})});
  class Probe extends Context.Service<Probe,{readonly credential:Credential.Interface}>()('DevRyan/Test/CredentialProbe'){}
  const probe=Node.makeGlobalNode({service:Probe,deps:[Credential.node],layer:Layer.effect(Probe,Effect.map(Credential.Service,credential=>({credential})))});
  const replacements=[isolated(state),...factory.overrides];
  const location=Schema.decodeUnknownSync(Location.Info)({directory,project:{id:'global',directory,canonical:directory}});
  try{
    const result=await Effect.runPromise(Effect.scoped(Effect.gen(function*(){
      const context=yield* Layer.build(host(LayerNode.group([Credential.node,Integration.node,KV.node,Database.node,probe]),replacements));
      // A location graph standing on that host: Credential is borrowed, never rebuilt.
      const child=yield* Layer.build(LayerNode.compileChild(Integration.node,{host:{tag:global,context,replacements}}))
        .pipe(Effect.provideService(Location.Service,location));
      return {exposed:read(context,Credential.Service),decorated:read(context,Probe).credential,
        borrowed:Context.getOrUndefined(Integration.Service)(child)!==undefined};
    })));
    expect(result.borrowed).toBe(true);
    expect(result.exposed).toBe(result.decorated);
    // Seeding still writes through the original store, before any consumer sees the decoration.
    expect(bootstraps).toBe(1);
    expect(seededThrough).toBeDefined();
    expect(seededThrough).not.toBe(result.decorated);
  }finally{await factory.close();await fs.rm(state,{recursive:true,force:true});}
});
