import {createHash} from 'node:crypto';
import fs from 'node:fs/promises';
import path from 'node:path';
import {isBuiltin} from 'node:module';
import {fileURLToPath} from 'node:url';
import {REVIEWED_AST_ASSET_SHA256} from '../packages/web/server/lib/opencode/runtime-host/reviewed-ast-asset.js';
import {rewriteReviewedBrowser} from '../packages/web/server/lib/opencode/runtime-host/reviewed-browser-transform.js';
import {rewriteReviewedImagegen,rewriteReviewedImagegenDebug} from '../packages/web/server/lib/opencode/runtime-host/reviewed-imagegen-transform.js';
import {rewriteReviewedDocumentReader} from '../packages/web/server/lib/opencode/runtime-host/reviewed-document-transform.js';
const hash=bytes=>createHash('sha256').update(bytes).digest('hex');
const resolvePinnedJsonc=async resolved=>{
 const packageRoot=path.resolve(path.dirname(resolved),'../..');
 const packagePath=path.join(packageRoot,'package.json'),packageBytes=await fs.readFile(packagePath);
 const info=JSON.parse(packageBytes.toString('utf8'));
 if(info.name!=='jsonc-parser'||info.version!=='3.3.1'||info.main!=='./lib/umd/main.js'||info.module!=='./lib/esm/main.js'
  ||resolved!==path.join(packageRoot,'lib/umd/main.js'))throw new Error('Pinned JSONC module resolution changed');
 const modulePath=path.join(packageRoot,'lib/esm/main.js');
 if(await fs.realpath(modulePath)!==modulePath)throw new Error('Pinned JSONC module escaped package');
 return {modulePath,packagePath,packageBytes};
};
export const NATIVE_ASSET_SOURCE_SHA=Object.freeze({pty:'5902fc8958dfa8b535a1c048af6f6a9140656d06d642dbbfb32a70136364a86c',photon:'d60656705f0d59baa79e36b0381eb023f1864eeb57e92956cf21dcd9fb8f879f'});
export const NATIVE_WINDOWS_PTY_SOURCE_SHA256='de09f06dfb42eda5e2bf7ca473049dae2311775405260ad7703720b1d1f71548';
/** Windows has no approved persistent PTY. Refuse before resolving a command,
 * creating an installation directory, or reading an environment override. */
export function rewriteUnavailableNativePty(source) {
 if(hash(source)!==NATIVE_WINDOWS_PTY_SOURCE_SHA256)throw new Error('Pinned native PTY resolver changed');
 return 'async function resolveBinary(){throw new Error("native_pty_platform_unsupported");}\nexport {resolveBinary};\n';
}
/** Build-only transformations require the exact pinned bytes before rewriting. */
export function rewriteNativeAsset(kind,source,{assetPath,assetSha256}={}) {
 if(!Object.hasOwn(NATIVE_ASSET_SOURCE_SHA,kind)||hash(source)!==NATIVE_ASSET_SOURCE_SHA[kind]) throw new Error('Pinned native asset resolver changed');
 if(kind==='pty') {
  if(typeof assetPath!=='string'||!assetPath.startsWith('/')||!/^b1d093db7b4673a33c2e4e1c4887ea6559c86111033522ffec53620a2452ee09$/.test(assetSha256)) throw new Error('Pinned native PTY asset changed');
  return `import embedded from ${JSON.stringify(assetPath)} with {type:'file'};\nconst pty_binding_default={path:embedded,version:'0.6.1',sha256:${JSON.stringify(assetSha256)}};\nexport {pty_binding_default};\n`;
 }
 const original="const path = require('path').join(__dirname, 'photon_rs_bg.wasm');";
 const text=Buffer.from(source).toString('utf8');
 if(text.split(original).length!==2) throw new Error('Pinned native Photon resolver changed');
 return text.replace(original,"const path = globalThis.__OPENCODE_PHOTON_WASM_PATH;\nif (typeof path !== 'string' || !path) throw new Error('Native embedded Photon WASM unavailable');");
}

/** OpenCode 2.0.26 removed the default external-directory ask from Agent.Info.default.
 * Restore the 2.0.24 rule at its original position so later agent rules still win. */
export const NATIVE_AGENT_DEFAULTS_SOURCE_SHA256='6c3a4606350a77c603b4f26413c9f11f0275b6be5296d88e92f447e191e951fa';
export function rewriteNativeAgentDefaults(source) {
 const text=Buffer.from(source).toString('utf8'),anchor='            { action: "*", resource: "*", effect: "allow" },\n';
 if(hash(source)!==NATIVE_AGENT_DEFAULTS_SOURCE_SHA256||text.split(anchor).length!==2) throw new Error('Pinned native agent defaults changed');
 return text.replace(anchor,anchor+'            { action: "external_directory", resource: "*", effect: "ask" },\n');
}
export const NATIVE_PHOTON_WORKER_SOURCE_SHA256='5ae28d11670d8734ac90c5423ce4308b8302991826fc3aeb37df68b3b16e2a9d';
/** 2.2.0 resizes images in a worker thread that loads Photon outside the sealed
 * WASM resolver, from a file a compiled bundle does not contain. Keep the reviewed
 * main-thread Photon path, which never logs its worker fallback to stdout. */
export function rewriteNativePhotonWorker(source) {
 const text=Buffer.from(source).toString('utf8'),anchor='  let useWorker = true;\n';
 if(hash(source)!==NATIVE_PHOTON_WORKER_SOURCE_SHA256||text.split(anchor).length!==2) throw new Error('Pinned native Photon worker changed');
 return text.replace(anchor,'  let useWorker = false;\n');
}
export const REVIEWED_AST_FILENAME='DevRyan-ast-grep-darwin-arm64';

/** Build-only original closure; none of these paths are runtime search roots. */
export async function prepareReviewedNativeInputs(repository,{target='darwin-arm64'}={}) {
 const root=path.join(repository,'packages/web/runtime/reviewed-inputs');
 const inputFiles=new Map();
 // Resolve declared workspace roots before entering Bun.build's callback.
 // Bun 1.3.14 can lose an uncached workspace symlink lookup inside nested builds.
 const workspaceResolutions=new Map();
 const manifests=[path.join(repository,'package.json'),...(await fs.readdir(path.join(repository,'packages'),{withFileTypes:true}))
  .filter(entry=>entry.isDirectory()).map(entry=>path.join(repository,'packages',entry.name,'package.json'))];
 for(const manifestPath of manifests){
  const bytes=await fs.readFile(manifestPath).catch(error=>{if(error.code==='ENOENT')return null;throw error;});
  if(!bytes)continue;const info=JSON.parse(bytes.toString('utf8')),directory=path.dirname(manifestPath),resolved=new Map();
  inputFiles.set(manifestPath,hash(bytes));
  for(const [name,version] of Object.entries(info.dependencies??{})){
   if(typeof version!=='string'||name.startsWith('@types/'))continue;
   const packagePath=path.join(directory,'node_modules',name,'package.json');
   const packageBytes=await fs.readFile(packagePath),metadata=JSON.parse(packageBytes.toString('utf8'));
   inputFiles.set(await fs.realpath(packagePath),hash(packageBytes));
   if(version.startsWith('workspace:'))for(const subpath of Object.keys(metadata.exports??{})){
    if(!subpath.startsWith('./')||subpath.includes('*'))continue;
    const specifier=name+subpath.slice(1);resolved.set(specifier,Bun.resolveSync(specifier,directory));
   }
   // Packages exposing subpaths only have no root import to pre-resolve.
   if(metadata.exports&&typeof metadata.exports==='object'&&!Array.isArray(metadata.exports)
    &&Object.keys(metadata.exports).some(key=>key.startsWith('.'))&&!Object.hasOwn(metadata.exports,'.'))continue;
   try{resolved.set(name,Bun.resolveSync(name,directory));}
   catch{/* Some SDKs advertise an absent root entry; an actual root import still fails in the build callback. */}
  }
  workspaceResolutions.set(directory,resolved);
 }
 inputFiles.set(path.join(repository,'bun.lock'),hash(await fs.readFile(path.join(repository,'bun.lock'))));
 const jsoncMain=Bun.resolveSync('jsonc-parser',path.join(repository,'packages/web'));
 const jsonc=await resolvePinnedJsonc(jsoncMain);
 inputFiles.set(jsonc.packagePath,hash(jsonc.packageBytes));
 const read=async relative=>{
  const absolute=path.resolve(root,relative);
  if(!absolute.startsWith(root+path.sep)||(await fs.realpath(absolute))!==absolute)throw new Error('Reviewed input escaped its closure');
  const bytes=await fs.readFile(absolute);inputFiles.set(absolute,hash(bytes));return bytes;
 };
 const manifest=JSON.parse((await read('manifest.json')).toString('utf8'));
 const versions={'ast-grep-0.45.3':'0.45.3','jsdom-30.1.1':'30.1.1','imagegen-0.1.12':'0.1.12'};
 if(manifest.schema!==1||!Array.isArray(manifest.inputs)||manifest.inputs.length!==3)throw new Error('Reviewed input manifest changed');
 const seen=new Set();
 for(const input of manifest.inputs){
  if(!Object.hasOwn(versions,input.id)||versions[input.id]!==input.version||seen.has(input.id)||!Array.isArray(input.files))throw new Error('Reviewed input manifest changed');
  seen.add(input.id);const paths=new Set();
  for(const file of input.files){
   if(typeof file.path!=='string'||path.isAbsolute(file.path)||file.path.split(/[\\/]/).some(part=>part==='..'||part==='')||paths.has(file.path))throw new Error('Reviewed input path invalid');
   paths.add(file.path);const bytes=await read(`${input.id}/${file.path}`);
   if(bytes.length!==file.size||hash(bytes)!==file.sha256)throw new Error(`Reviewed input bytes changed: ${input.id}/${file.path}`);
  }
 }
 await read('README.md');await read('jsdom-30.1.1/node_modules/jsdom/lib/api.d.ts');
 const graph=JSON.parse((await read('jsdom-30.1.1/resolutions.json')).toString('utf8'));
 if(graph.schema!==1||!Array.isArray(graph.edges))throw new Error('Reviewed DOM resolution graph invalid');
 const resolutions=new Map();
 for(const edge of graph.edges){
  const importer=path.resolve(root,'jsdom-30.1.1',edge.importer),target=path.resolve(root,'jsdom-30.1.1',edge.target);
  if(!inputFiles.has(importer)||!inputFiles.has(target)||typeof edge.specifier!=='string'||edge.specifier.startsWith('.')||edge.specifier.startsWith('/'))throw new Error('Reviewed DOM resolution graph invalid');
  const key=importer+'\0'+edge.specifier;
  if(resolutions.has(key)&&resolutions.get(key)!==target)throw new Error('Reviewed DOM resolution graph conflict');
  resolutions.set(key,target);
 }
 const imagegenPath=path.join(root,'imagegen-0.1.12/dist/index.js'),imagegenOriginal=await read('imagegen-0.1.12/dist/index.js');
 const imagegen=rewriteReviewedImagegen(imagegenOriginal);
 const imagegenDebugPath=path.join(root,'imagegen-0.1.12/node_modules/debug@4.4.3/src/node.js');
 const imagegenDebugOriginal=await fs.readFile(imagegenDebugPath),imagegenDebug=rewriteReviewedImagegenDebug(imagegenDebugOriginal);
 const imagegenGraph=JSON.parse((await read('imagegen-0.1.12/resolutions.json')).toString('utf8'));
 if(imagegenGraph.schema!==1||!Array.isArray(imagegenGraph.edges))throw Error('Reviewed image dependency graph invalid');
 for(const edge of imagegenGraph.edges){
  const importer=path.resolve(root,'imagegen-0.1.12',edge.importer),target=path.resolve(root,'imagegen-0.1.12',edge.target);
  if(!inputFiles.has(importer)||!inputFiles.has(target)||typeof edge.specifier!=='string')throw Error('Reviewed image dependency graph invalid');
  if(edge.specifier.startsWith('.')||edge.specifier.startsWith('/'))continue;
  const key=importer+'\0'+edge.specifier;if(resolutions.has(key)&&resolutions.get(key)!==target)throw Error('Reviewed image dependency graph conflict');resolutions.set(key,target);
 }
 const documentPath=path.join(repository,'packages/web/server/default-config/plugins/devryan-document-reader.mjs');
 if(await fs.realpath(documentPath)!==documentPath)throw new Error('Reviewed document input escaped repository');
 const documentOriginal=await fs.readFile(documentPath),document=rewriteReviewedDocumentReader(documentOriginal);
 inputFiles.set(documentPath,hash(documentOriginal));
 const documentDeclaration=documentPath.replace(/\.mjs$/,'.d.mts');inputFiles.set(documentDeclaration,hash(await fs.readFile(documentDeclaration)));
 const browserPath=path.join(repository,'packages/web/server/default-config/plugins/devryan-browser.mjs');
 if(await fs.realpath(browserPath)!==browserPath)throw new Error('Reviewed browser input escaped repository');
 const browserOriginal=await fs.readFile(browserPath),browser=rewriteReviewedBrowser(browserOriginal);inputFiles.set(browserPath,hash(browserOriginal));
 const browserDeclaration=browserPath.replace(/\.mjs$/,'.d.mts');inputFiles.set(browserDeclaration,hash(await fs.readFile(browserDeclaration)));


 const astPath=path.join(root,'ast-grep-0.45.3/cli-darwin-arm64',REVIEWED_AST_FILENAME);
 if(inputFiles.get(astPath)!==REVIEWED_AST_ASSET_SHA256)throw new Error('Reviewed AST asset changed');
 const jsdomPath=path.join(root,'jsdom-30.1.1/node_modules/jsdom/lib/jsdom/utils.js');
 const jsdomOriginal=await fs.readFile(jsdomPath);
 if(hash(jsdomOriginal)!=='4c7ec122e932214b83ded95bbe904c392b4b8553a5b9b83ffb8d3d755e43d3d4')throw new Error('Reviewed JSDOM optional resolver changed');
 const canvasOriginal='try {\n  exports.Canvas = require("canvas");\n} catch {\n  exports.Canvas = null;\n}';
 const jsdomText=jsdomOriginal.toString('utf8');
 if(jsdomText.split(canvasOriginal).length!==2)throw new Error('Reviewed JSDOM optional resolver changed');
 const jsdomContents=jsdomText.replace(canvasOriginal,'exports.Canvas = null;');
 const stylePath=path.join(root,'jsdom-30.1.1/node_modules/jsdom/lib/jsdom/living/css/helpers/computed-style.js');
 const styleOriginal=await fs.readFile(stylePath);
 if(hash(styleOriginal)!=='3cb3007707b27a4d8ea8e78d790925f74ae0d805e2a7110c43d29db0669d12d0')throw new Error('Reviewed DOM stylesheet loader changed');
 const styleLoader='const defaultStyleSheet = fs.readFileSync(\n  path.resolve(__dirname, "../../../browser/default-stylesheet.css"),\n  { encoding: "utf-8" }\n);';
 const styleText=styleOriginal.toString('utf8');
 if(styleText.split(styleLoader).length!==2)throw new Error('Reviewed DOM stylesheet loader changed');
 const stylesheet=(await read('jsdom-30.1.1/node_modules/jsdom/lib/jsdom/browser/default-stylesheet.css')).toString('utf8');
 const styleReplacement='const defaultStyleSheet = '+JSON.stringify(stylesheet)+';';
 const styleContents=styleText.replace(styleLoader,styleReplacement);
 const xhrPath=path.join(root,'jsdom-30.1.1/node_modules/jsdom/lib/jsdom/living/xhr/XMLHttpRequest-impl.js');
 const xhrOriginal=await fs.readFile(xhrPath);
 if(hash(xhrOriginal)!=='6fd6e204c59a0fe05fa93e48553efde0d9603f7df525d8432a3261fa77e7f6f7')throw new Error('Reviewed DOM sync XHR resolver changed');
 const xhrText=xhrOriginal.toString('utf8'),xhrResolver='const syncWorkerFile = require.resolve("./xhr-sync-worker.js");',xhrCall='syncWorker = new Worker(syncWorkerFile);';
 if(xhrText.split(xhrResolver).length!==2||xhrText.split(xhrCall).length!==2)throw new Error('Reviewed DOM sync XHR resolver changed');
 // Parsing HTML does not use XHR. Keep the original resolver at the actual
 // worker request; source-denied hosts have no approved sync-XHR capability.
 const xhrContents=xhrText.replace(xhrResolver,'').replace(xhrCall,'syncWorker = new Worker(require.resolve("./xhr-sync-worker.js"));');
 const transforms=[{path:path.relative(repository,imagegenPath),sha256:imagegen.sourceSHA256,outputSha256:imagegen.outputSHA256,reason:'original-image-generation-owned-credential-network-worker',steps:imagegen.transforms},
  {path:path.relative(repository,imagegenDebugPath),sha256:hash(imagegenDebugOriginal),outputSha256:hash(imagegenDebug),reason:'captured-optional-color-helper-absent'},
  {path:path.relative(repository,browserPath),sha256:browser.sourceSHA256,outputSha256:browser.outputSHA256,reason:'production-browser-owned-io',steps:browser.transforms},
  {path:path.relative(repository,documentPath),sha256:document.sourceSHA256,outputSha256:document.outputSHA256,reason:'production-document-owned-io',steps:document.transforms},
  {path:path.relative(repository,jsdomPath),sha256:hash(jsdomOriginal),outputSha256:hash(jsdomContents),reason:'captured-optional-canvas-absent',steps:[{id:'sealed-jsdom-optional-canvas',originalSHA256:hash(canvasOriginal),outputSHA256:hash('exports.Canvas = null;')}]},
  {path:path.relative(repository,stylePath),sha256:hash(styleOriginal),outputSha256:hash(styleContents),reason:'embed-exact-original-dom-stylesheet',steps:[{id:'sealed-jsdom-stylesheet',originalSHA256:hash(styleLoader),outputSHA256:hash(styleReplacement)}]}];
 transforms.push({path:path.relative(repository,jsoncMain),sha256:hash(await fs.readFile(jsoncMain)),outputSha256:hash(await fs.readFile(jsonc.modulePath)),reason:'pinned-jsonc-original-esm-module-resolution'},
  {path:path.relative(repository,xhrPath),sha256:hash(xhrOriginal),outputSha256:hash(xhrContents),reason:'compiled-dom-sync-xhr-lazy-original-worker-resolver'});
 return {inputFiles,resolutions,workspaceResolutions,rewrites:new Map([[imagegenPath,imagegen.contents],[imagegenDebugPath,imagegenDebug],[jsdomPath,jsdomContents],[stylePath,styleContents],[xhrPath,xhrContents],[documentPath,document.contents],[browserPath,browser.contents]]),virtualModules:new Map([[ABSENT_XXHASH_MODULE,ABSENT_XXHASH_SOURCE]]),transforms,
  provenance:manifest.inputs.map(({id,version,sourceKind,sourceLocation,license})=>({id,version,sourceKind,sourceLocation,license})),
  ast:{source:astPath,path:REVIEWED_AST_FILENAME,sha256:REVIEWED_AST_ASSET_SHA256}};
}

/** Effect 4.1's NodeWS is `export * from "ws"`. Under Bun `ws` is a built-in module, so
 * it stays an external import, and Bun 1.4.4 bundles a star re-export of a built-in to
 * nothing (`exports_NodeWS`/`ws3` is not defined): every bundled WebSocket server and
 * client constructor would throw. Name the built-in's exports instead; Effect 4.0.6
 * imported the same built-in directly. The pinned source must be the reviewed one. */
export const EFFECT_NODE_WS_SOURCE_SHA256='61d5d8930e368717789d792ca24b735401e5e31d6470e0c5c42540d0d1ed20cf';
export const isEffectNodeWsSource=file=>/@effect[\\/]platform-node-shared[\\/]dist[\\/]NodeWS\.js$/.test(file);
export function rewriteEffectNodeWs(source) {
 if(hash(source)!==EFFECT_NODE_WS_SOURCE_SHA256)throw new Error('Pinned Effect NodeWS source changed');
 return 'export { CLOSED, CLOSING, CONNECTING, OPEN, createWebSocketStream, extension, Receiver, Sender, Server, subprotocol, WebSocket, WebSocketServer } from "ws";\n';
}

/** OpenCode 2.6's server imports the `@effect/platform-node` barrel, which re-exports
 * NodeRedis, so `@redis/client` enters the linked graph. Its `digest()` helper imports the
 * optional peer `@node-rs/xxhash` lazily and reports its absence; DevRyan installs no such
 * package and never uses Redis. The reviewed graph resolves that one import, from the pinned
 * source only, to a module that fails the way a missing package does. */
export const REDIS_DIGEST_SOURCE_SHA256='a04fc03ab1778527ba4b65bdfa5750ac9b9b6686fc572011cf07c244cbf3251b';
export const ABSENT_XXHASH_MODULE='devryan:reviewed-absent-node-rs-xxhash';
export const ABSENT_XXHASH_SOURCE='throw Object.assign(new Error("Cannot find package \'@node-rs/xxhash\'"),{code:"ERR_MODULE_NOT_FOUND"});\n';
const isRedisDigestSource=file=>/@redis[\\/]client[\\/]dist[\\/]lib[\\/]utils[\\/]digest\.js$/.test(file);
async function absentOptionalPeer(event,transforms){
 if(event.path!=='@node-rs/xxhash'||!isRedisDigestSource(event.importer))return undefined;
 const source=await fs.readFile(event.importer);
 if(hash(source)!==REDIS_DIGEST_SOURCE_SHA256)throw new Error('Pinned Redis digest source changed');
 const relative=path.relative(path.resolve(path.dirname(fileURLToPath(import.meta.url)),'..'),await fs.realpath(event.importer));
 if(transforms&&!transforms.some(row=>row.path===relative))transforms.push({path:relative,sha256:REDIS_DIGEST_SOURCE_SHA256,
  outputSha256:REDIS_DIGEST_SOURCE_SHA256,reason:'captured-optional-xxhash-absent',steps:[{id:'sealed-redis-optional-xxhash',outputSHA256:hash(ABSENT_XXHASH_SOURCE)}]});
 return {path:ABSENT_XXHASH_MODULE,namespace:'devryan-reviewed'};
}

/** Resolves only explicit modules and exact reviewed rewrite paths. */
export function reviewedNativeInputPlugin({rewrites,virtualModules,inputFiles,resolutions,workspaceResolutions,transforms}) {
 return {name:'devryan-reviewed-static-inputs',setup(builder){
  // Workspace lock resolution must not substitute a different package for the captured nested closure.
  builder.onResolve({filter:/^[^./]/},async event=>{
   if(event.path.startsWith('devryan:reviewed-')){
    if(!virtualModules.has(event.path))throw new Error('Unknown reviewed build module');
    return {path:event.path,namespace:'devryan-reviewed'};
   }
   if(isBuiltin(event.path)||event.path.startsWith('bun:'))return {path:event.path,external:true};
   const absent=await absentOptionalPeer(event,transforms);if(absent)return absent;
   const importer=path.resolve(event.importer);
   const captured=['jsdom-30.1.1/node_modules','imagegen-0.1.12'].some(part=>importer.includes(path.sep+path.join('reviewed-inputs',part)+path.sep));
   if(captured){
    const resolved=resolutions.get(importer+'\0'+event.path);
    if(resolved)return {path:resolved};
    throw new Error('Reviewed DOM dependency outside captured closure');
   }
   // Bun 1.3.14 drops barrel namespace exports when a matching onResolve
   // callback falls through. Explicit default Bun resolution preserves the
   // actual locked package path and module identity without rewriting sources.
   const workspace=[...workspaceResolutions??[]].sort(([a],[b])=>b.length-a.length).find(([directory])=>importer.startsWith(directory+path.sep)
    &&!importer.slice(directory.length+1).split(path.sep).includes('node_modules'));
   const resolved=workspace?.[1].get(event.path)??Bun.resolveSync(event.path,path.dirname(event.importer));
   // Bun.resolveSync selects JSONC's UMD main, whose factory-scoped require
   // survives bundling. Use the same pinned original ESM entry Bun.build uses.
   return {path:event.path==='jsonc-parser'?(await resolvePinnedJsonc(resolved)).modulePath:resolved};
  });
  builder.onLoad({filter:/.*/,namespace:'devryan-reviewed'},event=>{
   const contents=virtualModules.get(event.path);if(contents===undefined)throw new Error('Unknown reviewed build module');
   return {contents,loader:'js'};
  });
  builder.onLoad({filter:/\.(?:mjs|js)$/},async event=>{
   const contents=rewrites.get(path.resolve(event.path));
   if(contents===undefined&&isEffectNodeWsSource(event.path))return {contents:rewriteEffectNodeWs(await fs.readFile(event.path)),loader:'js'};
   return contents===undefined?undefined:{contents,loader:'js'};
  });
 }};
}

/** Bun 1.3.14's generated ESM CommonJS shim needs a file-URL base. The
 * manifest-verified Node asset is imported from bytes, so only stdlib access
 * may use a fixed virtual base; runtime package/file resolution stays closed. */
export function rewriteSealedNodeRequire(source){
 const imports=[...source.matchAll(/import\s*\{\s*createRequire(?:\s+as\s+([A-Za-z_$][\w$]*))?\s*\}\s*from\s*["']node:module["'];?/g)];
 if(!imports.length||imports[0].index!==0)throw new Error('Pinned Node require shim import changed');
 const name=imports[0][1]??'createRequire',escaped=name.replace(/[.*+?^${}()|[\]\\]/g,'\\$&');
 const declaration=new RegExp(`var\\s+([A-Za-z_$][\\w$]*)\\s*=\\s*${escaped}\\(import\\.meta\\.url\\);`,'g');
 const matches=[...source.matchAll(declaration)];if(matches.length!==1)throw new Error('Pinned Node require shim declaration changed');
 const replacement=`var ${matches[0][1]}=(()=>{const original=${name}("file:///DevRyan-native-configuration.mjs");const check=id=>{if(typeof id!=="string"||!__devryanBuiltinRequire(id))throw new Error("native_configuration_external_require_denied");};const owned=id=>{check(id);return original(id);};owned.resolve=id=>{check(id);return original.resolve(id);};return owned;})();`;
 return `import {isBuiltin as __devryanBuiltinRequire} from "node:module";\n`+source.replace(matches[0][0],replacement);
}
