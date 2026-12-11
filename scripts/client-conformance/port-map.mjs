// The port map (design file 29 §2.3): for each module family, the entry
// points the recorder wraps and the ports whose calls are effects and whose
// answers are inputs. Module paths are relative to the map file. Everything a
// family imports that the map does not name is inlined: part of the unit.
//
// {
//   "version": 1,
//   "families": [{
//     "name": "reducer",
//     "module": "<path of the module>",
//     "entries": [{ "export": "applyEvent", "draft": 0 },              // arg 0 is a draft: change set recorded
//                 { "export": "createDebouncer", "returns": "entry-object" },  // the result is wrapped even as plain data,
//                                                                    // and an async entry's resolved value too
//                 { "export": "selectors", "namespace": true }],     // package C26: an object export whose function
//     // members are entries of their own, `<export>.<member>` (a selectors object: `selectors.task(id)` a call, the
//     // selector it hands out engine code); its other members stay data. The census counts the members, not the object
//     // Every entry's result that holds engine code (a function, an object with methods or getters, an
//     // iterator, a thenable) is handed to the test wrapped: running it is an input of the family.
//     "state": "snapshotState",                                         // export called at case entry and end
//     // Stateful families (package C0e): their state is recorded at case entry, after every step and at case
//     // end, with the change set of every step, and seeded into a replay. Either or both of:
//     "store": "useSelectionStore",                                     // a zustand store export (getState,
//                                                                       // setState, subscribe): its actions, the
//                                                                       // test's setState and subscribe are steps,
//                                                                       // every notification an effect
//     "moduleState": { "bindings": ["records", "executor"],             // module-level bindings no export exposes,
//                      "reason": "..." },                               // read (and seeded) through the loader
//     // "stores": ["paginationStore"] in moduleState (package C16a): bindings among them that hold a zustand vanilla
//     // store (`createStore`): read as its `getState()`, seeded with `setState(state, true)`
//     "ports": [{ "module": "<path>", "exports": ["log"] }],             // may be another family's entry: also its input
//     // "atLoad": true on a port (package C16a): the family's module calls it only while it loads (`load.calls`); a
//     // call of it by test code is then no use of this family's port (no outside-chain, no port-no-line for it),
//     // while an engine call in a step is still its effect. It needs a reason.
//     // "members": ["getScopedSdkClient"] on a port of an object export (package C16c): the members the family uses;
//     // the test's own use of another member is no use of this family's port (no outside-chain, no port-no-line for
//     // it), and the family's engine reading another member flags its case `port-member-unlisted`. It needs a reason.
//     // "collections": true on a port (package C23): what it answers (a call's value, a member read of a port object it
//     // answered) that holds a function inside a Map or a Set is a port too: a plain object holding one is answered as a
//     // port object, and a Map or a Set read from it as a copy whose entries with behaviour are port objects (a function a
//     // port function), named `<port>[<index>]` by the entry's place, so what the engine calls there is an effect with an
//     // answer (the sync refs' child stores by directory, each with its getState). Without it such a read flags the case
//     // `port-collection-code`. Every family that lists the export must agree. It needs a reason.
//     "injected": [{ "entry": "connect", "arg": 0, "name": "sdk" },       // an object handed in is a port
//                  { "entry": "connect", "arg": 1, "key": "onEvent", "name": "onEvent" },
//                  { "entry": "Manager", "member": "configure", "arg": 0, "key": "onEvict", "name": "onEvict" }],
//     // `member`: a method of what the entry handed out (`Manager#1.configure(...)`), at any depth;
//     // `onlyFunction`: the argument is a port only when it is a function (setState's updater, not its partial);
//     // `plainAnswers`: its answers are data, never port objects (an updater's next state carries functions)
//     // `collections`: true on an injected item (package C30), as on a module port: what the object handed in holds or
//     // answers that keeps a function inside a Map or a Set is a port too (`<name>.<key>[<index>]`), so what the engine
//     // calls there is an effect with an answer (the child store manager handed to session actions' setActionRefs, its
//     // stores by directory). Without it such a read flags the case `port-collection-code`. It needs a reason.
//     // "wrapAnswers": true on a port or an injected item: what its calls resolve to is a port object too
//     // when it has behaviour (an SDK stream's `{ items: <async iterator> }`), one microtask later
//     "unorderedPorts": [{ "port": "...", "reason": "..." }],           // effect order not observable (waiver)
//     "allExports": true,                                               // every function export of the module is an entry,
//                                                                       // found at load time ("entries" only add specs)
//     "inline": [{ "export": "beginX", "reason": "..." }]               // with allExports: exports left unwrapped, each with a reason
//     "globalsAtLoad": { "names": ["window", "process"], "reason": "..." } // package C22: what the module's own body reads of
//     // these globals while it loads (whether they are there; of `process`, the members it reads, `process.env.HOME`) are
//     // load calls `{ port, key, answer }`, so a replay opens the module with the recording's answers; a read of `process`
//     // by the family's engine code in a step is no input the recorder takes, and flags its case `process-read`
//     "loadState": { "reason": "..." }                                  // package C23: a stateful family whose state its own
//     // load makes from its inputs (a persisted store hydrating a stored copy through its merge): the recorder writes the
//     // state the module's load left (`load.state`), and in file order a replay does not seed the first case when its
//     // recorded entry state is that state, so the engine's own load is judged by the first case's entry state
//     "partial": { "reason": "..." }                                    // package C27: a family of some entries of a module
//     // whose other code no family maps yet (the sync-context engine's pure selectors): the module's frames are not the
//     // family's engine code (the outside-chain detectors and the caller rule take them for code no family maps, so that
//     // code calling an entry is passed through), and the census judges the listed entries only. Entries only: no state
//     // (the module's state is its unmapped code's), no allExports.
//     "imports": [{ "specifier": "@/components/ui", "reason": "..." }] // package C32: the dynamic imports
//     // (`import("<specifier>")`, a string literal) the module's engine code makes: each is the port
//     // `import:<specifier>`, called with no arguments; its promise settles as an input of its own (`settle`), and
//     // the module namespace it answers is a port object one microtask later (as `wrapAnswers`), whose reads are
//     // `read` effects answered with what the namespace holds (a port of the module, or data). A dynamic import a
//     // family's engine code makes that it does not list flags its case `import-unlisted`; a read of an export that
//     // is no port and holds behaviour flags it `import-unmapped`.
//   }],
// A port may carry a "reason" (why it is a seam), and so may an entry.
//   "globals": { "fetch": { "wrapAnswers": true } }                     // answers wrapped as port objects
// }
import { createHash } from 'node:crypto';
import { existsSync, readFileSync, realpathSync } from 'node:fs';
import path from 'node:path';

const FAMILY_KEYS = new Set(['name', 'module', 'entries', 'state', 'store', 'moduleState', 'ports', 'injected', 'unorderedPorts', 'note', 'allExports', 'inline', 'globalsAtLoad', 'loadState', 'partial', 'imports']);
/** The globals a family may read while its module loads as load calls (package C22): `window` (a DOM global) and `process`. */
export const LOAD_GLOBALS = new Set(['window', 'process']);
const ENTRY_KEYS = new Set(['export', 'draft', 'returns', 'namespace', 'reason']);
const PORT_KEYS = new Set(['module', 'exports', 'wrapAnswers', 'atLoad', 'members', 'collections', 'reason']);
const INLINE_KEYS = new Set(['export', 'reason']);
const INJECTED_KEYS = new Set(['entry', 'member', 'arg', 'key', 'name', 'wrapAnswers', 'onlyFunction', 'plainAnswers', 'collections', 'reason']);
const IMPORT_KEYS = new Set(['specifier', 'reason']);
/** A dynamic import with a string literal specifier (package C32); the specifier is group 2. */
export const DYNAMIC_IMPORT = /\bimport\(\s*(["'])([^"'\\\n]+)\1\s*\)/g;
/** The port a family's dynamic import of `specifier` is (package C32). */
export const importPortName = (specifier) => `import:${specifier}`;
/**
 * A family module's source with each dynamic import of a string literal (`import("<specifier>")`) rewritten in place to
 * `<hook>("<specifier>", () => import("<specifier>"))` (package C32), on the line it was on, so line numbers hold. The
 * hook decides what the import is: a recorded port of the family that lists it, or the import itself.
 */
export function rewriteDynamicImports(source, hook) {
  return source.replace(DYNAMIC_IMPORT, (whole, _quote, specifier) => `${hook}(${JSON.stringify(specifier)}, () => ${whole})`);
}
const GLOBAL_PORTS = new Set(['fetch', 'WebSocket', 'EventSource', 'localStorage', 'sessionStorage', 'document', 'window', 'crypto', 'performance']);

/**
 * The naming rule for test code (docs/TESTING.md, a hard rule): a path,
 * relative to the repository, is test code when its file name is Bun's test
 * name (`name.test.ext`, `name_test.ext`, `name.spec.ext`, `name_spec.ext`)
 * or it lies under a `test`, `tests`, `__tests__` or `__mocks__` directory,
 * outside node_modules. The recorder takes a family entry call as the test's
 * only when its caller is test code; a test helper named otherwise is found
 * by the family command as an unclassified caller.
 */
export const TEST_PATH = /(?:[._](?:test|spec)\.[cm]?[jt]sx?$)|(?:(?:^|\/)(?:test|tests|__tests__|__mocks__)\/)/;
export const isTestPath = (relativePath) => !relativePath.split('/').includes('node_modules') && TEST_PATH.test(relativePath);

function fail(file, message) { throw new Error(`client-conformance port map ${path.basename(file)}: ${message}`); }
function onlyKeys(file, where, object, allowed) {
  if (!object || typeof object !== 'object' || Array.isArray(object)) fail(file, `${where} must be an object`);
  for (const key of Object.keys(object)) if (!allowed.has(key)) fail(file, `${where} has unknown member ${key}`);
}

/**
 * Reads and validates a port map. Returns `{ file, digest, families, globals,
 * modules }` with module paths resolved (real paths); `modules` maps a module
 * path to the wrapping it needs: `{ entries: Map(export -> {family, spec}),
 * ports: Map(export -> { name, families }), families: [names], all: null or
 * { family, inline: Set } }`: with `all`, every function export of the
 * module that is not listed and not inlined is an entry of that family with
 * a plain spec (the recorder finds the exports when it loads the module). An export
 * may be an entry of one family and a port of others: a call from those
 * families is their port call and the entry family's input.
 */
export function loadPortMap(file, { root } = {}) {
  const text = readFileSync(file, 'utf8');
  const map = JSON.parse(text);
  onlyKeys(file, 'the map', map, new Set(['version', 'families', 'globals', 'note']));
  if (map.version !== 1) fail(file, `version ${map.version} is not 1`);
  if (!Array.isArray(map.families)) fail(file, 'families must be a list');
  const base = path.dirname(realpathSync(file));
  const resolveModule = (relative, where) => {
    if (typeof relative !== 'string' || !relative) fail(file, `${where}: module must be a path`);
    const absolute = path.resolve(base, relative);
    if (!existsSync(absolute)) fail(file, `${where}: ${relative} does not exist`);
    return realpathSync(absolute);
  };
  const rel = (absolute) => path.relative(root ?? base, absolute).split(path.sep).join('/');
  const modules = new Map();
  const moduleEntry = (absolute) => {
    if (!modules.has(absolute)) modules.set(absolute, { entries: new Map(), ports: new Map(), families: [], all: null, partial: [] });
    return modules.get(absolute);
  };
  const names = new Set();
  const families = map.families.map((family, index) => {
    onlyKeys(file, `family ${index}`, family, FAMILY_KEYS);
    if (typeof family.name !== 'string' || !/^[a-z0-9][a-z0-9-]*$/.test(family.name)) fail(file, `family ${index}: name must be lower-case words`);
    if (names.has(family.name)) fail(file, `family ${family.name} is listed twice`);
    names.add(family.name);
    const where = `family ${family.name}`;
    const modulePath = resolveModule(family.module, where);
    const target = moduleEntry(modulePath);
    target.families.push(family.name);
    const entries = (family.entries ?? []).map((entry, entryIndex) => {
      onlyKeys(file, `${where} entry ${entryIndex}`, entry, ENTRY_KEYS);
      if (typeof entry.export !== 'string') fail(file, `${where} entry ${entryIndex}: export must be a name`);
      if (entry.draft !== undefined && !Number.isInteger(entry.draft)) fail(file, `${where} ${entry.export}: draft must be an argument index`);
      if (entry.returns !== undefined && entry.returns !== 'entry-object') fail(file, `${where} ${entry.export}: returns must be "entry-object"`);
      if (entry.namespace !== undefined && entry.namespace !== true) fail(file, `${where} ${entry.export}: namespace must be true when given`);
      if (entry.namespace === true && (entry.draft !== undefined || entry.returns !== undefined)) fail(file, `${where} ${entry.export}: a namespace takes no draft and no returns (its members are the entries)`);
      if (target.entries.has(entry.export)) fail(file, `${where} ${entry.export} is an entry of two families`);
      target.entries.set(entry.export, { family: family.name, spec: entry });
      return entry;
    });
    if (family.allExports !== undefined && family.allExports !== true) fail(file, `${where}: allExports must be true when given`);
    if (family.inline !== undefined && family.allExports !== true) fail(file, `${where}: inline needs allExports`);
    const inline = new Set();
    for (const [inlineIndex, item] of (family.inline ?? []).entries()) {
      onlyKeys(file, `${where} inline ${inlineIndex}`, item, INLINE_KEYS);
      if (typeof item.export !== 'string' || !item.export) fail(file, `${where} inline ${inlineIndex}: export must be a name`);
      if (typeof item.reason !== 'string' || !item.reason.trim()) fail(file, `${where} inline ${item.export}: a reason is required`);
      if (inline.has(item.export) || target.entries.has(item.export)) fail(file, `${where} inline ${item.export} is listed twice, or is also an entry`);
      inline.add(item.export);
    }
    if (family.allExports === true) {
      if (target.all) fail(file, `${where}: ${target.all.family} already takes every export of this module`);
      target.all = { family: family.name, inline };
    }
    if (entries.length === 0 && family.allExports !== true) fail(file, `${where} has no entries`);
    if (family.state !== undefined && typeof family.state !== 'string') fail(file, `${where}: state must be an export name`);
    if (family.store !== undefined && (typeof family.store !== 'string' || !/^[A-Za-z_$][\w$]*$/.test(family.store))) fail(file, `${where}: store must be an export name`);
    if (family.moduleState !== undefined) {
      onlyKeys(file, `${where} moduleState`, family.moduleState, new Set(['bindings', 'stores', 'reason']));
      const { bindings, stores, reason } = family.moduleState;
      if (!Array.isArray(bindings) || bindings.length === 0 || bindings.some((name) => typeof name !== 'string' || !/^[A-Za-z_$][\w$]*$/.test(name)) || new Set(bindings).size !== bindings.length) fail(file, `${where}: moduleState.bindings must be distinct identifiers`);
      if (stores !== undefined && (!Array.isArray(stores) || stores.length === 0 || stores.some((name) => !bindings.includes(name)) || new Set(stores).size !== stores.length)) fail(file, `${where}: moduleState.stores must be distinct names among its bindings`);
      if (typeof reason !== 'string' || !reason.trim()) fail(file, `${where}: moduleState needs a reason`);
    }
    if (family.state !== undefined && (family.store !== undefined || family.moduleState !== undefined)) fail(file, `${where}: state (an export) and store or moduleState are two ways to say the same: use one`);
    for (const [portIndex, port] of (family.ports ?? []).entries()) {
      onlyKeys(file, `${where} port ${portIndex}`, port, PORT_KEYS);
      const portPath = resolveModule(port.module, `${where} port ${portIndex}`);
      if (portPath === modulePath) fail(file, `${where}: a family cannot be its own port`);
      if (!Array.isArray(port.exports) || port.exports.length === 0) fail(file, `${where} port ${portIndex}: exports must be a list`);
      if (port.wrapAnswers !== undefined && typeof port.wrapAnswers !== 'boolean') fail(file, `${where} port ${portIndex}: wrapAnswers must be true or false`);
      if (port.reason !== undefined && (typeof port.reason !== 'string' || !port.reason.trim())) fail(file, `${where} port ${portIndex}: reason must be text`);
      if (port.atLoad !== undefined && port.atLoad !== true) fail(file, `${where} port ${portIndex}: atLoad must be true when given (the family's module calls the port only while it loads)`);
      if (port.atLoad === true && (typeof port.reason !== 'string' || !port.reason.trim())) fail(file, `${where} port ${portIndex}: an atLoad port needs a reason (why the module calls it only while it loads)`);
      if (port.members !== undefined && (!Array.isArray(port.members) || port.members.length === 0 || port.members.some((member) => typeof member !== 'string' || !member))) fail(file, `${where} port ${portIndex}: members must be a list of member names`);
      if (port.members !== undefined && (typeof port.reason !== 'string' || !port.reason.trim())) fail(file, `${where} port ${portIndex}: a port with members needs a reason (why the family uses only those)`);
      if (port.collections !== undefined && port.collections !== true) fail(file, `${where} port ${portIndex}: collections must be true when given (its answers' Maps and Sets of functions are ports)`);
      if (port.collections === true && (typeof port.reason !== 'string' || !port.reason.trim())) fail(file, `${where} port ${portIndex}: a port with collections needs a reason (what collection of functions it answers)`);
      const portTarget = moduleEntry(portPath);
      for (const name of port.exports) {
        if (typeof name !== 'string' || !name) fail(file, `${where} port ${portIndex}: export names must be strings`);
        if (!portTarget.ports.has(name)) portTarget.ports.set(name, { name: `module:${rel(portPath)}#${name}`, families: [], wrapAnswers: port.wrapAnswers === true, collections: port.collections === true, atLoad: [] });
        const entry = portTarget.ports.get(name);
        if (entry.families.includes(family.name)) fail(file, `${where}: port ${name} is listed twice`);
        if (port.atLoad === true) entry.atLoad.push(family.name);
        if (port.members !== undefined) { entry.members ??= {}; entry.members[family.name] = [...port.members]; }
        // One wrapper serves every family that lists the port, so they must agree on how its answers are seen.
        if (entry.wrapAnswers !== (port.wrapAnswers === true)) fail(file, `${where}: port ${name} is listed with another wrapAnswers by another family`);
        if (entry.collections !== (port.collections === true)) fail(file, `${where}: port ${name} is listed with another collections by another family`);
        entry.families.push(family.name);
      }
    }
    for (const [injectedIndex, injected] of (family.injected ?? []).entries()) {
      onlyKeys(file, `${where} injected ${injectedIndex}`, injected, INJECTED_KEYS);
      if (!entries.some((entry) => entry.export === injected.entry) && !(family.allExports === true && !inline.has(injected.entry)) && injected.entry !== family.store) fail(file, `${where} injected ${injectedIndex}: ${injected.entry} is not an entry`);
      if (injected.member !== undefined && (typeof injected.member !== 'string' || !injected.member)) fail(file, `${where} injected ${injectedIndex}: member must be a name`);
      if (injected.plainAnswers !== undefined && injected.plainAnswers !== true) fail(file, `${where} injected ${injectedIndex}: plainAnswers must be true when given (the port's answers are data, never port objects)`);
      if (injected.onlyFunction !== undefined && injected.onlyFunction !== true) fail(file, `${where} injected ${injectedIndex}: onlyFunction must be true when given (an argument that is no function is passed as it is)`);
      if (!Number.isInteger(injected.arg) || typeof injected.name !== 'string') fail(file, `${where} injected ${injectedIndex}: arg and name are required`);
      if (injected.wrapAnswers !== undefined && typeof injected.wrapAnswers !== 'boolean') fail(file, `${where} injected ${injectedIndex}: wrapAnswers must be true or false`);
      if (injected.collections !== undefined && injected.collections !== true) fail(file, `${where} injected ${injectedIndex}: collections must be true when given (its answers' Maps and Sets of functions are ports)`);
      if (injected.collections === true && (typeof injected.reason !== 'string' || !injected.reason.trim())) fail(file, `${where} injected ${injectedIndex}: an injected port with collections needs a reason (what collection of functions it holds)`);
      if (injected.collections === true && injected.plainAnswers === true) fail(file, `${where} injected ${injectedIndex}: collections and plainAnswers contradict each other (plain answers are never ports)`);
    }
    if (family.loadState !== undefined) {
      onlyKeys(file, `${where} loadState`, family.loadState, new Set(['reason']));
      if (typeof family.loadState.reason !== 'string' || !family.loadState.reason.trim()) fail(file, `${where}: loadState needs a reason`);
      if (family.store === undefined && family.moduleState === undefined) fail(file, `${where}: loadState needs a store or moduleState (the state a load leaves)`);
    }
    if (family.partial !== undefined) {
      onlyKeys(file, `${where} partial`, family.partial, new Set(['reason']));
      if (typeof family.partial.reason !== 'string' || !family.partial.reason.trim()) fail(file, `${where}: partial needs a reason`);
      if (family.allExports === true) fail(file, `${where}: partial takes some entries of a module; allExports takes all of them`);
      if (family.store !== undefined || family.moduleState !== undefined || family.state !== undefined || family.loadState !== undefined || family.globalsAtLoad !== undefined) fail(file, `${where}: a partial family is stateless: the module's state belongs to its code no family maps`);
      target.partial.push(family.name);
    }
    if (family.imports !== undefined) {
      if (!Array.isArray(family.imports) || family.imports.length === 0) fail(file, `${where}: imports must be a list`);
      const specifiers = new Set();
      for (const [importIndex, item] of family.imports.entries()) {
        onlyKeys(file, `${where} import ${importIndex}`, item, IMPORT_KEYS);
        if (typeof item.specifier !== 'string' || !item.specifier || /["'\\\n]/.test(item.specifier)) fail(file, `${where} import ${importIndex}: specifier must be the string the module imports`);
        if (typeof item.reason !== 'string' || !item.reason.trim()) fail(file, `${where} import ${item.specifier}: a reason is required`);
        if (specifiers.has(item.specifier)) fail(file, `${where}: import ${item.specifier} is listed twice`);
        if (family.partial !== undefined) fail(file, `${where}: a partial family lists no imports (its module's other code is no family's)`);
        specifiers.add(item.specifier);
      }
    }
    if (family.globalsAtLoad !== undefined) {
      onlyKeys(file, `${where} globalsAtLoad`, family.globalsAtLoad, new Set(['names', 'reason']));
      const { names: globalNames, reason } = family.globalsAtLoad;
      if (!Array.isArray(globalNames) || globalNames.length === 0 || globalNames.some((name) => !LOAD_GLOBALS.has(name)) || new Set(globalNames).size !== globalNames.length) fail(file, `${where}: globalsAtLoad.names must be distinct names among ${[...LOAD_GLOBALS].join(', ')}`);
      if (typeof reason !== 'string' || !reason.trim()) fail(file, `${where}: globalsAtLoad needs a reason`);
    }
    for (const waiver of family.unorderedPorts ?? []) {
      if (typeof waiver?.port !== 'string' || typeof waiver?.reason !== 'string' || !waiver.reason.trim()) fail(file, `${where}: every unordered port needs a reason`);
    }
    return { ...family, module: modulePath, relModule: rel(modulePath) };
  });
  for (const [, target] of modules) {
    for (const [name, port] of target.ports) {
      const entry = target.entries.get(name);
      if (entry && port.families.includes(entry.family)) fail(file, `family ${entry.family}: ${name} is its own entry and its own port`);
    }
    // Two families on one module: an allExports family would take the other's exports too.
    if (target.all && target.families.length > 1) fail(file, `family ${target.all.family} takes every export of a module another family also names`);
    // A partial family's module is mapped by its entries alone (package C27): no other family may claim the module's code.
    if (target.partial.length && target.families.length > target.partial.length) fail(file, `family ${target.partial[0]} is partial, so every family on its module must be`);
  }
  const globals = map.globals ?? {};
  onlyKeys(file, 'globals', globals, GLOBAL_PORTS);
  for (const [name, options] of Object.entries(globals)) onlyKeys(file, `global ${name}`, options, new Set(['wrapAnswers']));
  return { file, digest: `sha256:${createHash('sha256').update(text).digest('hex')}`, families, globals, modules };
}

/**
 * The entry an export of a mapped module is, or null: a listed entry, or with
 * `allExports` any export that is not inlined (`{ family, spec, implicit }`).
 * Whether it is a function is the caller's to check: only functions are wrapped.
 */
export function entryOf(target, exportName) {
  if (!target) return null;
  const listed = target.entries.get(exportName);
  if (listed) return { ...listed, implicit: false };
  if (target.all && exportName !== 'default' && !target.all.inline.has(exportName)) return { family: target.all.family, spec: { export: exportName }, implicit: true };
  return null;
}
