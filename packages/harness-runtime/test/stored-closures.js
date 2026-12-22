// Rewrites a document's runs as a host before direct ancestry stored them:
// every run lists its whole closure, in unfenced format 1 rows (one per 32 KiB
// chunk, each repeating the run's metadata). The input of the ledger's
// ancestry compaction, for its tests.

/** Ancestor ranges listed by `runs` (or stored rows). */
export const ancestryEntries = (runs) => runs.reduce((sum, run) => sum + run.replaces.length, 0);

/** The format 1 rows of `runs` (decoded, with direct ancestry). */
export function storedClosureRows(runs) {
  const byId = new Map();
  for (const run of runs) { const same = byId.get(run.id); if (same) same.push(run); else byId.set(run.id, [run]); }
  const closure = (list) => {
    const seen = new Map();
    const visit = (range) => {
      const key = `${range.id}:${range.start}:${range.length}`;
      if (seen.has(key)) return;
      seen.set(key, range);
      for (const run of byId.get(range.id) ?? []) {
        if (run.start >= range.start && run.start < range.start + range.length) for (const ancestor of run.replaces) visit(ancestor);
      }
    };
    for (const range of list) visit(range);
    return [...seen.values()];
  };
  return runs.flatMap(({ text, ...metadata }) => Array.from({ length: Math.ceil(text.length / 32_768) }, (_, chunk) => ({
    ...metadata, replaces: closure(metadata.replaces), start: metadata.start + chunk * 32_768,
    bytes: Buffer.from(text.slice(chunk * 32_768, (chunk + 1) * 32_768), 'latin1').toString('base64') })));
}
