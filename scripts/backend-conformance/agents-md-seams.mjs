// The pins of the global-agents-md group's re-stated seams (BH12, agents-md-composition.mjs): the server
// statements the composition re-states, each by its printed text (composition.mjs). Checked by the composition
// drift check of the group (composition-drift.mjs GROUP_SEAMS), apart from the tables so that loading them
// does not load the TypeScript printer.
import fs from 'node:fs';
import path from 'node:path';
import { SERVER_ROOT } from './edge.mjs';
import { namedTexts } from './composition.mjs';

/**
 * The server statements this composition re-states, pinned by their printed text (composition.mjs):
 * a change to any of them is composition drift of the group until this file is reviewed.
 */
export const SEAM_PINS = Object.freeze([
  Object.freeze({ file: 'application.js', declaration: 'configApplyCoordinator', digest: '8b679910e71609de', reason: 'the apply coordinator and the options the server passes it (runtime mode, active-session counts, applyChanges)' }),
  Object.freeze({ file: 'application.js', declaration: 'markConfigChange', digest: 'fd209b9482bff3e7', reason: 'the change marker over that coordinator' }),
  Object.freeze({ file: 'application.js', declaration: 'getCurrentCanForceConfigRestart', digest: 'f5df50ef867abfad', reason: 'whether the request\'s principal may force a restart (the request-context store; no principal: the multi-user runtime not enabled)' }),
  Object.freeze({ file: 'application.js', declaration: 'canForceConfigRestart', digest: '03a26491f7f6d3b4', reason: 'a local administrator or an admin role' }),
  Object.freeze({ file: 'application.js', declaration: 'getActiveSessionCount', digest: '57dfebfa7c326214', reason: 'the non-idle entries of the session runtime\'s activity snapshot (0 for a session runtime that has seen no activity)' }),
  Object.freeze({ file: 'application.js', declaration: 'ENV_SKIP_OPENCODE_START', digest: '60c92847c05afd81', reason: 'the environment switch, read the same way' }),
  Object.freeze({ file: 'application.js', declaration: 'isExternalOpenCode', digest: 'ef2c32658e5cccb0', reason: 'false until the server finds an external OpenCode at startup, which a harness process never starts' }),
  Object.freeze({ file: 'lib/opencode/shared.js', declaration: 'OPENCODE_CONFIG_DIR', digest: 'b9975a4071a2bdea', reason: 'the configuration folder: <HOME>/.config/opencode without a runtime bundle binding' }),
]);

/** Problems of the pins against the server's files (empty when every pinned statement is there once, unchanged). */
export function seamDrift({ serverRoot = SERVER_ROOT, readFile = (file) => fs.readFileSync(file, 'utf8') } = {}) {
  const problems = [];
  const byFile = new Map();
  for (const pin of SEAM_PINS) { if (!byFile.has(pin.file)) byFile.set(pin.file, []); byFile.get(pin.file).push(pin); }
  for (const [file, pins] of byFile) {
    let text;
    try { text = readFile(path.join(serverRoot, file)); } catch (error) { problems.push(`global-agents-md seams: ${file} cannot be read (${error.code ?? error.message})`); continue; }
    const found = namedTexts(file, text, { declarations: pins.filter((pin) => pin.declaration).map((pin) => pin.declaration), properties: pins.filter((pin) => pin.property).map((pin) => pin.property) });
    for (const pin of pins) {
      const key = pin.declaration ?? `.${pin.property}`;
      const list = found[key] ?? [];
      if (list.length !== 1) problems.push(`global-agents-md seams: ${file}: ${pin.declaration ? `the declaration of ${pin.declaration}` : `the property ${pin.property}`} is found ${list.length} times, not once (${pin.reason})`);
      else if (list[0].digest !== pin.digest) problems.push(`global-agents-md seams: ${file}: ${key} changed (digest ${list[0].digest}, pinned ${pin.digest}): ${pin.reason}; review agents-md-composition.mjs`);
    }
  }
  return problems;
}
