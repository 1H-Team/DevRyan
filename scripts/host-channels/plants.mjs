// Planted harness bugs (X5-0): each is a fault the recording or the comparison
// could have, applied to a copy of the second recording (or to how identifiers
// are paired), and each must be reported by its named check (compare.mjs CHECKS).
// The recorder runs them on real recordings; compare.test.mjs on small ones.
import { compareRecordings } from './compare.mjs';

const copy = (recording) => ({ dir: recording.dir, processes: recording.processes.map((process) => ({ ...process, records: process.records.map((record) => ({ ...record })) })) });
/** The process (index) with the most records matching `test`, or -1. */
const busiest = (recording, test) => {
  let best = -1;
  let most = 0;
  recording.processes.forEach((process, index) => { const n = process.records.filter(test).length; if (n > most) { most = n; best = index; } });
  return best;
};
const endOf = (process) => process.records.find((record) => record.kind === 'end');

export const PLANTS = Object.freeze([
  {
    id: 'dropped-channel', check: 'channel-armed',
    describe: 'the tap does not arm one channel in one process: that channel records nothing',
    apply(recording) {
      const planted = copy(recording);
      for (const channel of ['bridge', 'http', 'events', 'writer', 'stdio']) {
        const index = busiest(planted, (record) => record.channel === channel);
        if (index === -1) continue;
        const process = planted.processes[index];
        process.records = process.records.filter((record) => record.channel !== channel)
          .map((record) => (record.kind === 'tap' ? { ...record, armed: record.armed.filter((name) => name !== channel) } : record.kind === 'end' ? { ...record, counts: { ...record.counts, [channel]: 0 } } : record));
        return { recording: planted, where: `${channel} in process ${index + 1}` };
      }
      return null;
    },
  },
  {
    id: 'reordered-message', check: 'stream-order',
    describe: 'two stdin commands of one controller with the same action and session (one ordered stream) are recorded in the wrong order',
    apply(recording) {
      const planted = copy(recording);
      const streamOf = (record) => `${record.lane} ${record.line?.action} ${record.line?.sessionID ?? '-'}`;
      const content = (line) => { const { id: _id, ...rest } = line ?? {}; return JSON.stringify(rest); };
      for (const [index, process] of planted.processes.entries()) {
        const lines = process.records.map((record, at) => ({ record, at })).filter(({ record }) => record.channel === 'stdio' && record.kind === 'in' && typeof record.line?.action === 'string');
        const last = new Map();
        for (const current of lines) {
          const key = streamOf(current.record);
          const previous = last.get(key);
          last.set(key, current);
          if (!previous || content(previous.record.line) === content(current.record.line)) continue;
          process.records[previous.at] = { ...current.record, seq: previous.record.seq };
          process.records[current.at] = { ...previous.record, seq: current.record.seq };
          return { recording: planted, where: `process ${index + 1} ${key} lines ${previous.record.seq} and ${current.record.seq}` };
        }
      }
      return null;
    },
  },
  {
    id: 'stale-pairing', check: 'identifier-pairing',
    describe: 'the comparer pairs identifiers with a table one position stale (the second recording\'s first identifier of a class dropped from the table)',
    pairing(order, side) {
      if (side !== 'other') return order;
      const stale = new Map(order);
      for (const kind of [...[...order.keys()].filter((name) => name.startsWith('id ')), 'uuid', 'instance', 'token']) {
        const values = order.get(kind);
        if (values?.length >= 2) { stale.set(kind, [...values.slice(1), values[0]]); break; }
      }
      return stale;
    },
    apply(recording) { return { recording, where: 'the pairing of the second recording', pairing: this.pairing }; },
  },
  {
    id: 'missing-sql', check: 'sql-statements',
    describe: 'the tap misses one SQL statement on an OpenCode database (it never sees it, so its count is one less); the statement is one the process runs once, since rule R counts repeated equal reads once',
    apply(recording) {
      const planted = copy(recording);
      const index = busiest(planted, (record) => record.kind === 'sql');
      if (index === -1) return null;
      const process = planted.processes[index];
      const sql = process.records.filter((record) => record.kind === 'sql');
      const texts = new Map();
      for (const record of sql) texts.set(record.sql, (texts.get(record.sql) ?? 0) + 1);
      const once = sql.filter((record) => texts.get(record.sql) === 1);
      const victim = once.length ? once[Math.floor(once.length / 2)] : sql[Math.floor(sql.length / 2)];
      process.records = process.records.filter((record) => record !== victim);
      const end = endOf(process);
      if (end) { const at = process.records.indexOf(end); process.records[at] = { ...end, counts: { ...end.counts, writer: end.counts.writer - 1 } }; }
      return { recording: planted, where: `process ${index + 1} statement ${victim.seq}: ${String(victim.sql).slice(0, 80)}` };
    },
  },
]);

/** Runs every plant against (reference, other), judged against their clean comparison: `{ id, check, caught, applicable, where, checks }` each. */
export function runPlants(reference, other, baseline = compareRecordings(reference, other)) {
  const before = (check) => baseline.differences.filter((difference) => difference.check === check).length;
  return PLANTS.map((plant) => {
    const planted = plant.apply(other);
    if (!planted) return { id: plant.id, check: plant.check, applicable: false, caught: false, where: 'nothing to plant in' };
    const result = compareRecordings(reference, planted.recording, planted.pairing ? { pairing: planted.pairing } : {});
    const checks = [...new Set(result.differences.map((difference) => difference.check))];
    // Caught: the planted comparison reports more differences of the plant's check than the clean one does.
    const caught = result.differences.filter((difference) => difference.check === plant.check).length > before(plant.check);
    return { id: plant.id, check: plant.check, applicable: true, caught, where: planted.where, checks, differences: result.differences.length };
  });
}
