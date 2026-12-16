import { afterAll, beforeAll, expect, test } from 'bun:test';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { createSessionChangeHost } from '../../../../../harness-runtime/lib/session-changes-host.js';
import { sessionChangeObserves } from '../../../../../harness-runtime/lib/session-changes-tools.js';
import { changeRuntimes } from '../../../../../harness-runtime/test/change-runtimes.js';
import { changeKey, readLedgerStore } from '../../../../../harness-runtime/test/ledger-store-reader.js';
import { createNativeConsumerFixture } from '../../opencode/test-native-consumer-client.js';

// X2d-0 (OD-7): the host forwards to the runtime's observe only the events it
// acts on. Every event type the host receives is fed to a host (filtered) and
// to a bare runtime (unfiltered), each holding the same active call, and the
// call's stored state is compared after each event.

// Every OpenCode event type, from the SDK this server builds against (both
// generations), and the parts a part event can carry.
const sdkTypes = path.dirname(fileURLToPath(import.meta.resolve('@opencode-ai/sdk')));
const declared = async (file, union) => {
  const source = await fs.readFile(path.join(sdkTypes, file), 'utf8');
  const names = source.match(new RegExp(`^export type ${union} = ([^;]+);`, 'm'))?.[1].split('|').map(name => name.trim()) ?? [];
  return names.map((name) => {
    const block = source.match(new RegExp(`^export type ${name} = \\{([\\s\\S]*?)\\n\\};`, 'm'))?.[1] ?? '';
    return block.match(/^ {4}(?:type|status): "([^"]+)";/m)?.[1];
  }).filter(Boolean);
};
// Events DevRyan itself emits through the same journal path (publishEvent,
// emitSyntheticOpenCodeEvent), and one no producer emits.
const SYNTHETIC = ['session.changes.updated', 'session.plan.updated', 'session.status', 'session.updated', 'message.part.updated',
  'devryan:managed-orchestration-warning', 'devryan:primary-recovery', 'devryan:unknown'];

// Both are the product's change service in devryan-ledger (X2d-4): the host's, and a bare one.
const runtimes = changeRuntimes();
let base, directory, host, runtime, eventTypes, partTypes, toolStatuses;
beforeAll(async () => {
  eventTypes = [...new Set([...await declared('v2/gen/types.gen.d.ts', 'Event'), ...await declared('gen/types.gen.d.ts', 'Event'), ...SYNTHETIC])].sort();
  partTypes = [...new Set([...await declared('v2/gen/types.gen.d.ts', 'Part'), ...await declared('gen/types.gen.d.ts', 'Part')])].sort();
  toolStatuses = [...new Set([...await declared('v2/gen/types.gen.d.ts', 'ToolState'), ...await declared('gen/types.gen.d.ts', 'ToolState')])].sort();
  base = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-change-observe-')));
  directory = path.join(base, 'repo'); await fs.mkdir(directory);
  execFileSync('git', ['init', '-q'], { cwd: directory });
  host = createSessionChangeHost({ dataDirectory: path.join(base, 'host'), openCodeClient: createNativeConsumerFixture({ readFixture: async () => { throw new Error('unused'); } }) });
  runtime = runtimes.create({ directory: path.join(base, 'runtime') });
});
afterAll(async () => {
  await host?.drain(); await runtime?.drain(); await runtimes.close();
  if (base) await fs.rm(base, { recursive: true, force: true });
});

test('the corpus covers the SDK', () => {
  expect(eventTypes).toContain('session.deleted');
  expect(eventTypes).toContain('message.part.updated');
  expect(eventTypes).toContain('message.part.delta');
  expect(eventTypes.length).toBeGreaterThan(80);
  expect(partTypes).toContain('tool');
  expect(toolStatuses).toEqual(['completed', 'error', 'pending', 'running']);
});

test('the host forwards to observe exactly the events the runtime acts on', async () => {
  let n = 0, callID, sessionID;
  // A fresh active call in both, made after each event that settled or deleted it.
  const arm = async () => {
    sessionID = `ses_${++n}`; callID = `call_${n}`;
    const input = { directory, sessionID, messageID: `msg_${n}`, userMessageID: `user_${n}`, callID };
    await host.begin(input); await runtime.begin(input);
  };
  // The stored state of the armed call (null once deleted), read only after
  // the store's state ref moved: an ignored event writes nothing.
  const state = async (storage) => {
    const db = await readLedgerStore(path.join(storage, changeKey(directory)), path.join(storage, changeKey(directory), 'git')).catch(() => null);
    const op = await db?.get(`operations/${changeKey(`${sessionID}\0${callID}`)}.json`);
    return op ? op.state : null;
  };
  const stateRef = storage => fs.readFile(path.join(storage, changeKey(directory), 'git', 'refs', 'devryan', 'state'), 'utf8').catch(() => null);
  const tool = (status, info) => ({ sessionID, ...info ? { info: { id: sessionID } } : {},
    part: { type: 'tool', tool: 'bash', id: 'prt_1', sessionID, messageID: `msg_${n}`, callID, state: { status } } });
  // Every type with each shape of the fields observe reads, and a terminal
  // and a running tool part. The part event, session.deleted and a type no
  // producer emits also carry every part type and every tool status, with
  // and without info.
  const VARIED = ['message.part.updated', 'session.deleted', 'devryan:unknown'];
  const shapes = (type) => [
    {},
    { sessionID },
    { info: { id: sessionID } },
    { sessionID, info: { id: sessionID } },
    tool('running', false),
    tool('completed', false),
    ...!VARIED.includes(type) ? [] : [
      ...partTypes.filter(part => part !== 'tool').map(part => ({ sessionID, part: { type: part, id: 'prt_1', sessionID, messageID: `msg_${n}`, callID } })),
      ...toolStatuses.filter(status => !['running', 'completed'].includes(status)).map(status => tool(status, false)),
      ...toolStatuses.map(status => tool(status, true)),
    ],
  ];
  await arm();
  const hostStorage = path.join(base, 'host', 'harness', 'session-changes'), runtimeStorage = path.join(base, 'runtime');
  // What observe did: whether it wrote, the call's state if so, its rejection.
  const outcome = async (observe, storage) => {
    const ref = await stateRef(storage);
    const failure = await observe().then(() => null, error => error?.name ?? 'rejected');
    const wrote = await stateRef(storage) !== ref;
    return { wrote, state: wrote ? await state(storage) : 'pending', failure };
  };
  let compared = 0, forwarded = 0;
  const mismatches = [];
  for (const type of eventTypes) {
    const count = shapes(type).length;
    for (let index = 0; index < count; index++) {
      const event = { type, properties: shapes(type)[index] };
      const filtered = await outcome(() => host.observe(event, directory), hostStorage);
      const direct = await outcome(() => runtime.observe(event, directory), runtimeStorage);
      const acted = direct.wrote || direct.failure !== null;
      compared++; if (sessionChangeObserves(event)) forwarded++;
      if (JSON.stringify(filtered) !== JSON.stringify(direct) || acted !== sessionChangeObserves(event)) {
        mismatches.push({ type, index, filtered, direct, forwarded: sessionChangeObserves(event) });
      }
      // Each event starts from a pending call in both.
      if (direct.state !== 'pending' || filtered.state !== 'pending') await arm();
    }
  }
  expect(mismatches).toEqual([]);
  // Forwarded: under each other type the completed tool part; under the
  // part event and the unknown type also error without info and both
  // terminal statuses with it; under session.deleted every shape (without
  // info.id observe rejects).
  const common = 6, varied = partTypes.length - 1 + 2 + toolStatuses.length;
  expect(forwarded).toBe((eventTypes.length - 3) + 2 * 4 + (common + varied));
  expect(compared).toBe(eventTypes.length * common + VARIED.length * varied);
}, 600_000);
