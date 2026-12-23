// Which requests the server answers when a browser says who made it send them:
// the real application.js behind the real edge (../edge/held-application.fixture.mjs),
// in each sign-in mode, and started by the edge (`devryan-edge serve --spawn`,
// ../edge/app-shell-application.fixture.mjs). With an app (`--spawn --shell`) it is
// asked in crates/edge/tests/app_shell.rs.
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { edgeEligibility } from '../edge/native-edge.js';

const fixture = fileURLToPath(new URL('../edge/held-application.fixture.mjs', import.meta.url));
const spawnedFixture = fileURLToPath(new URL('../edge/app-shell-application.fixture.mjs', import.meta.url));
const PASSWORD = 'made-up-ui-value';
const SUPABASE = { DEVRYAN_SUPABASE_URL: 'http://supabase.invalid', DEVRYAN_SUPABASE_PUBLISHABLE_KEY: 'made-up-a', DEVRYAN_SUPABASE_SECRET_KEY: 'made-up-b' };

const start = async (env, { supabaseOff, spawned }) => {
  const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'devryan-request-boundary-')));
  if (supabaseOff) {
    const data = path.join(root, 'control', 'bundles', 'selected', 'web-data');
    fs.mkdirSync(data, { recursive: true, mode: 0o700 });
    fs.writeFileSync(path.join(data, 'supabase-connection.json'), '{"version":1,"enabled":false}', { mode: 0o600 });
  }
  // The built app, made up: its pages are the server's, whatever they say.
  const dist = path.join(root, 'dist');
  fs.mkdirSync(dist);
  for (const page of ['index.html', 'browser.html']) fs.writeFileSync(path.join(dist, page), '<!doctype html><title>made up</title>');
  const options = { env: { PATH: process.env.PATH, TMPDIR: os.tmpdir(), HOME: root, DEVRYAN_DIST_DIR: dist, ...env }, stdio: ['pipe', 'pipe', 'pipe'] };
  const child = spawned
    ? spawn(edgeEligibility().binary, ['serve', '--listen', '127.0.0.1:0', '--spawn', '--', process.execPath, spawnedFixture, root, '--hold-start'], options)
    : spawn(process.execPath, [fixture, root, 'serve'], options);
  const ended = new Promise((resolve) => child.once('exit', resolve));
  const stop = async () => {
    if (spawned) child.kill('SIGTERM'); else child.stdin.end();
    const timer = setTimeout(() => child.kill('SIGKILL'), 25_000);
    await ended; clearTimeout(timer);
    fs.rmSync(root, { recursive: true, force: true });
  };
  let output = '';
  try {
    const port = await new Promise((resolve, reject) => {
      const read = (text) => { output += text; const said = /^SERVING (\d+)$/m.exec(output) ?? /"event":"ready".*"listen":"127\.0\.0\.1:(\d+)"|"listen":"127\.0\.0\.1:(\d+)".*"event":"ready"/.exec(output); if (said) resolve(Number(said[1] ?? said[2])); };
      child.stdout.on('data', read); child.stderr.on('data', read);
      void ended.then(() => reject(new Error(`the server ended\n${output}`)));
    });
    return { port, stop };
  } catch (error) { await stop(); throw error; }
};

/** One request; an accepted upgrade is status 101. */
const send = (port, method, target, headers = {}, body) => new Promise((resolve, reject) => {
  const request = http.request({ host: '127.0.0.1', port, method, path: target, agent: false, headers: { Host: `localhost:${port}`, ...headers } }, (response) => {
    const answer = (text) => { response.destroy(); resolve({ status: response.statusCode, cookie: response.headers['set-cookie']?.[0].split(';')[0], headers: response.headers, text }); };
    if (/event-stream/.test(response.headers['content-type'])) return answer('');
    let text = '';
    response.setEncoding('utf8').on('data', (chunk) => { text += chunk; }).on('end', () => answer(text));
  });
  request.on('upgrade', (_response, socket) => { socket.destroy(); resolve({ status: 101, text: '' }); });
  request.on('error', reject);
  request.end(body);
});
const UPGRADE = { Connection: 'Upgrade', Upgrade: 'websocket', 'Sec-WebSocket-Version': '13', 'Sec-WebSocket-Key': 'dGhlIHNhbXBsZSBub25jZQ==' };
const JSON_BODY = { 'Content-Type': 'application/json', 'X-DevRyan-CSRF': '1' };

const image = { 'Sec-Fetch-Site': 'cross-site', 'Sec-Fetch-Mode': 'no-cors', 'Sec-Fetch-Dest': 'image' };
const opened = { 'Sec-Fetch-Site': 'cross-site', 'Sec-Fetch-Mode': 'navigate', 'Sec-Fetch-Dest': 'document' };
// A page of another site may have the browser fetch an address ahead of a click; the browser then names no site.
const ahead = (purpose) => ({ ...opened, 'Sec-Fetch-Site': 'none', 'Sec-Purpose': purpose });
// An address that the person typed, or that another program handed to the browser.
const typed = { ...opened, 'Sec-Fetch-Site': 'none' };
const INTERVIEW = `/api/devryan/interviews/${'a'.repeat(64)}/interview/one`;
const OWNER_PAGE = '/auth/local-owner-bootstrap';
const sibling = (headers) => ({ ...headers, 'Sec-Fetch-Site': 'same-site' });
// [what another site does, method, path, headers]
const REFUSED = [
  ['an image, from another port', 'GET', '/api/config/settings', sibling(image)],
  ['a link, from another port', 'GET', '/api/config/settings', sibling(opened)],
  ['the session, from another port', 'GET', '/auth/session', sibling(image)],
  ['a form, from another port', 'POST', '/api/terminal/create', sibling(opened)],
  ['an image', 'GET', '/api/config/settings', image],
  ['a link or a new window', 'GET', '/api/config/settings', opened],
  ['a fetch that only asks for the head', 'HEAD', '/api/config/settings', image],
  ['an image of a path in other letters', 'GET', '/API/config/settings', image],
  ['an image of the old name', 'GET', '/api/openchamber/tunnel/status', image],
  ['an event stream', 'GET', '/api/global/event', { ...image, 'Sec-Fetch-Mode': 'cors' }],
  ['the session', 'GET', '/auth/session', image],
  ['the owner page in a frame', 'GET', OWNER_PAGE, { ...opened, 'Sec-Fetch-Dest': 'iframe' }],
  ['the owner page as an image', 'GET', OWNER_PAGE, image],
  ['the owner page fetched ahead', 'GET', OWNER_PAGE, { ...opened, 'Sec-Purpose': 'prefetch' }],
  ['the owner page fetched ahead without a site', 'GET', OWNER_PAGE, ahead('prefetch')],
  ['a form to the owner page', 'POST', OWNER_PAGE, opened],
  ['a page below the owner page', 'GET', `${OWNER_PAGE}/x`, opened],
  ['a prefetch', 'GET', '/api/fs/list?path=/', ahead('prefetch')],
  ['a prerender', 'GET', '/api/fs/list?path=/', ahead('prefetch;prerender')],
  ['a prefetch through a proxy', 'GET', '/api/fs/list?path=/', ahead('prefetch;anonymous-client-ip')],
  ['a prefetch by the older name', 'GET', '/auth/session', { ...opened, 'Sec-Fetch-Site': 'none', Purpose: 'prefetch' }],
  ['an interview page', 'GET', INTERVIEW, opened],
  ['an interview page fetched ahead', 'GET', INTERVIEW, ahead('prefetch')],
  ['an interview page in a frame without a site', 'GET', INTERVIEW, { ...typed, 'Sec-Fetch-Dest': 'iframe' }],
  ['a call opened as a page', 'GET', '/api/config/settings', typed],
  ['a call opened as a page, without what it is for', 'GET', '/api/config/settings', { 'Sec-Fetch-Site': 'none', 'Sec-Fetch-Mode': 'navigate' }],
  ['a file opened as a page', 'GET', '/api/fs/raw?path=/none&download=true', typed],
  ['the session opened as a page', 'GET', '/auth/session', typed],
  ['a path that only starts like an interview', 'GET', '/api/devryan/interviewsx/one', typed],
  ['a form to a call without a site', 'POST', '/api/terminal/create', typed],
  ['a preview without a target', 'GET', '/api/preview/targets', image],
  ['a form without an Origin', 'POST', '/api/terminal/create', { ...opened, 'Content-Type': 'text/plain' }],
  ['a form to the start page', 'POST', '/', opened],
  ['a form to a link page', 'POST', '/tunnel/connect', opened],
  ['the runtime bundle', 'GET', '/api/runtime/bundle', image],
];
// What must be answered as if the browser had said nothing.
const ANSWERED = [
  ['the owner page from a link', 'GET', OWNER_PAGE, opened],
  ['the owner page from our own web terminal on the other loopback name', 'GET', OWNER_PAGE, sibling(opened)],
  ['what a page of the app, itself fetched ahead, asks for', 'GET', '/api/config/settings', { ...ahead('prefetch;prerender'), 'Sec-Fetch-Site': 'same-origin' }],
  ['the start page fetched ahead', 'GET', '/', ahead('prefetch;prerender')],
  ['another host of the desktop app opening this one', 'GET', '/', sibling(opened)],
  ['a sign-in page of the same domain coming back', 'GET', '/?signed=in', sibling(opened)],
  ['what the previewed app loads from another port', 'GET', `/api/preview/proxy/${'a'.repeat(32)}/x.js`, sibling(image)],
  ['the interview the app opens', 'GET', INTERVIEW, { ...opened, 'Sec-Fetch-Site': 'same-origin' }],
  ['the start page from a link', 'GET', '/', opened],
  ['a page of the app from a link', 'GET', '/?session=ses_1', opened],
  ['an MCP server\'s sign-in coming back', 'GET', '/mcp/oauth/callback?code=x&state=y', opened],
  ['a tunnel link', 'GET', '/tunnel/connect', opened],
  ['an old link', 'GET', '/connect?t=made-up', opened],
  ['an invitation', 'GET', '/invite?t=made-up', opened],
  ['the liveness check', 'GET', '/health', image],
  ['something the previewed app loads', 'GET', `/api/preview/proxy/${'a'.repeat(32)}/x.js`, image],
  ['the app itself', 'GET', '/api/config/settings', { 'Sec-Fetch-Site': 'same-origin', 'Sec-Fetch-Mode': 'cors' }],
  ['a download the app starts', 'GET', '/api/fs/raw?path=/none&download=true', { ...opened, 'Sec-Fetch-Site': 'same-origin' }],
  ['an image the app opens in a tab', 'GET', '/api/fs/raw?path=/none.png', { ...opened, 'Sec-Fetch-Site': 'same-origin' }],
  ['the interview an agent opens in the browser', 'GET', INTERVIEW, typed],
  ['the interview under the old name', 'GET', INTERVIEW.replace('devryan', 'openchamber'), typed],
  ['the owner page, pasted', 'GET', OWNER_PAGE, typed],
  ['a preview, pasted', 'GET', `/api/preview/proxy/${'a'.repeat(32)}/`, typed],
  ['an MCP server\'s sign-in, pasted', 'GET', '/mcp/oauth/callback?code=x&state=y', typed],
  ['a tunnel link, pasted', 'GET', '/tunnel/connect', typed],
  ['an old link, pasted', 'GET', '/connect?t=made-up', typed],
  ['an invitation, pasted', 'GET', '/invite?t=made-up', typed],
  ['the start page, typed', 'GET', '/', typed],
  ['a notification\'s page', 'GET', '/?session=ses_1', typed],
  ['the liveness check, typed', 'GET', '/health', typed],
  ['the desktop shell', 'GET', '/auth/session', { 'Sec-Fetch-Site': 'none', 'Sec-Fetch-Mode': 'no-cors' }],
  ['Node\'s fetch', 'GET', '/api/config/settings', { 'Sec-Fetch-Mode': 'cors' }],
];
const MODES = [
  ['no password and no Supabase', {}, { own: 200 }],
  ['a UI password', { env: { DEVRYAN_UI_PASSWORD: PASSWORD }, password: true }, { own: 200 }],
  ['Supabase on', { env: SUPABASE }, { own: 401 }],
  ['Supabase off', { env: SUPABASE, off: true }, { own: 401 }],
  ['no password, started by the edge', { spawned: true }, { own: 200 }],
];

describe.skipIf(process.platform === 'win32').each(MODES)('with %s', (_name, { env = {}, password, off, spawned }, expected) => {
  let server;
  let signedIn = {};
  beforeAll(async () => {
    server = await start(env, { supabaseOff: off, spawned });
    if (password) signedIn = { Cookie: (await send(server.port, 'POST', '/auth/session', JSON_BODY, JSON.stringify({ password: PASSWORD }))).cookie };
  }, 60_000);
  afterAll(async () => { await server?.stop(); }, 30_000);

  it('the app\'s own calls are answered', async () => {
    expect((await send(server.port, 'GET', '/api/config/settings', signedIn)).status).toBe(expected.own);
  });

  it.each(REFUSED)('another site cannot cause %s: %s %s', async (_what, method, target, headers) => {
    const answer = await send(server.port, method, target, { ...signedIn, ...headers });
    expect(answer.status).toBe(403);
    if (method !== 'HEAD') expect(JSON.parse(answer.text).code).toBe('cross_site_request');
  });

  it.each(ANSWERED)('%s is answered as before: %s %s', async (_what, method, target, headers) => {
    const plain = await send(server.port, method, target, signedIn);
    const { status, text } = await send(server.port, method, target, { ...signedIn, ...headers });
    expect(status).toBe(plain.status);
    expect(text).not.toContain('cross_site_request');
  });

  it.each(['/', '/?ocPanel=session-chat', '/index.html', '/browser.html', '/invited', OWNER_PAGE])('%s can be framed by the app alone', async (page) => {
    const { status, headers } = await send(server.port, 'GET', page, { ...signedIn, Accept: 'text/html' });
    expect(status).toBe(200);
    expect(headers['content-type']).toMatch(/^text\/html/);
    expect(headers['content-security-policy']).toMatch(page === OWNER_PAGE ? /frame-ancestors 'none'/ : /^frame-ancestors 'self'$/);
    expect(headers['x-frame-options']).toBe('SAMEORIGIN');
  });

  it.each(['http://other.example', 'null', 'http://localhost:1'])('a call with the Origin %s is refused', async (origin) => {
    for (const [method, target] of [['GET', '/api/config/settings'], ['POST', '/api/terminal/create'], ['POST', '/auth/session']]) {
      expect([401, 403]).toContain((await send(server.port, method, target, { ...signedIn, ...JSON_BODY, Origin: origin }, '{}')).status);
    }
  });

  it.each(['/api/terminal/ws', '/api/global/event/ws'])('a socket to %s is the app\'s alone', async (target) => {
    const open = async (headers) => (await send(server.port, 'GET', target, { ...UPGRADE, ...signedIn, ...headers })).status;
    const own = `http://localhost:${server.port}`;
    if (expected.own === 200) expect(await open({ Origin: own, 'Sec-Fetch-Site': 'same-origin' })).toBe(101);
    expect(await open({ Origin: 'http://other.example' })).not.toBe(101);
    expect(await open({ Origin: 'http://other.example', 'Sec-Fetch-Site': 'cross-site' })).not.toBe(101);
    for (const site of ['cross-site', 'same-site']) expect(await open({ Origin: own, 'Sec-Fetch-Site': site })).toBe(403);
    expect(await open({ Origin: own, ...ahead('prefetch') })).toBe(403);
  });

  it.each(['other.example', '127.0.0.1.other.example', 'localhost.other.example', '0.0.0.0', '192.0.2.1'])('a server reached as %s gives only its start page', async (name) => {
    const host = `${name}:${server.port}`;
    const from = { ...signedIn, Host: host, Origin: `http://${host}`, 'Sec-Fetch-Site': 'same-origin' };
    const { Origin: _origin, ...reading } = from;
    for (const target of ['/api/config/settings', '/api/fs/list?path=/', '/api/system/info', '/auth/session', '/api/runtime/bundle']) {
      expect([401, 503], target).toContain((await send(server.port, 'GET', target, reading)).status);
    }
    expect((await send(server.port, 'GET', '/auth/local-owner-bootstrap', reading)).status).toBe(403);
    for (const target of ['/api/terminal/create', '/auth/session', '/auth/agent-test-session', '/auth/claim']) {
      expect([401, 403, 503], target).toContain((await send(server.port, 'POST', target, { ...from, ...JSON_BODY }, '{}')).status);
    }
    expect((await send(server.port, 'GET', '/api/terminal/ws', { ...UPGRADE, ...from })).status).not.toBe(101);
    expect(JSON.parse((await send(server.port, 'GET', '/health', reading)).text)).toEqual({ status: 'ok' });
  });
});
