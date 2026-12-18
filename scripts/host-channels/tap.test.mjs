// The host-channel tap's self-test (X5-0): off, it leaves the product path
// untouched (nothing patched, no channel subscribed, nothing written); named
// outside a live isolation root or on a real home, it refuses; armed, it
// records each channel while the product sees the same bytes.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const TAP = path.join(here, 'tap.mjs');

function scratch() {
  const dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'host-channel-tap-test-')));
  fs.chmodSync(dir, 0o700);
  return dir;
}
const node = (args, env, cwd) => execFileSync(process.execPath, args, { env, cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });

// Prints what the product path looks like from inside a process (identities of what the tap would patch).
const PROBE = `
import childProcess from 'node:child_process';
import dc from 'node:diagnostics_channel';
import Module from 'node:module';
import { DatabaseSync, StatementSync } from 'node:sqlite';
const tap = globalThis[Symbol.for('devryan.host-channel-tap')];
console.log(JSON.stringify({
  tap: tap ? { armed: tap.armed, refused: tap.refused ?? null } : null,
  spawn: childProcess.ChildProcess.prototype.spawn.toString().includes('observeChild'),
  prepare: DatabaseSync.prototype.prepare.toString().includes('[native code]'),
  all: StatementSync.prototype.all.toString().includes('[native code]'),
  load: Module._load.toString().includes('betterWrapped'),
  channels: ['undici:request:create', 'undici:request:bodyChunkReceived', 'http.server.request.start', 'http.server.response.finish'].filter((name) => dc.hasSubscribers(name)),
}));
`;

test('off: with no setup named the tap patches nothing and subscribes to nothing', () => {
  const dir = scratch();
  try {
    const probe = path.join(dir, 'probe.mjs');
    fs.writeFileSync(probe, PROBE);
    const env = { ...process.env };
    delete env.DEVRYAN_HOST_CHANNEL_TAP;
    const untapped = JSON.parse(node([probe], env, dir));
    const off = JSON.parse(node([`--import=${pathToFileURL(TAP).href}`, probe], env, dir));
    assert.deepEqual(untapped, { tap: null, spawn: false, prepare: true, all: true, load: false, channels: [] });
    assert.deepEqual(off, { tap: { armed: false, refused: null }, spawn: false, prepare: true, all: true, load: false, channels: [] });
  } finally { fs.rmSync(dir, { recursive: true, force: true }); }
});

test('refused: a setup without a live isolation root, or on a real home, patches and writes nothing', () => {
  const dir = scratch();
  try {
    const probe = path.join(dir, 'probe.mjs');
    fs.writeFileSync(probe, PROBE);
    const out = path.join(dir, 'out');
    fs.mkdirSync(out, { mode: 0o700 });
    const noRoot = path.join(dir, 'no-root.json');
    fs.writeFileSync(noRoot, JSON.stringify({ v: 1, outDir: out, isolationRoot: path.join(dir, 'not-an-isolation-root') }));
    const refused = JSON.parse(node([`--import=${pathToFileURL(TAP).href}`, probe], { ...process.env, DEVRYAN_HOST_CHANNEL_TAP: noRoot }, dir));
    assert.equal(refused.tap.armed, false);
    assert.match(refused.tap.refused, /no live test isolation root/);
    assert.deepEqual([refused.spawn, refused.prepare, refused.all, refused.load, refused.channels], [false, true, true, false, []]);
    // A real home of the marker (the guard records the developer's home there).
    const root = process.env.DEVRYAN_TEST_ISOLATION_ROOT;
    const marker = JSON.parse(fs.readFileSync(path.join(root, 'isolation.json'), 'utf8'));
    assert.ok(marker.realHomes.length > 0);
    const realHome = path.join(dir, 'real.json');
    fs.writeFileSync(realHome, JSON.stringify({ v: 1, outDir: out, isolationRoot: root }));
    const onReal = JSON.parse(node([`--import=${pathToFileURL(TAP).href}?setup=${encodeURIComponent(realHome)}`, probe], { ...process.env, HOME: marker.realHomes[0] }, dir));
    assert.match(onReal.tap.refused, /real home/);
    assert.deepEqual(fs.readdirSync(out), []);
  } finally { fs.rmSync(dir, { recursive: true, force: true }); }
});

test('armed: stdio, bridge, HTTP, events, writer, SQL and file records; the product sees the same bytes', () => {
  const dir = scratch();
  try {
    const out = path.join(dir, 'out');
    fs.mkdirSync(out, { mode: 0o700 });
    const bin = path.join(dir, 'bin');
    fs.mkdirSync(bin);
    // A fake controller: reads the boot line, says bound (its own HTTP server is the fake host), answers one command.
    fs.writeFileSync(path.join(bin, 'DevRyan-native-controller'), `#!${process.execPath}
const http = require('node:http'); const readline = require('node:readline');
const server = http.createServer((q, r) => {
  if (q.url.startsWith('/api/event')) { r.writeHead(200, { 'content-type': 'text/event-stream' }); r.write('data: {"type":"session.status","properties":{"sessionID":"ses_aaaaaaaaaaaaaaaaaaaaaaaa"}}\\n\\n'); r.end(); return; }
  r.end(JSON.stringify({ ok: true }));
}).listen(0, '127.0.0.1', () => {
  const lines = readline.createInterface({ input: process.stdin }); let first = true;
  lines.on('line', (line) => {
    if (first) { first = false; const boot = JSON.parse(line); process.stdout.write(JSON.stringify({ type: 'bound', url: 'http://127.0.0.1:' + server.address().port }) + '\\n');
      http.request(boot.bridge.url, { method: 'POST', headers: { authorization: 'Bearer ' + boot.bridge.token } }, (r) => r.resume()).end(JSON.stringify({ method: 'native.observation', params: { sessionID: 'ses_aaaaaaaaaaaaaaaaaaaaaaaa' } }));
      return; }
    server.close(); process.stdout.write(JSON.stringify({ protocol: 1, id: JSON.parse(line).id, ok: true }) + '\\n', () => process.exit(0));
  });
});
`, { mode: 0o755 });
    fs.writeFileSync(path.join(bin, 'DevRyan-native-writer'), '#!/bin/sh\nread request\necho \'{"type":"started"}\'\necho \'{"type":"result","ok":true}\'\n', { mode: 0o755 });
    const bundle = path.join(dir, 'bundles', 'b1');
    fs.mkdirSync(path.join(bundle, 'opencode'), { recursive: true });
    fs.writeFileSync(path.join(bundle, 'descriptor.json'), '{}');
    const driver = path.join(dir, 'drive.mjs');
    fs.writeFileSync(driver, `
import { spawn } from 'node:child_process'; import http from 'node:http'; import { DatabaseSync } from 'node:sqlite';
const seen = { stdout: '', writer: '' };
const bridge = http.createServer((q, r) => { let body = ''; q.on('data', (c) => { body += c; }); q.on('end', () => { r.end(JSON.stringify({ ok: true, result: { echo: JSON.parse(body).method } })); }); });
await new Promise((resolve) => bridge.listen(0, '127.0.0.1', resolve));
const bridgeHit = new Promise((resolve) => bridge.once('request', (q, r) => r.once('finish', resolve)));
const controller = spawn(${JSON.stringify(path.join(bin, 'DevRyan-native-controller'))}, ['serve', '--native-instance', 'x'], { stdio: ['pipe', 'pipe', 'inherit'] });
controller.stdout.on('data', (chunk) => { seen.stdout += chunk; });
const boot = { type: 'boot', bridge: { url: 'http://127.0.0.1:' + bridge.address().port + '/rpc', token: 'tok_' + 'x'.repeat(40) }, httpToken: 'h'.repeat(43),
  databasePath: ${JSON.stringify(path.join(bundle, 'opencode', 'opencode.db'))}, globals: {} };
controller.stdin.write(JSON.stringify(boot) + '\\n');
while (!seen.stdout.includes('bound')) await new Promise((resolve) => setTimeout(resolve, 10));
const url = JSON.parse(seen.stdout.split('\\n')[0]).url;
await (await fetch(url + '/api/session?directory=%2Ftmp', { headers: { authorization: 'Bearer ' + boot.httpToken } })).text();
await (await fetch(url + '/api/event')).text();
await bridgeHit;
controller.stdin.write(JSON.stringify({ protocol: 1, id: '7', action: 'open' }) + '\\n');
await new Promise((resolve) => controller.once('exit', resolve));
const writer = spawn(${JSON.stringify(path.join(bin, 'DevRyan-native-writer'))}, ['--parse-document'], { stdio: ['pipe', 'pipe', 'inherit'] });
writer.stdout.on('data', (chunk) => { seen.writer += chunk; });
writer.stdin.end(JSON.stringify({ path: 'a.pdf' }) + '\\n');
await new Promise((resolve) => writer.once('exit', resolve));
const db = new DatabaseSync(${JSON.stringify(path.join(bundle, 'opencode', 'opencode.db'))});
db.exec('CREATE TABLE session_v2 (id TEXT)'); db.prepare('INSERT INTO session_v2 VALUES (?)').run('ses_bbbbbbbbbbbbbbbbbbbbbbbb');
const rows = db.prepare('SELECT id FROM session_v2 WHERE id = ?').all('ses_bbbbbbbbbbbbbbbbbbbbbbbb');
new DatabaseSync(':memory:').prepare('SELECT 1').all();
bridge.close();
console.log(JSON.stringify({ ...seen, rows }));
`);
    const setup = path.join(dir, 'setup.json');
    fs.writeFileSync(setup, JSON.stringify({ v: 1, outDir: out, isolationRoot: process.env.DEVRYAN_TEST_ISOLATION_ROOT }));
    const plain = JSON.parse(node([driver], { ...process.env }, dir).trim().split('\n').at(-1));
    fs.rmSync(path.join(bundle, 'opencode', 'opencode.db'));
    const tapped = JSON.parse(node([`--import=${pathToFileURL(TAP).href}`, driver], { ...process.env, DEVRYAN_HOST_CHANNEL_TAP: setup }, dir).trim().split('\n').at(-1));
    assert.equal(tapped.writer, plain.writer);
    assert.equal(tapped.stdout.replace(/:\d+/g, ':P'), plain.stdout.replace(/:\d+/g, ':P'));
    assert.deepEqual(tapped.rows, plain.rows);
    const files = fs.readdirSync(out);
    assert.equal(files.length, 1);
    const records = fs.readFileSync(path.join(out, files[0]), 'utf8').trim().split('\n').map((line) => JSON.parse(line));
    assert.equal(records[0].kind, 'tap');
    assert.deepEqual(records[0].armed, ['stdio', 'http', 'events', 'bridge', 'writer']);
    const kinds = records.filter((record) => record.channel).map((record) => `${record.channel}:${record.kind}`);
    for (const kind of ['stdio:spawn', 'stdio:in', 'stdio:out', 'stdio:exit', 'http:request', 'http:response', 'events:open', 'events:event', 'events:close',
      'bridge:call', 'writer:spawn', 'writer:in', 'writer:out', 'writer:exit', 'writer:sql', 'writer:file']) assert.ok(kinds.includes(kind), `no ${kind} record`);
    const call = records.find((record) => record.kind === 'call');
    assert.equal(call.method, 'native.observation');
    assert.deepEqual(call.response, { ok: true, result: { echo: 'native.observation' } });
    assert.equal(records.find((record) => record.kind === 'event').data.type, 'session.status');
    const sql = records.filter((record) => record.kind === 'sql');
    // Only the OpenCode database is recorded (the in-memory one is not).
    assert.deepEqual(sql.map((record) => record.method), ['exec', 'run', 'all']);
    assert.deepEqual(sql[2].rows, [{ id: 'ses_bbbbbbbbbbbbbbbbbbbbbbbb' }]);
    assert.equal(records.find((record) => record.kind === 'spawn' && record.channel === 'writer').mode, '--parse-document');
    const end = records.at(-1);
    assert.equal(end.kind, 'end');
    for (const channel of ['stdio', 'http', 'events', 'bridge', 'writer']) assert.equal(end.counts[channel], records.filter((record) => record.channel === channel).length);
  } finally { fs.rmSync(dir, { recursive: true, force: true }); }
});
