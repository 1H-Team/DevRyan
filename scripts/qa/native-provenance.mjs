// The native artifacts a packaged app must carry and the check of their bytes
// against their provenance: shared by the final-DMG smoke and the release
// upgrade lane. Node built-ins only: the lane runs on the workflow's Node 22,
// which cannot parse what the smoke reaches (opencode-node.test.mjs).
import { createHash } from 'node:crypto';
import fs from 'node:fs/promises';
import path from 'node:path';

/**
 * The native artifacts this tree's packaged-app config requires with their
 * provenance (`<binary>.json`, or `<module>.json` for a `.wasm`), as
 * `{ id, path, provenance, executable }` with Resources-relative paths.
 */
export function requiredNativeArtifacts(config) {
  // A tree without required files (main before the Rust ledger) has none.
  const rules = config.required ?? [], required = new Map(rules.map(rule => [rule.path, rule.id]));
  return rules.filter(rule => !rule.path.endsWith('.json') && required.has(rule.path.replace(/\.wasm$/, '') + '.json'))
    .map(rule => ({ id: rule.id, path: rule.path, provenance: rule.path.replace(/\.wasm$/, '') + '.json', executable: !rule.path.endsWith('.wasm') }));
}

/** Each artifact's bytes against its provenance: name, size and SHA-256. */
export async function verifyNativeProvenance(resourcesRoot, artifacts) {
  const rows = [];
  for (const artifact of artifacts) {
    const row = { id: artifact.id, name: path.posix.basename(artifact.path), ok: false };
    try {
      const bytes = await fs.readFile(path.join(resourcesRoot, ...artifact.path.split('/')));
      const provenance = JSON.parse(await fs.readFile(path.join(resourcesRoot, ...artifact.provenance.split('/')), 'utf8'));
      row.bytes = bytes.length; row.sha256 = createHash('sha256').update(bytes).digest('hex');
      const named = provenance?.binary ?? provenance?.module;
      row.problem = named !== row.name ? 'provenance_names_another_file' : provenance.bytes !== row.bytes ? 'provenance_size_mismatch'
        : provenance.sha256 !== row.sha256 ? 'provenance_sha256_mismatch' : undefined;
      row.ok = row.problem === undefined;
    } catch (error) { row.problem = error?.code === 'ENOENT' ? 'missing' : 'unreadable'; }
    rows.push(row);
  }
  return rows;
}
