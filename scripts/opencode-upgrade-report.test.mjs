// The upgrade report runs at load (it packs the previous release from npm), so
// this test does not import it. It links it instead: every name the script
// imports from a repository module must be an export of that module, or the
// script dies before printing anything (an export deleted elsewhere, X2w B1).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const script = path.join(here, 'opencode-upgrade-report.mjs');

test('every name the upgrade report imports from a repository module is exported by it', async () => {
  const source = readFileSync(script, 'utf8');
  const imports = [...source.matchAll(/^import\s*\{([^}]+)\}\s*from\s*'(\.{1,2}\/[^']+)';/gm)];
  assert.ok(imports.length >= 4, 'the static repository imports were found');
  for (const [, names, specifier] of imports) {
    const module = await import(pathToFileURL(path.resolve(here, specifier)).href);
    for (const name of names.split(',').map((entry) => entry.trim().split(/\s+as\s+/)[0]).filter(Boolean)) {
      assert.ok(name in module, `${specifier} does not export ${name}`);
    }
  }
});
