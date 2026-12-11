// devryan-edge in the packaged app (X4b): where it is, and its provenance
// after signing. `node scripts/ensure-edge-native.mjs --package` writes the
// binary and `<binary>.json` (SHA-256, size, build identity) into
// packages/web/server/lib/edge/native/; electron-builder packs them unpacked
// with the rest of @devryan/web, where the server checks the binary's size
// and SHA-256 against the provenance before every start
// (packages/web/server/lib/edge/native-edge.js). Signing rewrites the binary,
// so the signing step (packages/electron/scripts/adhoc-sign-macos-app.mjs)
// signs it explicitly and then rewrites the size and SHA-256 of its
// provenance, as it does for devryan-ledger. No dependencies beyond Node:
// electron-builder's hook loads it.
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';

/** The packaged binary, Resources-relative. */
export const PACKAGED_EDGE_RESOURCE = 'app.asar.unpacked/node_modules/@devryan/web/server/lib/edge/native/devryan-edge';

/** The packaged binary in the app at `appPath`. */
export const packagedEdgePath = (appPath) => path.join(appPath, 'Contents', 'Resources', ...PACKAGED_EDGE_RESOURCE.split('/'));

/**
 * Rewrites `<binary>.json` after `binary` was signed: its `sha256` and
 * `bytes` become the signed file's, and `signing` records how it was signed
 * (`{ mode, cdhash }`); every other field is kept. Refuses a provenance that
 * does not name devryan-edge or carries no `edge+` build. Returns the new provenance.
 */
export function refreshSignedEdgeProvenance(binary, signing) {
  const file = `${binary}.json`;
  const provenance = JSON.parse(readFileSync(file, 'utf8'));
  if (provenance?.schemaVersion !== 1 || provenance.binary !== 'devryan-edge' || path.basename(binary) !== 'devryan-edge'
    || typeof provenance.build !== 'string' || !provenance.build.startsWith('edge+')) {
    throw new Error(`${file} is not the provenance of a packaged devryan-edge`);
  }
  if (!/^[a-f0-9]{40,64}$/.test(signing?.cdhash ?? '') || !['adhoc', 'release'].includes(signing?.mode)) throw new Error(`no signing identity for ${binary}`);
  const bytes = readFileSync(binary);
  const refreshed = { ...provenance, sha256: createHash('sha256').update(bytes).digest('hex'), bytes: bytes.length, signing: { mode: signing.mode, cdhash: signing.cdhash } };
  writeFileSync(file, `${JSON.stringify(refreshed, null, 2)}\n`);
  return refreshed;
}
