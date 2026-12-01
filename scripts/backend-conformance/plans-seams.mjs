// The pins of the plans group's re-stated seams (BH10, plans-composition.mjs): the server statements
// the composition re-states, each by its printed text (composition.mjs). Checked by the composition
// drift check of the plans group (composition-drift.mjs), apart from the composition itself so that
// loading the group table does not load the TypeScript printer.
import fs from 'node:fs';
import path from 'node:path';
import { SERVER_ROOT } from './edge.mjs';
import { namedTexts } from './composition.mjs';

/**
 * The server statements this composition re-states, pinned by their printed text (composition.mjs):
 * a change to any of them is composition drift of the plans group until this file is reviewed.
 */
export const SEAM_PINS = Object.freeze([
  Object.freeze({ file: 'application.js', declaration: 'harnessTaskContext', digest: '0152e41a4e7e59c2', reason: 'the task-context host and every option the server passes it (classified above)' }),
  Object.freeze({ file: 'application.js', declaration: 'openCodeClientDeps', digest: '08b2d9b49196638f', reason: 'the clients\' deps (runtime identity, auth headers, projector, diagnostics, archive index, the native wrapper)' }),
  Object.freeze({ file: 'application.js', declaration: 'openCodeClient', digest: '9098e82e32c585df', reason: 'the public client from those deps' }),
  Object.freeze({ file: 'application.js', declaration: 'getOpenCodeAuthHeaders', digest: '1d0feed3a1f3f725', reason: 'the auth headers come from the native runtime with a bundle (a fixed harness value here)' }),
  Object.freeze({ file: 'lib/opencode/runtime-host/native-runtime-owner.js', declaration: 'privileged', digest: 'c05e0a09a24c79c5', reason: 'the privileged client from the deps application.js passes as clientDependencies' }),
  Object.freeze({ file: 'lib/opencode/runtime-host/native-runtime-owner.js', property: 'readCanonicalPlanSequence', digest: '11641625e8535f17', reason: 'the native owner\'s paged plan sequence through the privileged client' }),
  Object.freeze({ file: 'lib/opencode/runtime-host/native-admission-owner.js', property: 'withWebOperation', digest: 'c232538fab0197f3', reason: 'the native wrapper the stand-in withNativeWebOperation replaces (for a GET: a ready controller, then the request)' }),
]);

/** Problems of the pins against the server's files (empty when every pinned statement is there once, unchanged). */
export function seamDrift({ serverRoot = SERVER_ROOT, readFile = (file) => fs.readFileSync(file, 'utf8') } = {}) {
  const problems = [];
  const byFile = new Map();
  for (const pin of SEAM_PINS) { if (!byFile.has(pin.file)) byFile.set(pin.file, []); byFile.get(pin.file).push(pin); }
  for (const [file, pins] of byFile) {
    let text;
    try { text = readFile(path.join(serverRoot, file)); } catch (error) { problems.push(`plans seams: ${file} cannot be read (${error.code ?? error.message})`); continue; }
    const found = namedTexts(file, text, { declarations: pins.filter((pin) => pin.declaration).map((pin) => pin.declaration), properties: pins.filter((pin) => pin.property).map((pin) => pin.property) });
    for (const pin of pins) {
      const key = pin.declaration ?? `.${pin.property}`;
      const list = found[key] ?? [];
      if (list.length !== 1) problems.push(`plans seams: ${file}: ${pin.declaration ? `the declaration of ${pin.declaration}` : `the property ${pin.property}`} is found ${list.length} times, not once (${pin.reason})`);
      else if (list[0].digest !== pin.digest) problems.push(`plans seams: ${file}: ${key} changed (digest ${list[0].digest}, pinned ${pin.digest}): ${pin.reason}; review plans-composition.mjs`);
    }
  }
  return problems;
}
