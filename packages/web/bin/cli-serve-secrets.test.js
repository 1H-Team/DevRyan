import { execFile, execFileSync } from 'node:child_process';
import fs from 'node:fs/promises';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

const execFileAsync = promisify(execFile);
const WEB = path.join(import.meta.dirname, '..');
const bun = (() => {
  try { return execFileSync('/bin/sh', ['-c', 'command -v bun'], { encoding: 'utf8' }).trim(); } catch { return ''; }
})();

let root;
let serverPid;
beforeEach(async () => { root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-serve-secrets-'))); serverPid = null; });
afterEach(async () => {
  if (serverPid) try { process.kill(serverPid, 'SIGKILL'); } catch { /* It ended. */ }
  await fs.rm(root, { recursive: true, force: true });
});

const freePort = () => new Promise((resolve, reject) => {
  const server = net.createServer();
  server.once('error', reject);
  server.listen(0, '127.0.0.1', () => { const { port } = server.address(); server.close(() => resolve(port)); });
});

// The real CLI and the real server entry, with everything the entry starts
// after the secrets have arrived replaced: its first step reports the settings
// it sees, announces the port and stays alive. No profile is opened.
const install = async () => {
  const web = path.join(root, 'web');
  const linkAll = async (relative, ...own) => {
    await fs.mkdir(path.join(web, relative), { recursive: true });
    for (const name of await fs.readdir(path.join(WEB, relative))) {
      if (!own.includes(name)) await fs.symlink(path.join(WEB, relative, name), path.join(web, relative, name));
    }
  };
  await fs.cp(path.join(WEB, 'bin'), path.join(web, 'bin'), { recursive: true });
  await fs.copyFile(path.join(WEB, 'package.json'), path.join(web, 'package.json'));
  await fs.symlink(path.join(WEB, 'node_modules'), path.join(web, 'node_modules'));
  await linkAll('server', 'lib', 'index.js');
  await fs.copyFile(path.join(WEB, 'server', 'index.js'), path.join(web, 'server', 'index.js'));
  await linkAll('server/lib', 'opencode');
  await linkAll('server/lib/opencode', 'runtime-host');
  await linkAll('server/lib/opencode/runtime-host', 'data-root-startup.js');
  await fs.writeFile(path.join(web, 'server/lib/opencode/runtime-host/data-root-startup.js'), `
    import fs from 'node:fs';
    export const migrateDataRootAtStartup = async () => {
      if (!process.argv[1].endsWith('index.js')) return;
      fs.writeFileSync(${JSON.stringify(path.join(root, 'seen.json'))}, JSON.stringify(process.env));
      process.send({ type: 'devryan:ready', port: Number(process.env.DEVRYAN_PORT) });
      setInterval(() => {}, 1000);
      await new Promise(() => {});
    };
  `);
  return path.join(web, 'bin', 'cli.js');
};

describe.skipIf(process.platform === 'win32')('devryan serve in the background', () => {
  it.each([['Node', '/made-up/bun'], ...(bun ? [['Bun', bun]] : [])])(
    'gives a %s server its secrets without leaving them in its initial environment', async (_, bunBinary) => {
      const cli = await install();
      const port = await freePort();
      const env = {
        PATH: process.env.PATH, HOME: root, DEVRYAN_DATA_DIR: path.join(root, 'data'), BUN_BINARY: bunBinary,
        https_proxy: 'http://127.0.0.1:9', http_proxy: 'http://127.0.0.1:9',
        DEVRYAN_UI_PASSWORD: 'made-up-ui-value', SUPABASE_SECRET_KEY: 'made-up-key-value', ACME_SETTING: 'made-up-plain-value',
      };

      const { stdout } = await execFileAsync(process.execPath, [cli, 'serve', '--json', '--port', String(port)], { env, cwd: root });
      serverPid = JSON.parse(stdout).pid;

      const outside = process.platform === 'linux' ? await fs.readFile(`/proc/${serverPid}/environ`, 'utf8')
        : (await execFileAsync('/bin/ps', ['-E', '-ww', '-o', 'command=', '-p', String(serverPid)])).stdout;
      const seen = JSON.parse(await fs.readFile(path.join(root, 'seen.json'), 'utf8'));
      const names = ['DEVRYAN_UI_PASSWORD', 'SUPABASE_SECRET_KEY', 'ACME_SETTING'];
      expect(names.filter((name) => seen[name] === env[name])).toEqual(names);
      expect(names.filter((name) => outside.includes(env[name]))).toEqual(['ACME_SETTING']);
    }, 30_000);
});
