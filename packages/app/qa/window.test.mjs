// The app as its user has it: a real window, the real edge, the real server
// entry. Run: node --test packages/app/qa/window.test.mjs, after
// `cargo build -p devryan-app --features driver` and `node scripts/ensure-edge-native.mjs`.
// Under scripts/test-isolation-guard.mjs CARGO_TARGET_DIR names another build.
// DEVRYAN_APP_PICTURES=<directory> keeps a picture of every screen.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { afterEach, test as nodeTest } from 'node:test';
import { App, EDGE, endOf, frontPid, until, within } from './drive.mjs';

// Every wait has a limit of its own; this one is for the sum of them.
const test = (name, run) => nodeTest(name, { timeout: 5 * 60_000 }, run);

const open = [];
const launch = async (...args) => { const app = await App.open(...args); open.push(app); return app; };
afterEach(async () => { for (const app of open.splice(0)) await app.end(); });

const pictures = process.env.DEVRYAN_APP_PICTURES;
const picture = async (app, name, window) => {
  assert.notEqual(frontPid(), app.process.pid, 'the window took the focus');
  if (!pictures) return;
  fs.mkdirSync(pictures, { recursive: true });
  await app.picture(path.join(path.resolve(pictures), name), window);
};
const quit = async (app) => {
  app.process.kill('SIGTERM');
  assert.deepEqual(await app.exit(), { code: 0, signal: null }, app.log);
  await app.nothingLeft();
};

test('it starts, signs in, and a stop signal ends it with its server', async () => {
  const app = await launch(['ok']);
  await until('the owner', () => app.milestones['signed-in']);
  assert.equal(app.milestones['first-frame'].length, 1);
  // This fixture has no OpenCode: the page says so and offers another try.
  await app.sees('Retry');
  await quit(app);
});

test('it says that it closes while its server takes its time', async () => {
  const app = await launch(['slow']);
  await app.sees('Retry');
  app.process.kill('SIGTERM');
  await app.sees('Closing DevRyan…');
  await picture(app, 'closing');
  assert.deepEqual(await app.exit(), { code: 0, signal: null }, app.log);
  await app.nothingLeft();
});

for (const [name, find, words] of [
  ['server-lost', 'server', 'The local service stopped unexpectedly.'],
  ['edge-lost', 'edge', 'The connection to the local service was lost.'],
]) {
  test(`${name}: it starts again, says so, and the user can put the notice away`, async () => {
    const app = await launch(['ok']);
    // The fixture's OpenCode start fails, and until it has, its server refuses to close.
    await app.sees('Retry');
    const lost = Date.now();
    process.kill(app[find]().pid, 'SIGKILL');
    await app.sees(`${words} `);
    await picture(app, `${name}-restarting`);
    await app.sees(`${words} DevRyan started it again.`);
    assert.equal(app.milestones['signed-in'].length, 2);
    // The new server waits for the old one, which must end by itself and not by its watchdog's 20 s.
    assert.ok(Date.now() - lost < 15_000, `the old server took too long: ${Date.now() - lost} ms`);
    await picture(app, `${name}-restarted`);
    await app.press('dismiss');
    await until('the notice to go', async () => !(await app.words()).includes('Dismiss'));
    await quit(app);
  });
}

for (const [name, code, title] of [
  ['start-failed', 'bundle_rebind_failed', 'Startup needs attention'],
  ['data-in-use', 'runtime_service_owner_exists', 'Another DevRyan is running'],
  ['restart-computer', 'bundle_reboot_required', 'Restart your computer to continue'],
]) {
  test(`${name}: the screen names it and offers a way on`, async () => {
    const app = await launch(['fail', code]);
    await app.sees(title);
    assert.equal(app.edge() ?? app.server(), undefined, 'the failed start left a process');
    await picture(app, name);
    if (name !== 'restart-computer') {
      await app.press('retry');
      await app.sees(title);
    }
    await quit(app);
  });
}

test('a held start resumes after two yeses, and the app opens', async () => {
  const app = await launch(['held']);
  await app.sees('Runtime recovery is required');
  await picture(app, 'held');
  await app.press('resume');
  await app.sees('Resume the retained runtime and restart DevRyan?');
  await picture(app, 'held-confirm');
  await app.press('confirm-resume');
  await until('the owner', () => app.milestones['signed-in']);
  await quit(app);
});

test('a resume that is refused is told and the start stays held', async () => {
  const app = await launch(['held-refused']);
  await app.sees('Runtime recovery is required');
  await app.press('resume');
  await app.sees('Resume and restart');
  await app.press('confirm-resume');
  await app.sees('The original checkpoint does not verify (bundle_recovery_proof_required)');
  await picture(app, 'held-refused');
  await quit(app);
});

test('an app without its server says so', async () => {
  const app = await launch(null);
  await app.sees('backend_not_configured');
  await quit(app);
});

test('an app that is killed takes its server along', async () => {
  const app = await launch(['ok']);
  await app.sees('Retry');
  app.process.kill('SIGKILL');
  await app.exit();
  await app.nothingLeft();
});

test('it can be stopped while its server still starts', async () => {
  const app = await launch(['silent']);
  await app.sees('Starting DevRyan…');
  await until('the server', () => app.server());
  await picture(app, 'starting');
  await quit(app);
});

test('every window works with the one backend, also through a restart; the last to close hides', async () => {
  const app = await launch(['ok']);
  await app.sees('Retry');
  const [edge, server] = [app.edge().pid, app.server().pid];
  await app.menu('New Window');
  await until('the second window', async () => (await app.keys()).includes('main-2'));
  await app.sees('Retry', undefined, 'main-2');
  assert.deepEqual([app.edge().pid, app.server().pid], [edge, server], 'the window started a backend');
  assert.equal(app.milestones['signed-in'].length, 1);
  await picture(app, 'second-window', 'main-2');

  process.kill(server, 'SIGKILL');
  for (const window of ['main', 'main-2']) await app.sees('The local service stopped unexpectedly. DevRyan started it again.', undefined, window);
  assert.equal(app.milestones['signed-in'].length, 2);
  await app.press('dismiss', 'main-2');
  await until('the notice to go from both', async () => !(await app.words('main')).includes('Dismiss'));

  // A second start shows nothing new: it hands over to the one that runs, and ends.
  // The links it was given go with it.
  const again = app.again('devryan://session/ses_1', 'openchamber://nothing/x');
  assert.equal(again.status, 0, again.stderr);
  await until('the links', () => app.log.includes('a link that opens nothing was ignored'));
  assert.equal(app.log.split('a link that opens nothing').length, 2, app.log);
  assert.equal(app.milestones['first-frame'].length, 1);
  // Rune starts an app again that ends within 5 s of a start no visible window has answered.
  await new Promise((done) => setTimeout(done, 5500));
  assert.notEqual(frontPid(), app.process.pid, 'the window took the focus');
  await quit(app);
});

test('the window comes back in the size it was left in', async () => {
  const app = await launch(null, { keep: true });
  const { root } = app;
  try {
    await app.sees('backend_not_configured');
    fs.mkdirSync(path.join(root, '.config/devryan'), { recursive: true });
    await app.inspector.call('window.resize', { width: 1000, height: 640 });
    const file = path.join(root, '.config/devryan/app-window.json');
    await until('the place', () => fs.existsSync(file) && JSON.parse(fs.readFileSync(file, 'utf8')).width === 1000);
    await quit(app);
    const back = await launch(null, { root });
    await back.sees('backend_not_configured');
    assert.deepEqual(await back.size(), [1000, 640]);
    await quit(back);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test('the appearance chosen in the menu is every window\'s and is kept', async () => {
  const app = await launch(['ok'], { keep: true });
  const { root } = app;
  const file = path.join(root, 'control/bundles/selected/web-data/settings.json');
  const settings = () => (fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, 'utf8')) : {});
  try {
    await app.sees('Retry');
    for (const [title, variant] of [['Dark Theme', 'dark'], ['Light Theme', 'light']]) {
      await app.menu(title);
      await until(`${variant} in the settings`, () => settings().themeVariant === variant && settings().useSystemTheme === false);
    }
    await quit(app);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test('a quit asks first when it would interrupt work', async () => {
  const app = await launch(['busy']);
  await app.sees('Retry');
  await app.quit();
  await app.sees('DevRyan detected 1 running scheduled task. Quitting now will stop owned background processes and may interrupt pending work.');
  await picture(app, 'quit-question');
  await app.press('cancel');
  await until('the question to go', async () => !(await app.words()).includes('Quit Now'));
  await app.quit();
  await app.sees('Quit Now');
  await app.press('quit-now');
  assert.deepEqual(await app.exit(), { code: 0, signal: null }, app.log);
  await app.nothingLeft();
});

test('a quit that interrupts nothing asks nothing', async () => {
  const app = await launch(['ok']);
  await app.sees('Retry');
  await app.quit();
  assert.deepEqual(await app.exit(), { code: 0, signal: null }, app.log);
  await app.nothingLeft();
});

test('a wait for the previous DevRyan says so after a while, and need not be waited for', async () => {
  const app = await launch(['previous']);
  await app.sees('Waiting for the previous DevRyan to finish closing…');
  const since = Date.now();
  await app.sees('Quit DevRyan');
  assert.ok(Date.now() - since > 3000, 'a normal wait is not remarked on');
  await picture(app, 'previous-stays');
  await app.press('quit');
  assert.deepEqual(await app.exit(), { code: 0, signal: null }, app.log);
  await app.nothingLeft();
});

/** An app whose first window shows the DevRyan at `url`. */
const launchAt = async (url, label = 'Office') => {
  const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'dra-qa-')));
  const data = path.join(root, '.config/devryan');
  fs.mkdirSync(data, { recursive: true, mode: 0o700 });
  fs.writeFileSync(path.join(data, 'settings.json'), JSON.stringify({ desktopDefaultHostId: 'office', desktopHosts: [{ id: 'office', label, url }] }));
  return launch(null, { root });
};

/** The real server entry with a password, behind an edge that no app owns, as `devryan serve` starts it. */
const serverWithPassword = async (uiPassword) => {
  const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'dra-qa-')));
  const fixture = path.resolve(import.meta.dirname, '../../web/server/lib/edge/app-shell-application.fixture.mjs');
  const edge = spawn(EDGE, ['serve', '--listen', '127.0.0.1:0', '--spawn', '--secrets-fd', '3', '--', 'node', fixture, root, '--hold-start'], {
    env: { PATH: process.env.PATH, TMPDIR: os.tmpdir(), HOME: root }, stdio: ['ignore', 'pipe', 'pipe', 'pipe'],
  });
  const ended = endOf(edge);
  let said = '';
  let log = '';
  edge.stdout.on('data', (text) => { said += text; });
  edge.stderr.on('data', (text) => { log += text; });
  edge.stdio[3].end(JSON.stringify({ uiPassword }));
  const listen = () => /"listen":"([^"]+)"/.exec(said)?.[1];
  // The edge ends its server itself.
  const end = async () => {
    edge.kill('SIGTERM');
    // Its watchdog ends the server of an edge that is killed.
    await within(ended, `the end of the other server's edge\n${log}`, 30_000).finally(() => { edge.kill('SIGKILL'); });
    fs.rmSync(root, { recursive: true, force: true });
  };
  try {
    await until('the other server', () => listen() ?? (edge.exitCode !== null && assert.fail(log)));
  } catch (error) { await end(); throw new Error(`${error.message}\n${log}`, { cause: error }); }
  return { url: `http://${listen()}`, end };
};

test('the real server of another DevRyan lets a person in with its password', async () => {
  const password = `made-up-${process.pid}`;
  const other = await serverWithPassword(password);
  try {
    const app = await launchAt(other.url);
    const enter = async (text) => { await app.press('password'); await app.inspector.call('input', { type: 'type', text }); await app.press('connect'); };
    await app.sees('Unlock DevRyan');
    await picture(app, 'unlock');
    await enter('not this');
    await app.sees('Incorrect password. Try again.');
    await enter(password);
    // The page reads the stream with the new session: this server's OpenCode does not come up.
    await app.sees('its OpenCode is not ready yet');
    assert.ok(!app.log.includes(password), 'the password is in the log');
    await quit(app);

    const left = await launchAt(other.url);
    await left.sees('Unlock DevRyan');
    await left.press('use-local');
    await left.sees('backend_not_configured');
    await quit(left);
  } finally { await other.end(); }
});

test('a person signs in to a server with accounts, and a server that is away is said', async () => {
  const server = http.createServer(async (request, response) => {
    let body = '';
    for await (const part of request) body += part;
    const inside = body.includes('made up') || request.headers.cookie === 's=1';
    const answer = (status, value, headers = {}) => { response.writeHead(status, { 'Content-Type': 'application/json', ...headers }); response.end(JSON.stringify(value)); };
    if (request.url === '/health') answer(200, { status: 'ok', openchamberVersion: '1.2.20' });
    else if (request.url === '/auth/session') answer(inside ? 200 : 401, { authenticated: inside, mode: 'multi-user' }, inside ? { 'Set-Cookie': 's=1; Path=/; HttpOnly' } : {});
    else if (!inside) answer(401, { error: 'Authentication required' });
    else if (request.url === '/api/global/event') { response.writeHead(200, { 'Content-Type': 'text/event-stream' }); response.write('event: devryan.subscription-ready\ndata: {}\n\n'); }
    else if (request.url === '/api/config/settings') answer(200, { projects: [{ id: 'one', path: '/one' }], activeProjectId: 'one' });
    else if (request.url.startsWith('/api/experimental/session?')) answer(200, ['Alpha chat', 'Beta chat'].map((title) => ({ id: title, title, directory: '/one', time: { created: 1, updated: 1 } })));
    else answer(200, request.url === '/api/session-activity' ? {} : []);
  });
  await new Promise((done) => { server.listen(0, '127.0.0.1', done); });
  const url = `http://127.0.0.1:${server.address().port}`;
  try {
    const app = await launchAt(url);
    const type = async (key, text) => { await app.press(key); await app.inspector.call('input', { type: 'type', text }); };
    await app.sees('Use the account assigned by your administrator.');
    await picture(app, 'sign-in');
    await type('email', 'one@example.com');
    await type('password', 'not this');
    await app.press('connect');
    await app.sees('Incorrect password. Try again.');
    await picture(app, 'sign-in-wrong');
    await type('password', 'made up');
    await app.press('connect');
    await app.sees('Alpha chat');
    await app.sees('Beta chat');
    await quit(app);
  } finally {
    server.closeAllConnections();
    await new Promise((done) => { server.close(done); });
  }
  const app = await launchAt(url);
  await app.sees('Could not connect to "Office".');
  await picture(app, 'server-away');
  await quit(app);
});
