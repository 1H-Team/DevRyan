// The pins of the image-assets group's re-stated seams (BH15, image-assets-composition.mjs): the server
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
// The route dependency ownsSession (application.js: multiUserRuntime.ownsSession?.bind(multiUserRuntime)) lies inside
// the routeDependencies statement the application table already pins (composition-drift.mjs APPLICATION_TABLE).
export const SEAM_PINS = Object.freeze([
  Object.freeze({ file: 'application.js', declaration: 'openCodeClientDeps', digest: '08b2d9b49196638f', reason: 'the client\'s deps (runtime identity, auth headers, projector, diagnostics, archive index, the native wrapper)' }),
  Object.freeze({ file: 'application.js', declaration: 'openCodeClient', digest: '9098e82e32c585df', reason: 'the public client from those deps' }),
  Object.freeze({ file: 'application.js', declaration: 'getOpenCodeAuthHeaders', digest: '1d0feed3a1f3f725', reason: 'the auth headers come from the native runtime with a bundle (a fixed harness value here)' }),
  Object.freeze({ file: 'application.js', declaration: 'fsPromises', digest: '64dccf27632b2046', reason: 'the file system the runtime reads with (fs.promises)' }),
  Object.freeze({ file: 'application.js', declaration: 'os', digest: '934e2ac91912190a', reason: 'node:os itself: tmpdir() reads TMPDIR on every call (each arm\'s, under its HOME)' }),
  Object.freeze({ file: 'application.js', declaration: 'crypto', digest: 'f27471efe3c357eb', reason: 'node:crypto, whose randomUUID() makes the grant tokens (the harness answers supplied UUIDs)' }),
  Object.freeze({ file: 'application.js', declaration: 'path', digest: '3fc2db591253a5d5', reason: 'node:path' }),
  Object.freeze({ file: 'lib/multi-user/runtime.js', property: 'ownsSession', digest: '98ce5df95af8397e', reason: 'the disabled multi-user runtime (no Supabase) owns every session for every principal' }),
  Object.freeze({ file: 'lib/opencode/runtime-host/native-admission-owner.js', property: 'withWebOperation', digest: 'c232538fab0197f3', reason: 'the native wrapper the stand-in withNativeWebOperation replaces (for a GET: a ready controller, then the request)' }),
]);

/** Problems of the pins against the server's files (empty when every pinned statement is there once, unchanged). */
export function seamDrift({ serverRoot = SERVER_ROOT, readFile = (file) => fs.readFileSync(file, 'utf8') } = {}) {
  const problems = [];
  const byFile = new Map();
  for (const pin of SEAM_PINS) { if (!byFile.has(pin.file)) byFile.set(pin.file, []); byFile.get(pin.file).push(pin); }
  for (const [file, pins] of byFile) {
    let text;
    try { text = readFile(path.join(serverRoot, file)); } catch (error) { problems.push(`image-assets seams: ${file} cannot be read (${error.code ?? error.message})`); continue; }
    const found = namedTexts(file, text, { declarations: pins.filter((pin) => pin.declaration).map((pin) => pin.declaration), properties: pins.filter((pin) => pin.property).map((pin) => pin.property) });
    for (const pin of pins) {
      const key = pin.declaration ?? `.${pin.property}`;
      const list = found[key] ?? [];
      if (list.length !== 1) problems.push(`image-assets seams: ${file}: ${pin.declaration ? `the declaration of ${pin.declaration}` : `the property ${pin.property}`} is found ${list.length} times, not once (${pin.reason})`);
      else if (list[0].digest !== pin.digest) problems.push(`image-assets seams: ${file}: ${key} changed (digest ${list[0].digest}, pinned ${pin.digest}): ${pin.reason}; review image-assets-composition.mjs`);
    }
  }
  return problems;
}
