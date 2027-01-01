// The session list against the real server through the edge: what other clients
// of the server do shows up, and a stream that was cut makes no difference.
// Run: node --test packages/app/qa/sessions.test.mjs, after what window.test.mjs
// needs and `bun scripts/build-native-runtime.mjs`. DEVRYAN_APP_PICTURES=<directory>
// keeps pictures, light and dark.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { runtimeUiTuple } from '../../../scripts/qa/native-backend-ui-diagnostic.mjs';
import { App, frontPid, until } from './drive.mjs';
import { alive, ask, family, makeSession, pause, server, withProfile } from './real-server.mjs';

const pictures = process.env.DEVRYAN_APP_PICTURES;
// A reply that takes some seconds, so that a session is seen at work.
const slow = { fixtureResponder: () => ({ items: Array.from({ length: 12 }, () => ({ type: 'textDelta', text: 'word ' })), reason: 'stop' }), packetDelayMs: 400 };

test('sessions made, renamed and at work elsewhere show, also when the stream was cut', () => withProfile('app-sessions', async ({ root, workspace, env }) => {
  const app = await App.open(server(env, ['--import', new URL(`event-pump.mjs?${encodeURIComponent(root)}`, import.meta.url).href]), { root, keep: true });
  let pids = [];
  try {
    await app.sees('No chats', 180_000);
    pids = family(app.process.pid);
    const rows = async () => (await app.nodes()).filter((node) => node.role === 'tree-item' && node.level === 3).map((node) => ({ name: node.name, says: node.description ?? '' }));
    const names = async () => (await rows()).map(({ name }) => name).sort();
    const shows = (...expected) => until(`the rows ${expected}`, async () => JSON.stringify(await names()) === JSON.stringify(expected.sort()), 20_000)
      .catch(async (error) => { throw new Error(`${error.message}; it has ${JSON.stringify(await app.nodes()).slice(0, 4000)}`, { cause: error }); });
    const rename = (session, title) => ask(app, `/api/session/${session.id}?directory=${encodeURIComponent(workspace)}`, 'PATCH', { title });

    const [one, two] = [await makeSession(app, workspace, 'One'), await makeSession(app, workspace, 'Two')];
    await shows('One', 'Two');
    await rename(two, 'Second');
    await shows('One', 'Second');

    const says = (name, words) => until(`${name} ${words || 'at rest'}`, async () => (await rows()).some((row) => row.name === name && row.says === words), 60_000);
    await ask(app, `/api/session/${one.id}/prompt_async?directory=${encodeURIComponent(workspace)}`, 'POST', {
      agent: 'builder', model: { providerID: runtimeUiTuple.providerID, modelID: runtimeUiTuple.modelID }, variant: runtimeUiTuple.variant, parts: [{ type: 'text', text: 'Say some words.' }] });
    await says('One', 'Session active');
    if (pictures) {
      fs.mkdirSync(pictures, { recursive: true });
      await app.picture(path.join(path.resolve(pictures), 'sessions'));
    }
    assert.notEqual(frontPid(), app.process.pid, 'the window took the focus');
    await says('One', '');

    // Nobody tells the app what happens now.
    const cut = path.join(root, 'cut');
    fs.writeFileSync(cut, '');
    await pause(1_000);
    const three = await makeSession(app, workspace, 'Three');
    await rename(one, 'First');
    await pause(1_500);
    const during = await names();
    fs.rmSync(cut);
    assert.ok(!during.includes('Three') && during.includes('One'), `the stream was not cut: ${during}`);
    await shows('First', 'Second', 'Three');
    await rename(three, 'Third');
    await shows('First', 'Second', 'Third');

    app.process.kill('SIGTERM');
    assert.equal((await app.ended).code, 0, app.log);
    await until('the end of every process', () => !pids.some(alive), 60_000);
  } catch (error) {
    throw new Error(`${error.message}\n${app.log.slice(-3000)}`, { cause: error });
  } finally {
    await app.end();
    for (const pid of pids.filter(alive)) process.kill(pid, 'SIGKILL');
  }
}, slow));
