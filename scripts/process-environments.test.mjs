// Every program the server's product code starts says which environment it gets.
// A start that names none, or hands on the server's `process.env`, passes the
// server's launch secrets to a program whose environment stays readable to the
// system user's other processes. A program the server starts for itself gets
// `withoutLaunchSecrets` (packages/shared-runtime/lib/launch-secret-names.js);
// a start that needs more is in EXCEPTIONS with its reason.
//
// Known limits: names are followed within one file (imports, defaults, aliases,
// promisify), an environment kept in a variable is not looked into, and code in
// a string (the preload of session-execution.js) is not read.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { isTestImporter } from './check-import-boundaries.mjs';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const ts = createRequire(path.join(root, 'package.json'))('@typescript/typescript6');
const SCOPES = ['packages/web/server', 'packages/web/bin', 'packages/harness-runtime', 'packages/orchestration-runtime', 'packages/cursor-sdk-runtime', 'packages/shared-runtime'];

// `file start(first argument)` of each start that hands on more, and why.
const CLI = 'the CLI checks or stops a program and waits for it; it ends before the CLI does';
const OWNER = "the owner's own; a managed user's gets the managed list";
const EXCEPTIONS = {
  'packages/cursor-sdk-runtime/index.js spawn(command)': `the Git that compares the workspace: ${OWNER}`,
  'packages/web/bin/cli.js spawnSync(BUN_BIN)': CLI,
  "packages/web/bin/cli.js spawnSyncImpl('powershell.exe')": CLI,
  "packages/web/bin/cli.js spawnSyncImpl('ps')": CLI,
  "packages/web/bin/cli.js spawnSync('taskkill')": CLI,
  "packages/web/server/lib/github/gh-cli-credential.js execFileSync('gh')": 'gh reads GH_TOKEN and the like',
  'packages/web/server/lib/opencode/env-runtime.js executeProbe(executable)': "the login shell, asked for the owner's settings, runs the owner's startup files",
  'packages/web/server/lib/opencode/user-profile-provisioning.js spawnChild(command)': 'bun installs the profile\'s dependencies, perhaps from a registry that needs a token',
  'packages/web/server/lib/terminal/native-environment.js spawn()': 'calls the terminal start below',
  'packages/web/server/lib/terminal/runtime.js bunPty.spawn(...args)': `a terminal, its options from the start below: ${OWNER}`,
  'packages/web/server/lib/terminal/runtime.js pty.spawn(shell)': `a terminal, its environment in ptyOptions: ${OWNER}`,
};

const MODULE = /^(?:node:)?child_process$|^(?:bun|node)-pty$/;
const START = /^(?:spawn|spawnSync|execFile|execFileSync|execSync|fork)$/;
// Injected starts keep one of these names.
const INJECTED = /^(?:spawn|execFile)(?:Sync)?(?:Impl|Child|Async)?$/;

/** Every start in a source: `{ line, start, given }`, `given` being the text of its environment, if it names one. */
function programStarts(file, source) {
  const tree = ts.createSourceFile(file, source, ts.ScriptTarget.Latest, true);
  const names = new Set();
  const each = (node, visit) => { visit(node); node.forEachChild((child) => each(child, visit)); };
  const fromModule = (node) => {
    if (ts.isAwaitExpression(node) || ts.isParenthesizedExpression(node)) return fromModule(node.expression);
    return ts.isCallExpression(node) && node.arguments.length === 1 && ts.isStringLiteral(node.arguments[0]) && MODULE.test(node.arguments[0].text);
  };
  // Whether an expression's value is one of the starts, through `??`, `? :` and promisify().
  const isStart = (node) => {
    if (ts.isIdentifier(node)) return names.has(node.text);
    if (ts.isParenthesizedExpression(node)) return isStart(node.expression);
    if (ts.isConditionalExpression(node)) return isStart(node.whenTrue) || isStart(node.whenFalse);
    if (ts.isBinaryExpression(node)) return isStart(node.left) || isStart(node.right);
    return ts.isCallExpression(node) && node.expression.getText() === 'promisify' && node.arguments.some(isStart);
  };
  for (let before = -1; before !== names.size;) {
    before = names.size;
    each(tree, (node) => {
      if (ts.isImportDeclaration(node) && MODULE.test(node.moduleSpecifier.text) && node.importClause?.namedBindings && ts.isNamedImports(node.importClause.namedBindings)) {
        for (const { name, propertyName } of node.importClause.namedBindings.elements) if (START.test((propertyName ?? name).text) || (propertyName ?? name).text === 'exec') names.add(name.text);
      }
      if (ts.isVariableDeclaration(node) && node.initializer && ts.isObjectBindingPattern(node.name) && fromModule(node.initializer)) for (const { name } of node.name.elements) names.add(name.getText());
      if ((ts.isVariableDeclaration(node) || ts.isParameter(node) || ts.isBindingElement(node)) && node.initializer && ts.isIdentifier(node.name) && isStart(node.initializer)) names.add(node.name.text);
    });
  }
  const starts = [];
  each(tree, (node) => {
    if (!ts.isCallExpression(node)) return;
    const callee = node.expression;
    const name = ts.isIdentifier(callee) ? callee.text : ts.isPropertyAccessExpression(callee) ? callee.name.text : '';
    if (!INJECTED.test(name) && !(ts.isIdentifier(callee) && names.has(name))) return;
    let given = null;
    for (const argument of node.arguments) {
      if (!ts.isObjectLiteralExpression(argument)) continue;
      for (const property of argument.properties) {
        if (property.name?.getText() === 'env') given = ts.isPropertyAssignment(property) ? property.initializer.getText() : 'env';
      }
    }
    const first = node.arguments[0]?.getText().replace(/\s+/g, ' ').slice(0, 60) ?? '';
    starts.push({ line: tree.getLineAndCharacterOfPosition(node.getStart()).line + 1, start: `${callee.getText()}(${first})`, given: given?.replace(/\s+/g, ' ') ?? null });
  });
  return starts;
}

/** Whether a start hands on the server's whole environment: it names none, or `process.env` itself. */
const handsOnEverything = ({ given }) => given === null || /\bprocess\.env\b(?!\s*[.?[])/.test(given.replace(/\b\w+\(process\.env\b[^)]*\)/g, ''));

const productStarts = () => execFileSync('git', ['ls-files', '--cached', '--others', '--exclude-standard', ...SCOPES], { cwd: root, encoding: 'utf8' })
  .split('\n').filter((file) => /\.(?:[cm]?js|ts)$/.test(file) && !/\.d\.ts$|\.fixture\.|\/native\/|\/fixtures\/|\/test-[^/]+\.js$/.test(file) && !isTestImporter(file) && existsSync(path.join(root, file)))
  .flatMap((file) => programStarts(file, readFileSync(path.join(root, file), 'utf8')).map((start) => ({ file, ...start })));

test('every program the product starts names its environment, or is an exception with a reason', () => {
  const starts = productStarts();
  assert.ok(starts.length > 50, `only ${starts.length} starts found: the check no longer sees them`);
  const open = starts.filter(handsOnEverything);
  const key = ({ file, start }) => `${file} ${start}`;
  assert.deepEqual(open.filter((start) => !EXCEPTIONS[key(start)]).map((start) => `${start.file}:${start.line} ${start.start}`), [],
    'give the program `env: withoutLaunchSecrets(process.env)`, or add an exception with its reason');
  assert.deepEqual(Object.keys(EXCEPTIONS).filter((entry) => !open.some((start) => key(start) === entry)), [], 'remove exceptions that no longer apply');
});

test('the check follows a start through aliases, defaults and promisify, and tells the environments apart', () => {
  const open = (body) => programStarts('packages/web/server/planted.js', `import { execFile, spawn as start } from 'node:child_process';\n${body}`).map(handsOnEverything);
  assert.deepEqual(open("start('a'); start('a', [], { env: withoutLaunchSecrets(process.env) });"), [true, false]);
  assert.deepEqual(open("const run = promisify(execFile); run('a', [], { timeout: 1 });"), [true]);
  assert.deepEqual(open("const f = ({ launch = start }) => launch('a', [], { env: { ...process.env, A: '1' } });"), [true]);
  assert.deepEqual(open("const g = options.start ?? start; g('a', [], { env: { PATH: process.env.PATH } });"), [false]);
  assert.deepEqual(open("async () => { const { exec } = await import('child_process'); exec('a'); }; /x/.exec('a');"), [true]);
  assert.deepEqual(open("deps.spawnImpl('a', [], { stdio: 'ignore' });"), [true]);
});
