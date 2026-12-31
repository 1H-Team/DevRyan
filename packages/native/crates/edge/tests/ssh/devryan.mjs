// A stand-in for an installed `devryan` on the made-up remote (tests/ssh/remotes.rs):
// `--version`, and `serve`, which leaves a server behind that proves itself with the
// product's own code and ends when it is told to or when its home is gone.
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const home = process.env.HOME;
const version = fs.readFileSync(path.join(home, 'version'), 'utf8');
const [command, , , , port] = process.argv.slice(2);
if (command === '--version') console.log(`devryan ${version}`);
else if (command === 'serve') {
  fs.appendFileSync(path.join(home, 'started'), `${process.argv.slice(2).join(' ')} password=${process.env.DEVRYAN_UI_PASSWORD ?? ''}\n`);
  spawn(process.execPath, [fileURLToPath(import.meta.url), 'child', '', '', '', port], { detached: true, stdio: 'ignore' }).unref();
  for (let tries = 0; tries < 200; tries += 1) {
    if (await fetch(`http://127.0.0.1:${port}/health`).then(() => true, () => false)) process.exit(0);
    await new Promise((resolve) => setTimeout(resolve, 25));
  }
  process.exit(1);
} else {
  const { sshManagedIdentity, authorizeSshManagedShutdown } = await import(pathToFileURL(fs.readFileSync(path.join(home, 'identity'), 'utf8')));
  const runtimeInstanceId = 'made-up';
  setInterval(() => { if (!fs.existsSync(home) || fs.existsSync(path.join(home, 'gone'))) process.exit(0); }, 100);
  http.createServer(async (req, res) => {
    const url = new URL(req.url, 'http://127.0.0.1');
    req.query = Object.fromEntries(url.searchParams);
    if (url.pathname === '/health') return res.end(JSON.stringify({ sshManaged: sshManagedIdentity(req, { version, runtimeInstanceId }) }));
    let body = '';
    for await (const chunk of req) body += chunk;
    req.body = JSON.parse(body);
    const allowed = authorizeSshManagedShutdown(req, { runtimeInstanceId });
    res.writeHead(allowed ? 200 : 403).end('', () => { if (allowed) process.exit(0); });
  }).listen(Number(port), '127.0.0.1');
}
