// The pins of the evidence group's re-stated seams (BH18, evidence-composition.mjs): the server statements the
// composition re-states, each by its printed text (composition.mjs). Checked by the composition drift check of the
// group (composition-drift.mjs GROUP_SEAMS), apart from the tables so that loading them does not load the TypeScript
// printer. `node scripts/backend-conformance/evidence-seams.mjs --draft` prints the digests as they are now.
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { SERVER_ROOT } from './edge.mjs';
import { namedTexts } from './composition.mjs';

const HARNESS_RUNTIME = '../../harness-runtime';
/**
 * The server statements this composition re-states, pinned by their printed text (composition.mjs): a change to any
 * of them is composition drift of the group until this file is reviewed. A pin names a declaration, a property
 * assignment or (`statement`) an expression statement by the start of its printed text.
 */
export const SEAM_PINS = Object.freeze([
  Object.freeze({ file: 'application.js', declaration: 'DEVRYAN_USER_CONFIG_ROOT', digest: '725f9625a2f39c2d', reason: 'the user config root: <HOME>/.config/devryan without a runtime bundle binding' }),
  Object.freeze({ file: 'application.js', declaration: 'DEVRYAN_PROJECTS_CONFIG_DIR', digest: 'e1d40e5de883e05b', reason: 'the per-project config folder' }),
  Object.freeze({ file: 'application.js', declaration: 'DEVRYAN_DATA_DIR', digest: '2f8c4879d489ca2a', reason: 'the data folder (the harness data root here)' }),
  Object.freeze({ file: 'application.js', declaration: 'privatePersistence', digest: '8a80e81c949d21cb', reason: '{} without a runtime bundle (no Windows owner)' }),
  Object.freeze({ file: 'application.js', declaration: 'projectConfigRuntime', digest: '68c01ec5c78d5aa4', reason: 'the project config runtime on the projects folder' }),
  Object.freeze({ file: 'application.js', declaration: 'harnessRuntime', digest: 'd15cdaa419d6dcbb', reason: 'the harness runtime on the data folder (its paths: <data folder>/harness/evidence)' }),
  Object.freeze({ file: 'application.js', declaration: 'evidenceRuntime', digest: 'a28ee46fe13cd1f2', reason: 'declared null; the turn timing runtime forwards lifecycle events to it (not a request)' }),
  Object.freeze({ file: 'application.js', statement: 'evidenceRuntime = createWebEvidenceRuntime(', digest: 'dae582596b633ae8', reason: 'the runtime the group gets, and what it is made from' }),
  Object.freeze({ file: 'application.js', statement: 'harnessRuntime.setEvidenceRuntime(', digest: '60701b70452e1cc2', reason: 'the harness initialization initializes it' }),
  Object.freeze({ file: 'application.js', declaration: 'harnessInitialization', digest: 'b4bef3cf43db3923', reason: 'started before the routes are composed' }),
  Object.freeze({ file: 'application.js', statement: 'await harnessInitialization', digest: '6209ab91167f513e', reason: 'awaited before the group is registered' }),
  Object.freeze({ file: 'application.js', declaration: 'fs', digest: 'efe173bd171f6a00', reason: 'node:fs' }),
  Object.freeze({ file: 'application.js', declaration: 'fsPromises', digest: '64dccf27632b2046', reason: 'fs.promises' }),
  Object.freeze({ file: 'application.js', declaration: 'path', digest: '3fc2db591253a5d5', reason: 'node:path' }),
  Object.freeze({ file: 'lib/harness/runtime.js', declaration: 'paths', digest: 'b8b9ceb538c1eafb', reason: 'createHarnessPaths on the data directory' }),
  Object.freeze({ file: 'lib/harness/runtime.js', declaration: 'initialize', digest: '9b58e947519d055a', reason: 'the initialization that awaits evidenceRuntime.initialize()' }),
  Object.freeze({ file: 'lib/harness/runtime.js', declaration: 'setEvidenceRuntime', digest: '2be402a662efdc5c', reason: 'keeps the runtime the initialization calls' }),
  Object.freeze({ file: `${HARNESS_RUNTIME}/lib/paths.js`, declaration: 'createHarnessPaths', digest: 'fe5c9b166e4c97a4', reason: 'the evidence folder: <root>/harness/evidence' }),
  Object.freeze({ file: 'lib/opencode/runtime-host/runtime-bundle-binding.js', declaration: 'getRuntimeHome', digest: '88d299b52c91f004', reason: 'no runtime bundle binding in a harness process' }),
]);

const keyOf = (pin) => pin.declaration ?? (pin.property ? `.${pin.property}` : `=${pin.statement}`);
const labelOf = (pin) => (pin.declaration ? `the declaration of ${pin.declaration}` : pin.property ? `the property ${pin.property}` : `the statement ${pin.statement}…`);

/** Each pin as found now: `{ pin, found: [{ digest, line, text }] }`. */
export function seamTexts({ serverRoot = SERVER_ROOT, readFile = (file) => fs.readFileSync(file, 'utf8') } = {}) {
  const out = [];
  const byFile = new Map();
  for (const pin of SEAM_PINS) { if (!byFile.has(pin.file)) byFile.set(pin.file, []); byFile.get(pin.file).push(pin); }
  for (const [file, pins] of byFile) {
    let text;
    try { text = readFile(path.join(serverRoot, file)); } catch (error) { for (const pin of pins) out.push({ pin, error: error.code ?? error.message, found: [] }); continue; }
    const found = namedTexts(file, text, {
      declarations: pins.filter((pin) => pin.declaration).map((pin) => pin.declaration),
      properties: pins.filter((pin) => pin.property).map((pin) => pin.property),
      statements: pins.filter((pin) => pin.statement).map((pin) => pin.statement),
    });
    for (const pin of pins) out.push({ pin, found: found[keyOf(pin)] ?? [] });
  }
  return out;
}

/** Problems of the pins against the server's files (empty when every pinned statement is there once, unchanged). */
export function seamDrift(options = {}) {
  const problems = [];
  for (const { pin, found, error } of seamTexts(options)) {
    if (error) { problems.push(`evidence seams: ${pin.file} cannot be read (${error})`); continue; }
    if (found.length !== 1) problems.push(`evidence seams: ${pin.file}: ${labelOf(pin)} is found ${found.length} times, not once (${pin.reason})`);
    else if (found[0].digest !== pin.digest) problems.push(`evidence seams: ${pin.file}: ${keyOf(pin)} changed (digest ${found[0].digest}, pinned ${pin.digest}): ${pin.reason}; review evidence-composition.mjs`);
  }
  return problems;
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href && process.argv.includes('--draft')) {
  for (const { pin, found, error } of seamTexts()) console.log(`${pin.file} ${keyOf(pin)}: ${error ?? found.map((item) => `${item.digest} line ${item.line} ${item.text.slice(0, 100)}`).join(' | ')}`);
}
