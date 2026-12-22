// The server runs on the bundled controller as Bun (BUN_BE_BUN=1). Bun reads the
// variable when it starts; inherited, it would turn the controller the server
// starts, and any other compiled Bun program, into a plain Bun. The edge's own
// variables would make a `devryan serve` in a terminal take itself for its child.
import { execFile } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterEach, describe, expect, it } from 'vitest';

const fixture = fileURLToPath(new URL('./be-bun.fixture.mjs', import.meta.url));
const roots = [];
afterEach(() => { for (const root of roots.splice(0)) fs.rmSync(root, { recursive: true, force: true }); });

const environments = async (runtime) => {
  const dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'devryan-be-bun-')));
  roots.push(dir);
  await new Promise((resolve, reject) => {
    execFile(runtime, [fixture, dir], { cwd: path.dirname(fixture), env: { PATH: process.env.PATH, TMPDIR: dir, HOME: dir, BUN_BE_BUN: '1', DEVRYAN_EDGE_DIR: '/edge', DEVRYAN_EDGE_SHELL: '1', CANARY: 'inherited' }, timeout: 60_000, killSignal: 'SIGKILL' }, (error, stdout, stderr) => {
      if (error) reject(new Error(`${error.message}\n${stdout}\n${stderr}`)); else resolve();
    });
  });
  expect(fs.existsSync(path.join(dir, 'done'))).toBe(true);
  return Object.fromEntries(['host', 'ledger', 'cursor', 'git', 'terminal'].map((name) => [name, fs.readFileSync(path.join(dir, `${name}.env`), 'utf8').split('\n')]));
};

describe('BUN_BE_BUN', () => {
  it.each([['Bun', 'bun'], ['Node', process.execPath]])('is seen by no process the server starts (%s)', async (_name, runtime) => {
    const seen = await environments(runtime);
    for (const [name, lines] of Object.entries(seen)) {
      expect(lines.filter((line) => /^(BUN_BE_BUN|DEVRYAN_EDGE_\w+)=/.test(line)), name).toEqual([]);
      expect(lines.some((line) => line.startsWith('PATH=')), name).toBe(true);
    }
    // The others do inherit the server's environment, so the check above says something.
    for (const name of ['ledger', 'cursor', 'git', 'terminal']) expect(seen[name], name).toContain('CANARY=inherited');
    expect(seen.host).not.toContain('CANARY=inherited');
  }, 90_000);

  it('is deleted by the entry\'s first import, before any other module runs', () => {
    const entry = fs.readFileSync(new URL('../../index.js', import.meta.url), 'utf8');
    expect(entry.match(/^import .*$/m)[0]).toBe("import './be-bun.js';");
    const code = fs.readFileSync(new URL('../../be-bun.js', import.meta.url), 'utf8').split('\n').filter((line) => line && !line.startsWith('//'));
    expect(code).toEqual(['delete process.env.BUN_BE_BUN;']);
  });
});
