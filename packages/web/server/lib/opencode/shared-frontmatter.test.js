import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { afterEach, expect, it } from 'vitest';
import { parseMdFile } from './shared.js';

const root = fs.mkdtempSync(path.join(os.tmpdir(), 'devryan-frontmatter-'));
afterEach(() => fs.rmSync(root, { recursive: true, force: true }));

it('gives every reader its own frontmatter and sees a changed file', () => {
  const file = path.join(root, 'agent.md');
  fs.writeFileSync(file, '---\nname: builder\ntools:\n  read: true\n---\nbody\n');
  const first = parseMdFile(file);
  first.frontmatter.tools.read = false; first.frontmatter.name = 'changed';
  expect(parseMdFile(file)).toEqual({ frontmatter: { name: 'builder', tools: { read: true } }, body: 'body' });
  fs.writeFileSync(file, '---\nname: other\n---\nbody\n');
  expect(parseMdFile(file).frontmatter).toEqual({ name: 'other' });
});
