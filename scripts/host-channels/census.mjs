// The host-channel census (X5-0): what the recordings show the server actually
// uses of each channel, against the static inventory (research file 27 §2.1 and
// file 38's corrections), counted per channel:
//   stdio   launch modes, boot keys, command actions sent (of the protocol's actions),
//           frame kinds received, Claude frames
//   http    routes called (matched against the generated OpenCode route table), by
//           route class, and the permitted routes never called
//   events  event types received (of the projector's handled, pass-through and dropped types)
//   bridge  host-to-server methods called (of the controller sources' method names), with
//           the execution.native actions and their counts
//   writer  writer modes and frame types, confined helpers by program, SQL statements
//           (normalised text and counts, of the statements in the server's sources) and
//           file contracts seen
// The static side is read from the sources at census time, so it follows the code.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { getOpenCodeV2RouteClass, listOpenCodeV2KnownRoutes, matchOpenCodeV2Route } from '../../packages/web/server/lib/opencode/v2/route-policy.js';

const repository = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const server = path.join(repository, 'packages/web/server/lib/opencode');
const read = (file) => fs.readFileSync(path.join(server, file), 'utf8');
const count = (map, key, by = 1) => map.set(key, (map.get(key) ?? 0) + by);
const sorted = (map) => Object.fromEntries([...map].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)));

/** The static inventory, from the sources. */
export function staticInventory() {
  const protocol = read('runtime-host/native-process-protocol.js');
  const fieldsBlock = /const fields = \{([\s\S]*?)\};/.exec(protocol)?.[1] ?? '';
  const actions = [...fieldsBlock.matchAll(/(?:^|[{,\s])'?([a-z][a-z-]*)'?\s*:/g)].map((match) => match[1]);
  const events = read('v2/projection/events.js');
  const handled = [...events.matchAll(/\bon(?:Session|Assistant|Tool)\(\s*'([a-z][\w.-]*)'/g), ...events.matchAll(/handlers\.set\(\s*'([a-z][\w.-]*)'/g)].map((match) => match[1]);
  const setOf = (name) => { const body = new RegExp(`const ${name} = new Set\\(\\[([\\s\\S]*?)\\]\\)`).exec(events)?.[1] ?? ''; return [...body.matchAll(/'([a-z][\w.-]*)'/g)].map((match) => match[1]); };
  const hostSources = fs.readdirSync(path.join(server, 'runtime-host')).filter((name) => name.endsWith('.ts') && !name.endsWith('.d.ts') && !name.includes('.test.'));
  const methods = new Set();
  for (const name of hostSources) {
    const text = read(`runtime-host/${name}`);
    for (const match of text.matchAll(/'((?:native|execution\.native|integration|openai|provider|credential)\.[a-zA-Z0-9.-]*[a-zA-Z0-9-])'/g)) methods.add(match[1]);
    // A name composed in a template (`execution.native.${action}`) is a prefix: every method under it is in the sources.
    for (const match of text.matchAll(/`((?:native|execution\.native|integration|openai|provider|credential)\.(?:[a-zA-Z0-9-]+\.)*)\$\{/g)) methods.add(match[1]);
  }
  const routes = listOpenCodeV2KnownRoutes().map((route) => ({ method: route.method, template: route.template, class: getOpenCodeV2RouteClass(route.method, route.template) }));
  return {
    stdioActions: [...new Set(actions)].sort(),
    eventTypes: { handled: [...new Set(handled)].sort(), status: setOf('NATIVE_STATUS_TYPES').sort(), passThrough: setOf('PASS_THROUGH_TYPES').sort(), dropped: setOf('DROPPED_TYPES').sort() },
    bridgeMethods: [...methods].sort(),
    routes,
  };
}

const sessionPath = (template) => template;
const eventTypeOf = (record) => (record.data && typeof record.data === 'object' && typeof record.data.type === 'string' ? record.data.type : record.event ?? '(none)');
/** One SQL statement's text with whitespace collapsed. */
export const normaliseSql = (sql) => String(sql).replace(/\s+/g, ' ').trim();

/** Counts per channel over every process of every recording. */
export function censusOf(recordings, inventory = staticInventory()) {
  const stdio = { modes: new Map(), bootKeys: new Map(), actions: new Map(), outKinds: new Map(), claude: new Map() };
  const http = { routes: new Map(), unmatched: new Map(), classes: new Map() };
  const events = { types: new Map(), streams: 0 };
  const bridge = { methods: new Map(), executionActions: new Map(), statuses: new Map() };
  const writer = { modes: new Map(), frames: new Map(), helpers: new Map(), sql: new Map(), sqlDrivers: new Map(), files: new Map() };
  const processes = [];
  for (const recording of recordings) {
    for (const process of recording.processes) {
      const header = process.records.find((record) => record.kind === 'tap');
      processes.push({ argv: header?.argv?.[0] ? path.basename(header.argv[0]) : '(none)', records: process.records.length });
      for (const record of process.records) {
        if (record.channel === 'stdio') {
          if (record.kind === 'spawn') count(stdio.modes, record.mode);
          else if (record.kind === 'in') {
            const line = record.line ?? {};
            if (line.type === 'boot') for (const key of Object.keys(line)) count(stdio.bootKeys, key);
            else if (typeof line.action === 'string') count(stdio.actions, line.action);
            else if (line.action && typeof line.action === 'object') count(stdio.actions, `(one-shot ${typeof line.action.type === 'string' ? line.action.type : typeof line.action.kind === 'string' ? line.action.kind : 'input'})`);
            else if (typeof line.type === 'string') count(stdio.claude, `request:${line.type}`);
            else count(stdio.actions, '(unknown frame)');
          } else if (record.kind === 'out') {
            const line = record.line ?? {};
            const kind = line.type === 'bound' ? 'bound' : line.id === 'boot' ? 'boot-failure' : line.protocol === 1 && 'id' in line ? (line.ok === false ? 'reply:error' : 'reply:ok')
              : typeof line.type === 'string' ? `claude:${line.type}` : line.result !== undefined || line.receipt !== undefined ? 'one-shot result' : '(other)';
            if (kind.startsWith('claude:')) count(stdio.claude, kind); else count(stdio.outKinds, kind);
          }
        } else if (record.channel === 'http' && record.kind === 'request') {
          const match = matchOpenCodeV2Route(record.method, record.path);
          if (match.ok) {
            const key = `${match.route.method} ${sessionPath(match.route.template)}`;
            count(http.routes, key);
            count(http.classes, getOpenCodeV2RouteClass(match.route.method, match.route.template));
          } else count(http.unmatched, `${record.method} ${String(record.path).split('?')[0]}`);
        } else if (record.channel === 'events') {
          if (record.kind === 'open') events.streams += 1;
          else if (record.kind === 'event') count(events.types, eventTypeOf(record));
        } else if (record.channel === 'bridge' && record.kind === 'call') {
          count(bridge.methods, record.method ?? '(no method)');
          count(bridge.statuses, String(record.status));
          if (record.method?.startsWith('execution.native') && typeof record.params?.action === 'string') count(bridge.executionActions, record.params.action);
        } else if (record.channel === 'writer') {
          if (record.kind === 'spawn') count(writer.modes, record.mode);
          else if (record.kind === 'out') count(writer.frames, typeof record.line?.type === 'string' ? record.line.type : '(other)');
          else if (record.kind === 'helper') {
            const launcherAt = record.argv.findIndex((arg) => arg === '--');
            const program = launcherAt === -1 ? record.argv[0] : record.argv[launcherAt + 1];
            count(writer.helpers, path.basename(String(program ?? '(none)')));
          } else if (record.kind === 'sql') { count(writer.sql, `${record.method}: ${normaliseSql(record.sql)}`); count(writer.sqlDrivers, record.driver); }
          else if (record.kind === 'file') for (const [name, state] of Object.entries(record.files ?? {})) if (!state.absent) count(writer.files, `${record.phase} ${name}`);
        }
      }
    }
  }
  const usedRoutes = new Set(http.routes.keys());
  const permitted = inventory.routes.filter((route) => route.class !== 'deny');
  const typesSeen = new Set(events.types.keys());
  const knownTypes = new Set([...inventory.eventTypes.handled, ...inventory.eventTypes.status, ...inventory.eventTypes.passThrough, ...inventory.eventTypes.dropped]);
  const methodsSeen = new Set(bridge.methods.keys());
  return {
    recordings: recordings.length,
    processes,
    stdio: { modes: sorted(stdio.modes), bootKeys: sorted(stdio.bootKeys), actions: sorted(stdio.actions), outKinds: sorted(stdio.outKinds), claude: sorted(stdio.claude),
      actionsUsed: stdio.actions.size, actionsKnown: inventory.stdioActions.length, actionsNeverSent: inventory.stdioActions.filter((action) => !stdio.actions.has(action)),
      actionsNotInProtocol: [...stdio.actions.keys()].filter((action) => !inventory.stdioActions.includes(action) && !action.startsWith('(one-shot ')) },
    http: { routes: sorted(http.routes), classes: sorted(http.classes), unmatched: sorted(http.unmatched), routesUsed: usedRoutes.size, permittedRoutes: permitted.length,
      permittedNeverCalled: permitted.map((route) => `${route.method} ${route.template}`).filter((key) => !usedRoutes.has(key)).sort(),
      deniedCalled: inventory.routes.filter((route) => route.class === 'deny' && usedRoutes.has(`${route.method} ${route.template}`)).map((route) => `${route.method} ${route.template}`) },
    events: { streams: events.streams, types: sorted(events.types), typesSeen: typesSeen.size, typesKnown: knownTypes.size,
      handledNeverSeen: inventory.eventTypes.handled.filter((type) => !typesSeen.has(type)), unknownSeen: [...typesSeen].filter((type) => !knownTypes.has(type)).sort() },
    bridge: { methods: sorted(bridge.methods), executionActions: sorted(bridge.executionActions), statuses: sorted(bridge.statuses), methodsUsed: methodsSeen.size,
      methodsInSources: inventory.bridgeMethods.length, sourceMethodsNeverCalled: inventory.bridgeMethods.filter((method) => !methodsSeen.has(method) && !method.endsWith('.')),
      calledNotInSources: [...methodsSeen].filter((method) => !inventory.bridgeMethods.includes(method) && !inventory.bridgeMethods.some((prefix) => prefix.endsWith('.') && method.startsWith(prefix))).sort() },
    writer: { modes: sorted(writer.modes), frames: sorted(writer.frames), helpers: sorted(writer.helpers), sql: sorted(writer.sql), sqlStatements: writer.sql.size,
      sqlDrivers: sorted(writer.sqlDrivers), files: sorted(writer.files) },
  };
}

/** Short lines for the terminal. */
export function censusLines(census) {
  return [
    `census: ${census.recordings} recording(s), ${census.processes.length} tapped process(es)`,
    `  stdio   modes ${JSON.stringify(census.stdio.modes)}; ${census.stdio.actionsUsed} of ${census.stdio.actionsKnown} command actions sent; frames out ${JSON.stringify(census.stdio.outKinds)}; Claude ${JSON.stringify(census.stdio.claude)}`,
    `  http    ${census.http.routesUsed} routes called (${census.http.permittedRoutes} permitted); by class ${JSON.stringify(census.http.classes)}; unmatched ${Object.keys(census.http.unmatched).length}`,
    `  events  ${census.events.streams} stream(s); ${census.events.typesSeen} event types seen of ${census.events.typesKnown} known; unknown ${census.events.unknownSeen.length}`,
    `  bridge  ${census.bridge.methodsUsed} methods called (${census.bridge.methodsInSources} names in the controller sources); execution.native actions ${Object.keys(census.bridge.executionActions).length}`,
    `  writer  modes ${JSON.stringify(census.writer.modes)}; frames ${JSON.stringify(census.writer.frames)}; helpers ${Object.keys(census.writer.helpers).length}; ${census.writer.sqlStatements} distinct SQL statements`,
  ];
}
