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
const picture = async (app, name) => {
  assert.notEqual(frontPid(), app.process.pid, 'the window took the focus');
  if (!pictures) return;
  fs.mkdirSync(pictures, { recursive: true });
  await app.picture(path.join(path.resolve(pictures), `${name}.png`));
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
