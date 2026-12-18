// The pins of the themes group's re-stated seams (BH14, themes-composition.mjs): the server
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
  Object.freeze({ file: 'application.js', declaration: 'fsPromises', digest: '64dccf27632b2046', reason: 'the file system the theme runtime reads with (fs.promises)' }),
  Object.freeze({ file: 'application.js', declaration: 'DEVRYAN_USER_CONFIG_ROOT', digest: '725f9625a2f39c2d', reason: 'the configuration root: a runtime bundle\'s web configuration folder, else resolveDevRyanDataRoot({ env: {} }) (<HOME>/.config/devryan, or the legacy folder while it holds the data)' }),
  Object.freeze({ file: 'application.js', declaration: 'DEVRYAN_USER_THEMES_DIR', digest: '136d3823715e1092', reason: 'the themes folder under that root' }),
  Object.freeze({ file: 'application.js', declaration: 'MAX_THEME_JSON_BYTES', digest: 'bab7ca6ed5c909e3', reason: 'the largest theme file read (512 KiB)' }),
  Object.freeze({ file: 'application.js', declaration: 'themeRuntime', digest: '77f075406b0d8477', reason: 'the theme runtime and every option the server passes it' }),
  Object.freeze({ file: 'application.js', declaration: 'readCustomThemesFromDisk', digest: 'b8890ab70e4b109c', reason: 'the function the feature routes hand the registrar' }),
  Object.freeze({ file: 'lib/opencode/runtime-host/runtime-bundle-binding.js', declaration: 'selectedRuntimeBundle', digest: 'c3acb1bc5f479fb5', reason: 'null until the launcher binds a runtime bundle, which never happens in a harness process' }),
]);

/** Problems of the pins against the server's files (empty when every pinned statement is there once, unchanged). */
export function seamDrift({ serverRoot = SERVER_ROOT, readFile = (file) => fs.readFileSync(file, 'utf8') } = {}) {
  const problems = [];
  const byFile = new Map();
  for (const pin of SEAM_PINS) { if (!byFile.has(pin.file)) byFile.set(pin.file, []); byFile.get(pin.file).push(pin); }
  for (const [file, pins] of byFile) {
    let text;
    try { text = readFile(path.join(serverRoot, file)); } catch (error) { problems.push(`themes seams: ${file} cannot be read (${error.code ?? error.message})`); continue; }
    const found = namedTexts(file, text, { declarations: pins.filter((pin) => pin.declaration).map((pin) => pin.declaration), properties: pins.filter((pin) => pin.property).map((pin) => pin.property) });
    for (const pin of pins) {
      const key = pin.declaration ?? `.${pin.property}`;
      const list = found[key] ?? [];
      if (list.length !== 1) problems.push(`themes seams: ${file}: ${pin.declaration ? `the declaration of ${pin.declaration}` : `the property ${pin.property}`} is found ${list.length} times, not once (${pin.reason})`);
      else if (list[0].digest !== pin.digest) problems.push(`themes seams: ${file}: ${key} changed (digest ${list[0].digest}, pinned ${pin.digest}): ${pin.reason}; review themes-composition.mjs`);
    }
  }
  return problems;
}
