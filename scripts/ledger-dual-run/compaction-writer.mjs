// Writes a ledger as older hosts left it, for the segment replay's
// compaction scenario: inline baselines (format 1 rows of `<id>:baseline`,
// before baseline markers) and stored ancestry closures (before direct
// ancestry), next to documents the passes leave alone. Run in a child
// process whose HOME, XDG folders and Git configuration are the stage's
// (the runner's arm environment); the ledger is made by the product's
// runtime, its records written through the product's store: both of the
// frozen JavaScript reference (scripts/ledger-native/ledger-reference.mjs).
//
//   node <this file> <fixture folder>
import path from 'node:path';
import { referenceModule } from '../ledger-native/ledger-reference.mjs';

const { createSessionMutationRuntime } = await referenceModule('session-mutations.js');
const { changeKey, openChangeStore } = await referenceModule('session-changes-store.js');
import { writeProject } from './dual-run-fixture.mjs';

const root = path.resolve(process.argv[2]);
const project = path.join(root, 'project');
await writeProject(project, { size: 'tiny' });
const storage = path.join(root, 'ledger');
const quiet = { looseObjects: 1_000_000_000, packs: 1_000_000_000, commits: 1_000_000_000 };
const runtime = createSessionMutationRuntime({ directory: storage, maintenance: quiet });
// A locked read on a fresh project makes the ledger and its meta.json.
const directory = await runtime.projectDirectory({ directory: project });
await runtime.drain();
const ledgerRoot = path.join(storage, changeKey(directory));
const db = await openChangeStore(ledgerRoot, path.join(ledgerRoot, 'git'));

const base64 = (text) => Buffer.from(text, 'latin1').toString('base64');
const page = (id, index) => `runs/${id}/${String(index).padStart(10, '0')}.json`;
const baselineRow = (id, start, text) => ({ id: `${id}:baseline`, start, owner: null, deletedBy: [], replaces: [], bytes: base64(text) });

// Inline baselines: one over two pages, one whose text another shares (its
// content object then exists), 70 small ones (the pass yields every 64
// documents), one with an owner and one deleted (neither a baseline).
const docA = changeKey('doc-a'), docShared = changeKey('doc-shared');
db.set(page(docA, 0), [baselineRow(docA, 0, 'hello ')]);
db.set(page(docA, 1), [baselineRow(docA, 6, 'world\n')]);
db.set(page(docShared, 0), [baselineRow(docShared, 0, 'hello world\n')]);
for (let index = 0; index < 70; index += 1) {
  const id = changeKey(`doc-small-${index}`);
  db.set(page(id, 0), [baselineRow(id, 0, `line ${index}\n`)]);
}
const owned = changeKey('doc-owned');
db.set(page(owned, 0), [{ ...baselineRow(owned, 0, 'owned\n'), owner: 'op1' }]);
const deleted = changeKey('doc-deleted');
db.set(page(deleted, 0), [{ ...baselineRow(deleted, 0, 'gone\n'), deletedBy: ['op2'] }]);

// Stored closures: run k replaces every earlier run's one-byte range, so
// one range (run k-1's) generates the rest. 50 runs store 1,225 entries.
const closures = (id, count) => Array.from({ length: count }, (_, k) => ({
  id: `${id}:op${k}`, start: 0, owner: k ? `${id}:op${k}` : null, deletedBy: [],
  replaces: Array.from({ length: k }, (_, j) => ({ id: `${id}:op${j}`, start: 0, length: 1 })), bytes: base64('x'),
}));
const docClosure = changeKey('doc-closure');
db.set(page(docClosure, 0), closures(docClosure, 50));
// Its complexity, recorded before the reduction, is rewritten with it.
db.set(`files/${changeKey(docClosure)}.json`, { path: 'src/closure.js', runsComplexity: { entries: 1225, bytes: 50_000 } });
// The same under the ancestry fence (format 2 rows from page 1).
const docFenced = changeKey('doc-fenced');
db.set(page(docFenced, 0), { format: 'ancestry', version: 2 });
db.set(page(docFenced, 1), closures(docFenced, 50));
// A cycle (a replaces b, b replaces a) padded past the entry bound: refused
// as unsupported ancestry and left as stored.
const docCycle = changeKey('doc-cycle');
const pad = Array.from({ length: 1100 }, (_, index) => ({ id: `${docCycle}:pad`, start: index, length: 1 }));
db.set(page(docCycle, 0), [
  { id: `${docCycle}:a`, start: 0, owner: 'a', deletedBy: [], replaces: [{ id: `${docCycle}:b`, start: 0, length: 1 }, ...pad], bytes: base64('a') },
  { id: `${docCycle}:b`, start: 0, owner: 'b', deletedBy: [], replaces: [{ id: `${docCycle}:a`, start: 0, length: 1 }], bytes: base64('b') },
]);
// Already minimal (no range generates another): read, not rewritten.
const docMinimal = changeKey('doc-minimal');
db.set(page(docMinimal, 0), Array.from({ length: 1100 }, (_, k) => ({
  id: `${docMinimal}:op${k}`, start: 0, owner: `${docMinimal}:op${k}`, deletedBy: [], replaces: [{ id: `${docMinimal}:base${k}`, start: 0, length: 1 }], bytes: base64('y'),
})));
await db.commit();
