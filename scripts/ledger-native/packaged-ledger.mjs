// devryan-ledger in the packaged app (plan package X2b): where it is, and its
// provenance after signing. `node scripts/build-ledger-native.mjs --package`
// writes the binary and `<binary>.json` (SHA-256, size, protocol, build
// identity) into packages/harness-runtime/lib/native/; electron-builder packs
// them unpacked beside the host module, where the host checks the binary's
// size and SHA-256 against the provenance before it starts it. Signing
// rewrites the binary, so the signing step (packages/electron/scripts/
// adhoc-sign-macos-app.mjs) signs it explicitly and then rewrites the size
// and SHA-256 of its provenance, as refreshSignedRevertDigests does for the
// revert runtime. No dependencies beyond Node: electron-builder's hook loads it.
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';

/** The packaged binary, Resources-relative. */
export const PACKAGED_LEDGER_RESOURCE = 'app.asar.unpacked/node_modules/@devryan/harness-runtime/lib/native/devryan-ledger';

/** The packaged binary in the app at `appPath`. */
export const packagedLedgerPath = (appPath) => path.join(appPath, 'Contents', 'Resources', ...PACKAGED_LEDGER_RESOURCE.split('/'));

/**
 * Rewrites `<binary>.json` after `binary` was signed: its `sha256` and
 * `bytes` become the signed file's, and `signing` records how it was signed
 * (`{ mode, cdhash }`); every other field (protocol, build, target,
 * toolchain, command) is kept. Refuses a provenance that does not name the
 * binary or carries no build identity. Returns the new provenance.
 */
export function refreshSignedLedgerProvenance(binary, signing) {
  const file = `${binary}.json`;
  const provenance = JSON.parse(readFileSync(file, 'utf8'));
  if (provenance?.schemaVersion !== 1 || provenance.binary !== path.basename(binary) || typeof provenance.build !== 'string' || !provenance.build.startsWith('ledger+')) {
    throw new Error(`${file} is not the provenance of a packaged devryan-ledger`);
  }
  if (!/^[a-f0-9]{40,64}$/.test(signing?.cdhash ?? '') || !['adhoc', 'release'].includes(signing?.mode)) throw new Error(`no signing identity for ${binary}`);
  const bytes = readFileSync(binary);
  const refreshed = { ...provenance, sha256: createHash('sha256').update(bytes).digest('hex'), bytes: bytes.length, signing: { mode: signing.mode, cdhash: signing.cdhash } };
  writeFileSync(file, `${JSON.stringify(refreshed, null, 2)}\n`);
  return refreshed;
}

/** The signature `codesign -d --verbose=4` reports for a signed file: `{ mode, cdhash }`. */
export function parseCodesignIdentity(stderr) {
  const cdhash = /^CDHash=(.+)$/m.exec(stderr)?.[1], teamID = /^TeamIdentifier=(.+)$/m.exec(stderr)?.[1];
  return { mode: teamID && teamID !== 'not set' ? 'release' : 'adhoc', cdhash };
}
