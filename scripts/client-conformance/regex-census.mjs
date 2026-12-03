#!/usr/bin/env node
// The regular-expression census of the client engine (package C10, decision
// CD3): every regex literal and every `new RegExp` whose source is a
// constant, in the modules the Rust client engine ports or will port
// (research file 34 §2: `packages/ui/src/sync` without its tests, the import
// closure of it into `lib/` and `stores/`, and `components/chat/queuedSend.ts`
// and `managedTaskDispatch.ts`), found by a TypeScript 5.8 syntax walk. The
// tracked list (`packages/native/crates/client-engine/tests/regex-census.json`)
// is what the crate's cargo test (`tests/regex_census.rs`) compiles under the
// engine's subset: a product pattern outside the subset fails it and names
// its file. Sites are listed by file, kind, source and flags with a count
// (no line numbers, so an edit above a regex leaves the list in step). A `new RegExp` whose source the walk cannot fold to constants is
// listed as `unresolved`, which the cargo test also fails (refuse, never guess).
//
//   node regex-census.mjs           write the list
//   node regex-census.mjs --check   compare with the tracked list: exit 1 naming the sites that differ
//
// Folding: string literals, templates, `+`, a module-level `const` of the same
// file, and the key of `for (const [key, ...] of Object.entries(<module const
// object literal>))` (one entry per key). The per-push contract
// (`regex-census.test.mjs`) runs `--check`'s comparison.
import { existsSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, '..', '..');
const UI_SRC = path.join(ROOT, 'packages', 'ui', 'src');
export const CENSUS_FILE = path.join(ROOT, 'packages', 'native', 'crates', 'client-engine', 'tests', 'regex-census.json');
export const FORMAT = 'devryan-regex-census@1';
const TYPESCRIPT = path.join(ROOT, 'node_modules', '.bun', 'typescript@5.8.3', 'node_modules', 'typescript');
const EXTRA_ROOTS = Object.freeze(['components/chat/queuedSend.ts', 'components/chat/managedTaskDispatch.ts']);
const KEPT = (relative) => /^(?:sync|lib|stores)\//.test(relative) || EXTRA_ROOTS.includes(relative);
const isTest = (relative) => /(?:^|\/)__tests__\//.test(relative) || /\.(?:test|spec|bench)\.[cm]?[jt]sx?$/.test(relative) || /\.d\.ts$/.test(relative);

function loadTypescript() {
  if (!existsSync(TYPESCRIPT)) throw new Error(`regex census: TypeScript 5.8.3 is not installed at ${path.relative(ROOT, TYPESCRIPT)} (bun install)`);
  return createRequire(import.meta.url)(TYPESCRIPT);
}

function walkFiles(dir, out = []) {
  for (const name of readdirSync(dir).sort()) {
    const full = path.join(dir, name);
    if (statSync(full).isDirectory()) walkFiles(full, out);
    else if (/\.(?:ts|tsx)$/.test(name)) out.push(full);
  }
  return out;
}

function resolveImport(fromFile, specifier) {
  let base;
  if (specifier.startsWith('@/')) base = path.join(UI_SRC, specifier.slice(2));
  else if (specifier.startsWith('./') || specifier.startsWith('../')) base = path.resolve(path.dirname(fromFile), specifier);
  else return null;
  const stem = base.replace(/\.(?:[cm]?js|jsx)$/, '');
  for (const candidate of [base, `${stem}.ts`, `${stem}.tsx`, path.join(base, 'index.ts'), path.join(base, 'index.tsx')]) {
    if (existsSync(candidate) && statSync(candidate).isFile() && /\.(?:ts|tsx)$/.test(candidate)) return candidate;
  }
  return null;
}

/** The census's files: the roots and their import closure into sync/, lib/ and stores/, tests left out. */
export function censusFiles(ts) {
  const roots = [...walkFiles(path.join(UI_SRC, 'sync')), ...EXTRA_ROOTS.map((relative) => path.join(UI_SRC, relative))]
    .filter((file) => !isTest(path.relative(UI_SRC, file).split(path.sep).join('/')));
  const seen = new Set();
  const queue = [...roots];
  while (queue.length) {
    const file = queue.shift();
    if (seen.has(file)) continue;
    seen.add(file);
    const source = ts.createSourceFile(file, readFileSync(file, 'utf8'), ts.ScriptTarget.Latest, true, file.endsWith('.tsx') ? ts.ScriptKind.TSX : ts.ScriptKind.TS);
    const specifiers = [];
    const visit = (node) => {
      if ((ts.isImportDeclaration(node) || ts.isExportDeclaration(node)) && node.moduleSpecifier && ts.isStringLiteral(node.moduleSpecifier)) specifiers.push(node.moduleSpecifier.text);
      if (ts.isCallExpression(node) && node.expression.kind === ts.SyntaxKind.ImportKeyword && node.arguments[0] && ts.isStringLiteralLike(node.arguments[0])) specifiers.push(node.arguments[0].text);
      ts.forEachChild(node, visit);
    };
    visit(source);
    for (const specifier of specifiers) {
      const target = resolveImport(file, specifier);
      if (!target) continue;
      const relative = path.relative(UI_SRC, target).split(path.sep).join('/');
      if (KEPT(relative) && !isTest(relative) && !seen.has(target)) queue.push(target);
    }
  }
  return [...seen].sort();
}

/** The constant strings `node` can be (a list: a loop variable over a table's keys has one per key), or a reason. */
function fold(ts, node, scope) {
  if (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)) return { values: [node.text] };
  if (ts.isParenthesizedExpression(node)) return fold(ts, node.expression, scope);
  if (ts.isTemplateExpression(node)) {
    let values = [node.head.text];
    for (const span of node.templateSpans) {
      const inner = fold(ts, span.expression, scope);
      if (inner.reason) return inner;
      values = values.flatMap((prefix) => inner.values.map((value) => prefix + value + span.literal.text));
    }
    return { values };
  }
  if (ts.isBinaryExpression(node) && node.operatorToken.kind === ts.SyntaxKind.PlusToken) {
    const left = fold(ts, node.left, scope);
    const right = fold(ts, node.right, scope);
    if (left.reason) return left;
    if (right.reason) return right;
    return { values: left.values.flatMap((a) => right.values.map((b) => a + b)) };
  }
  if (ts.isIdentifier(node)) {
    const bound = scope(node);
    if (bound) return bound;
    return { reason: `the identifier ${node.text} is not a module constant` };
  }
  return { reason: `a ${ts.SyntaxKind[node.kind]} is not a constant` };
}

function sitesOf(ts, file) {
  const text = readFileSync(file, 'utf8');
  const source = ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true, file.endsWith('.tsx') ? ts.ScriptKind.TSX : ts.ScriptKind.TS);
  const relative = path.relative(UI_SRC, file).split(path.sep).join('/');
  const constants = new Map();
  for (const statement of source.statements) {
    if (!ts.isVariableStatement(statement) || !(statement.declarationList.flags & ts.NodeFlags.Const)) continue;
    for (const declaration of statement.declarationList.declarations) if (ts.isIdentifier(declaration.name) && declaration.initializer) constants.set(declaration.name.text, declaration.initializer);
  }
  const unwrap = (node) => (node && (ts.isAsExpression(node) || ts.isSatisfiesExpression?.(node) || ts.isParenthesizedExpression(node)) ? unwrap(node.expression) : node);
  const scope = (identifier) => {
    // A loop variable: `for (const [name, ...] of Object.entries(TABLE))`, TABLE a module-level object literal.
    for (let node = identifier.parent; node; node = node.parent) {
      if (!ts.isForOfStatement(node) || !ts.isVariableDeclarationList(node.initializer)) continue;
      const declaration = node.initializer.declarations[0];
      if (!declaration || !ts.isArrayBindingPattern(declaration.name)) continue;
      const first = declaration.name.elements[0];
      if (!first || !ts.isBindingElement(first) || !ts.isIdentifier(first.name) || first.name.text !== identifier.text) continue;
      const call = node.expression;
      if (!ts.isCallExpression(call) || call.expression.getText(source) !== 'Object.entries' || !call.arguments[0] || !ts.isIdentifier(call.arguments[0])) return { reason: `the loop variable ${identifier.text} is not over Object.entries of a module constant` };
      const table = unwrap(constants.get(call.arguments[0].text));
      if (!table || !ts.isObjectLiteralExpression(table)) return { reason: `${call.arguments[0].text} is not a module-level object literal` };
      const keys = [];
      for (const property of table.properties) {
        if (!ts.isPropertyAssignment(property) || !(ts.isIdentifier(property.name) || ts.isStringLiteral(property.name))) return { reason: `${call.arguments[0].text} has a key that is not a plain name` };
        keys.push(property.name.text);
      }
      return { values: keys };
    }
    const initializer = unwrap(constants.get(identifier.text));
    return initializer ? fold(ts, initializer, scope) : null;
  };
  const sites = [];
  const visit = (node) => {
    if (node.kind === ts.SyntaxKind.RegularExpressionLiteral) {
      const literal = node.text;
      const end = literal.lastIndexOf('/');
      sites.push({ file: relative, kind: 'literal', source: literal.slice(1, end), flags: literal.slice(end + 1) });
    } else if (ts.isNewExpression(node) && ts.isIdentifier(node.expression) && node.expression.text === 'RegExp') {
      const [patternNode, flagsNode] = node.arguments ?? [];
      const pattern = patternNode ? fold(ts, patternNode, scope) : { values: [''] };
      const flags = flagsNode ? fold(ts, flagsNode, scope) : { values: [''] };
      const reason = pattern.reason ?? flags.reason ?? (flags.values.length !== 1 ? 'the flags fold to more than one value' : null);
      if (reason) sites.push({ file: relative, kind: 'constructor', unresolved: reason });
      else for (const value of pattern.values) sites.push({ file: relative, kind: 'constructor', source: value, flags: flags.values[0] });
    }
    ts.forEachChild(node, visit);
  };
  visit(source);
  return sites;
}

/** The census: `{ format, typescript, files, sites }`. */
export function census() {
  const ts = loadTypescript();
  const files = censusFiles(ts);
  // One entry per file, kind, source and flags, with how many times it occurs (no line numbers: an edit above a
  // regex leaves the list in step).
  const counted = new Map();
  for (const site of files.flatMap((file) => sitesOf(ts, file))) {
    const key = JSON.stringify(site);
    counted.set(key, (counted.get(key) ?? 0) + 1);
  }
  const sites = [...counted].map(([key, count]) => ({ ...JSON.parse(key), count }));
  return { format: FORMAT, typescript: ts.version, files: files.length, occurrences: sites.reduce((sum, site) => sum + site.count, 0), sites };
}

/** The tracked file's layout: the header members, then one site per line. */
export const serialize = ({ sites, ...header }) => `{\n${Object.entries(header).map(([key, value]) => ` ${JSON.stringify(key)}: ${JSON.stringify(value)},\n`).join('')} "sites": [\n${sites.map((site) => `  ${JSON.stringify(site)}`).join(',\n')}\n ]\n}\n`;

/** The tracked list's differences from the sources: `[]` when in step. */
export function compareCensus(tracked, fresh) {
  const key = (site) => JSON.stringify(site);
  const known = new Set(tracked.sites.map(key));
  const now = new Set(fresh.sites.map(key));
  const out = [];
  if (tracked.format !== fresh.format) out.push(`format ${tracked.format}, expected ${fresh.format}`);
  for (const site of fresh.sites) if (!known.has(key(site))) out.push(`new or changed: ${key(site)}`);
  for (const site of tracked.sites) if (!now.has(key(site))) out.push(`gone or changed: ${key(site)}`);
  return out;
}

async function main(argv) {
  const check = argv.includes('--check');
  if (argv.some((arg) => arg !== '--check')) { console.error('usage: regex-census.mjs [--check]'); return 64; }
  const fresh = census();
  if (check) {
    const tracked = JSON.parse(readFileSync(CENSUS_FILE, 'utf8'));
    const differences = compareCensus(tracked, fresh);
    for (const line of differences.slice(0, 40)) console.log(`regex census: ${line}`);
    console.log(`regex census: ${fresh.occurrences} occurrences, ${fresh.sites.length} distinct sites in ${fresh.files} files; ${differences.length ? `the tracked list is stale (${differences.length} differences): node scripts/client-conformance/regex-census.mjs` : 'the tracked list is in step'}`);
    return differences.length ? 1 : 0;
  }
  writeFileSync(CENSUS_FILE, serialize(fresh));
  console.log(`regex census: ${fresh.occurrences} occurrences, ${fresh.sites.length} distinct sites in ${fresh.files} files written to ${path.relative(ROOT, CENSUS_FILE)}`);
  return 0;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) process.exitCode = await main(process.argv.slice(2));
