// The app as its user has it: a real window, the real edge, the real server
// entry. Run: node --test packages/app/qa/window.test.mjs, after
// `cargo build -p devryan-app --features driver` and `node scripts/ensure-edge-native.mjs`.
// DEVRYAN_APP_PICTURES=<directory> keeps a picture of every screen.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { afterEach, test } from 'node:test';
import { App, frontPid, until } from './drive.mjs';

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
  assert.deepEqual(await app.ended, { code: 0, signal: null }, app.log);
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
  assert.deepEqual(await app.ended, { code: 0, signal: null }, app.log);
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
  await app.ended;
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
  assert.deepEqual(await app.ended, { code: 0, signal: null }, app.log);
  await app.nothingLeft();
});

test('a quit that interrupts nothing asks nothing', async () => {
  const app = await launch(['ok']);
  await app.sees('Retry');
  await app.quit();
  assert.deepEqual(await app.ended, { code: 0, signal: null }, app.log);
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
  assert.deepEqual(await app.ended, { code: 0, signal: null }, app.log);
  await app.nothingLeft();
});
