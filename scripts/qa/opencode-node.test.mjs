import { expect, test } from 'bun:test';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { pathToFileURL } from 'node:url';
import { electronNodeCommand, parsesExplicitResourceManagement, runUnderOpenCodeNode } from './opencode-node.mjs';

const repository = path.resolve(import.meta.dirname, '../..');
// A declaration Node 22's V8 cannot parse (OpenCode 2.6: @opencode/util/dist/flock.js).
const resourceDeclaration = /^\s*(?:await\s+)?using\s+[A-Za-z_$][\w$]*\s*=/m;
const importPattern = /(?:(?:^|[\s;])(?:import|export)\s*(?:[^'"`;]*?\sfrom\s*)?|import\(\s*)['"]([^'"]+)['"]/g;

/** Static and literal dynamic imports from `entry` (comments removed), resolved as the runtime would. */
function reachedFiles(entry) {
  const seen = new Set([entry]), queue = [entry];
  while (queue.length) {
    const file = queue.shift();
    const source = fs.readFileSync(file, 'utf8').replace(/\/\*[\s\S]*?\*\//g, '').replace(/^\s*\/\/.*$/gm, '');
    for (const [, specifier] of source.matchAll(importPattern)) {
      if (/^(node|bun):/.test(specifier)) continue;
      let resolved;
      try { resolved = fs.realpathSync(Bun.resolveSync(specifier, path.dirname(file))); } catch { continue; }
      if (seen.has(resolved) || !/\.(?:[cm]?js|ts)$/.test(resolved)) continue;
      seen.add(resolved); queue.push(resolved);
    }
  }
  return [...seen];
}
const unparseableOnNode22 = entry => reachedFiles(entry).filter(file => file.includes(`${path.sep}node_modules${path.sep}`)
  && resourceDeclaration.test(fs.readFileSync(file, 'utf8'))).map(file => path.relative(repository, file));

// Every `node scripts/...` step of the workflows (release.yml pins setup-node 22), plus the
// standalone server, which the CLI and the release upgrade lanes' candidate hop run under plain Node.
const nodeEntries = () => {
  const entries = new Set(['packages/web/server/index.js']);
  for (const workflow of ['release.yml', 'ci.yml']) {
    const text = fs.readFileSync(path.join(repository, '.github/workflows', workflow), 'utf8');
    for (const [, script] of text.matchAll(/\bnode (scripts\/[^\s"']+\.m?js)/g)) {
      entries.add(fs.existsSync(path.join(repository, script)) ? script : path.join('packages/electron', script));
    }
  }
  return [...entries].sort();
};

test('the engine running this suite parses explicit resource management', () => {
  expect(parsesExplicitResourceManagement()).toBe(true);
});

test('under a Node that cannot parse OpenCode 2.6 the entry re-runs under Electron Node, never another Node', () => {
  const calls = [];
  const spawn = (command, args, options) => { calls.push({ command, args, runAsNode: options.env.ELECTRON_RUN_AS_NODE, stdio: options.stdio }); return { status: 3 }; };
  const command = () => ({ command: '/fixture/Electron', env: { ELECTRON_RUN_AS_NODE: '1' } });
  expect(runUnderOpenCodeNode('/fixture/entry.mjs', ['--flag'], { parses: true, command, spawn })).toBeNull();
  expect(calls).toEqual([]);
  expect(runUnderOpenCodeNode('/fixture/entry.mjs', ['--flag'], { parses: false, command, spawn })).toBe(3);
  expect(calls).toEqual([{ command: '/fixture/Electron', args: ['/fixture/entry.mjs', '--flag'], runAsNode: '1', stdio: 'inherit' }]);
  expect(() => runUnderOpenCodeNode('/fixture/entry.mjs', [], { parses: false, spawn, command: () => { throw new Error('electron missing'); } })).toThrow('electron missing');
});

test('no workflow Node step and not the standalone server loads code Node 22 cannot parse', () => {
  const entries = nodeEntries();
  expect(entries).toContain('scripts/qa/release-visual-qa.mjs');
  const reached = Object.fromEntries(entries.map(entry => [entry, unparseableOnNode22(path.join(repository, entry))]).filter(([, files]) => files.length));
  expect(reached).toEqual({});
});

test('the final-DMG smoke reaches OpenCode 2.6 and so re-runs itself under Electron Node', () => {
  const entry = path.join(repository, 'scripts/qa/release-final-dmg-smoke.mjs');
  expect(unparseableOnNode22(entry).some(file => file.endsWith('@opencode/util/dist/flock.js'))).toBe(true);
  expect(reachedFiles(entry)).toContain(path.join(repository, 'scripts/qa/opencode-node.mjs'));
});

test('Electron Node runs with asar support off, so a packaged app.asar stays a file', () => {
  expect(electronNodeCommand({ load: () => '/fixture/Electron' })).toEqual({ command: '/fixture/Electron', env: { ELECTRON_RUN_AS_NODE: '1', ELECTRON_NO_ASAR: '1' } });
});

// Regression for P2 run 2: under Electron's Node with asar support on, `fs` treats a real `.asar`
// as a directory and the packaged-app size check's `readAsarHeader` fails (ENOENT). The helper's
// own environment keeps it a file. The archive is written in the temp dir the way @electron/asar
// does; only the dev electron binary runs, as Node, never a packaged app.
test('readAsarHeader reads a real asar under the helper Electron Node environment and fails with asar support on', () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'devryan-electron-asar-'));
  try {
    const header = { files: { 'main.mjs': { size: 2, offset: '0' } } };
    const json = Buffer.from(JSON.stringify(header), 'utf8'), padded = Math.ceil(json.length / 4) * 4, prefix = Buffer.alloc(16);
    prefix.writeUInt32LE(4, 0); prefix.writeUInt32LE(padded + 8, 4); prefix.writeUInt32LE(padded + 4, 8); prefix.writeUInt32LE(json.length, 12);
    const archive = path.join(root, 'app.asar');
    fs.writeFileSync(archive, Buffer.concat([prefix, json, Buffer.alloc(padded - json.length), Buffer.from('{}')]));
    const check = pathToFileURL(path.join(repository, 'scripts', 'check-packaged-app.mjs')).href;
    const probe = `import(${JSON.stringify(check)}).then(m=>{console.log(JSON.stringify(m.readAsarHeader(process.argv[1])));}).catch(e=>{console.error(e.code??e.message);process.exit(2);})`;
    const runtime = electronNodeCommand();
    const run = env => spawnSync(runtime.command, ['-e', probe, archive], { encoding: 'utf8', env: { PATH: process.env.PATH ?? '', HOME: root, ...env } });
    const helper = run(runtime.env);
    expect({ status: helper.status, stderr: helper.stderr.trim() }).toEqual({ status: 0, stderr: '' });
    expect(JSON.parse(helper.stdout)).toEqual(header);
    const asarOn = run({ ELECTRON_RUN_AS_NODE: '1' });
    expect(asarOn.status).toBe(2);
  } finally { fs.rmSync(root, { recursive: true, force: true }); }
});
