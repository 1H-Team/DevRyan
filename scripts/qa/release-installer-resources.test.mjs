import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { afterEach, beforeEach, test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { classifyQualificationFailure } from './release-qualification-failure.mjs';
import { expectedPrograms, extractInstallerResources, installShippedPrograms, installerRuntime } from './release-installer-resources.mjs';

const EDGE = 'server/lib/edge/native/devryan-edge';
const unpacked = file => `app.asar.unpacked/node_modules/@devryan/web/${file}`;
let root;
beforeEach(async () => { root = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-installer-resources-')); });
afterEach(() => fs.rm(root, { recursive: true, force: true }));

const write = async (file, bytes, mode = 0o644) => { await fs.mkdir(path.dirname(file), { recursive: true }); await fs.writeFile(file, bytes, { mode }); };
async function tree(name, required) {
  const source = path.join(root, name);
  await write(path.join(source, 'packages/web/package.json'), '{"name":"@devryan/web"}');
  if (required !== null) await write(path.join(source, 'scripts/packaged-app.config.mjs'), `export default ${JSON.stringify(required ? { required } : { forbidden: [] })};`);
  return source;
}
const required = [{ id: 'edge-native-binary', path: unpacked(EDGE) }, { id: 'edge-native-provenance', path: `${unpacked(EDGE)}.json` }];
async function installer(name, { bytes = 'shipped edge', mode = 0o755, recorded = bytes } = {}) {
  const resources = path.join(root, name), sha256 = createHash('sha256').update(recorded).digest('hex');
  await write(path.join(resources, unpacked(EDGE)), bytes, mode);
  await write(path.join(resources, `${unpacked(EDGE)}.json`), JSON.stringify({ schemaVersion: 1, binary: 'devryan-edge', bytes: Buffer.byteLength(recorded), sha256, build: 'edge+x' }));
  return resources;
}

test('a tree that requires a program gets the shipped bytes, provenance and mode beside the module that starts it', async () => {
  const source = await tree('source', required), resources = await installer('resources');
  const installed = await installShippedPrograms({ source, resources });
  const target = path.join(source, 'packages/web', EDGE);
  assert.equal(await fs.readFile(target, 'utf8'), 'shipped edge');
  assert.equal((await fs.stat(target)).mode & 0o777, 0o755);
  assert.equal(await fs.readFile(`${target}.json`, 'utf8'), await fs.readFile(path.join(resources, `${unpacked(EDGE)}.json`), 'utf8'));
  assert.deepEqual(installed.map(row => row.name), ['devryan-edge']);
});

test('a release that ships no programs needs none from its installer', async () => {
  for (const source of [await tree('v2.0.14', undefined), await tree('v2.0.0', null)]) {
    assert.deepEqual(await installShippedPrograms({ source, resources: path.join(root, 'absent') }), []);
    await assert.rejects(fs.stat(path.join(source, 'packages/web/server')), { code: 'ENOENT' });
  }
});

test('a missing, altered or non-executable shipped program is a product failure that names it', async () => {
  const cases = [[path.join(root, 'empty'), /expects devryan-edge \(edge-native-binary\) from the installer: missing/],
    [await installer('altered', { recorded: 'other bytes!' }), /devryan-edge.*provenance_sha256_mismatch/],
    [await installer('mode', { mode: 0o644 }), /devryan-edge is not executable/]];
  for (const [index, [resources, message]] of cases.entries()) {
    const source = await tree(`source-${index}`, required);
    await assert.rejects(installShippedPrograms({ source, resources }), error => {
      assert.match(error.message, message); assert.equal(error.code, 'qa_release_upgrade_program');
      assert.equal(classifyQualificationFailure(error), 'product'); return true;
    });
    await assert.rejects(fs.stat(path.join(source, 'packages/web', EDGE)), { code: 'ENOENT' });
  }
});

test('a program built in the tree is never run nor replaced', async () => {
  const source = await tree('source', required), target = path.join(source, 'packages/web', EDGE);
  await write(target, 'built here', 0o755);
  await assert.rejects(installShippedPrograms({ source, resources: await installer('resources') }), /already holds devryan-edge/);
  assert.equal(await fs.readFile(target, 'utf8'), 'built here');
});

test('a required artifact packed inside app.asar must be tracked in the tree', async () => {
  const wasm = file => `app.asar/node_modules/@devryan/web/lib/${file}`;
  const source = await tree('source', [{ id: 'core', path: wasm('core.wasm') }, { id: 'core-provenance', path: wasm('core.json') }]);
  await assert.rejects(installShippedPrograms({ source, resources: root }), /requires core, which neither/);
  await write(path.join(source, 'packages/web/lib/core.wasm'), 'tracked');
  assert.deepEqual(await installShippedPrograms({ source, resources: root }), []);
});

test('extraction keeps the Resources layout and tolerates an installer without unpacked packages', async () => {
  for (const withPrograms of [true, false]) {
    const mount = path.join(root, `mount-${withPrograms}`), target = path.join(root, `target-${withPrograms}`);
    const resources = path.join(mount, 'DevRyan.app/Contents/Resources');
    const withMount = async (dmg, at, operation) => {
      assert.deepEqual([dmg, at], ['/installer.dmg', mount]);
      await write(path.join(resources, 'revert-runtime/darwin-arm64/native-bundle.json'), '{}');
      if (withPrograms) await write(path.join(resources, unpacked(EDGE)), 'edge', 0o755);
      await operation();
    };
    assert.equal(await extractInstallerResources({ dmg: '/installer.dmg', mount, target, withMount, copy: (from, to) => fs.cp(from, to, { recursive: true }) }), target);
    assert.equal(await fs.readFile(path.join(installerRuntime(target), 'native-bundle.json'), 'utf8'), '{}');
    assert.equal(await fs.readFile(path.join(target, unpacked(EDGE)), 'utf8').catch(() => null), withPrograms ? 'edge' : null);
  }
});

test('this checkout requires both programs its server starts', async () => {
  const names = (await expectedPrograms(fileURLToPath(new URL('../../', import.meta.url)))).map(row => path.basename(row.path));
  for (const name of ['devryan-edge', 'devryan-ledger']) assert.ok(names.includes(name), name);
});
