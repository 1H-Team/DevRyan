// Group files that count as the group's only inside some of their functions (BH14). A group whose registrar
// lives in a file that also holds edge code (the `themes` group: registerSettingsUtilityRoutes in
// lib/opencode/core-routes.js, beside the auth and status registrars the edge composes) names that file in
// `files` and the functions in `spans` (groups.mjs). Everywhere the harness asks "is this the group's?" of such
// a file, it asks it of a place inside one of those functions instead:
//   - the tap: a stack frame (line, column) inside a span (tap.mjs `groupSpans` in its setup);
//   - the census: an item whose innermost function lies inside a span, a route registered inside one, an
//     import whose bindings are read inside one (census-source.mjs);
//   - the reach and layer-stack checks: a census route whose line is inside a span (reach.mjs);
//   - block coverage: the functions V8 reports inside a span (group-host.mjs).
// A span is the whole top-level statement that declares the function (`export const name = (…) => {…}` or a
// function declaration), found once by name with the repository's TypeScript; a name found other than once is
// an error that names it, so a renamed registrar fails loudly instead of leaving the group empty.
import fs from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPOSITORY_ROOT = path.resolve(HERE, '../..');
let ts = null;
const typescript = () => (ts ??= createRequire(path.join(HERE, '../../package.json'))('@typescript/typescript6'));

/**
 * The spans of the named top-level functions of one source text: `{ name, start, end, from: [line, column],
 * to: [line, column] }`, offsets in UTF-16 units (as V8's coverage ranges and TypeScript's positions count),
 * lines and columns 1-based (as V8's stack frames give them); `to` is the place just after the statement.
 */
export function spansOfText({ file, text, names }) {
  const t = typescript();
  const source = t.createSourceFile(file, text, t.ScriptTarget.Latest, true, t.ScriptKind.JS);
  const place = (pos) => { const { line, character } = source.getLineAndCharacterOfPosition(pos); return [line + 1, character + 1]; };
  const found = new Map(names.map((name) => [name, []]));
  for (const statement of source.statements) {
    const declared = [];
    if (t.isFunctionDeclaration(statement) && statement.name) declared.push(statement.name.text);
    if (t.isVariableStatement(statement)) {
      for (const declaration of statement.declarationList.declarations) {
        if (t.isIdentifier(declaration.name) && declaration.initializer && (t.isArrowFunction(declaration.initializer) || t.isFunctionExpression(declaration.initializer))) declared.push(declaration.name.text);
      }
    }
    for (const name of declared) {
      if (!found.has(name)) continue;
      const start = statement.getStart(source);
      found.get(name).push({ name, start, end: statement.end, from: place(start), to: place(statement.end) });
    }
  }
  return names.map((name) => {
    const list = found.get(name);
    if (list.length !== 1) throw new Error(`group spans: ${file} declares the function ${name} ${list.length} times at the top level, not once`);
    return list[0];
  });
}

/**
 * A group's spans by absolute file (the repository root joined with the table's path, as the tap setup and the
 * host name group files), or an empty object for a group without `spans`. Each key must be one of the group's files.
 */
export function groupSpans(group, { readFile = (file) => fs.readFileSync(file, 'utf8') } = {}) {
  const out = {};
  for (const [file, names] of Object.entries(group.spans ?? {})) {
    if (!group.files.includes(file)) throw new Error(`group spans: ${file} is not one of the group's files`);
    if (!Array.isArray(names) || names.length === 0) throw new Error(`group spans: ${file} names no function`);
    const absolute = path.join(REPOSITORY_ROOT, file);
    out[absolute] = spansOfText({ file: absolute, text: readFile(absolute), names });
  }
  return out;
}

/** Whether a 1-based (line, column) lies in a span (from inclusive, to exclusive). */
export const placeInSpan = (span, line, column) => {
  const after = (a, b) => a[0] > b[0] || (a[0] === b[0] && a[1] >= b[1]);
  return after([line, column], span.from) && !after([line, column], span.to);
};

/** Whether a function range [start, end] lies in one of the spans. */
export const rangeInSpans = (spans, start, end) => spans.some((span) => start >= span.start && end <= span.end);
