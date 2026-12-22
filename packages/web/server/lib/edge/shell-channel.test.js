// The shell channel's Electron end (shell-channel.js) against a scripted edge
// that speaks the protocol line by line: the handshake both ways, every row
// of design 35 §1.5 from Electron's side, a stream with a slow consumer, and
// the planted failures (a dropped reply, a dead peer in a call and
// mid-stream, a deadline that must be applied). The edge's own end is tested
// the same way in crates/edge/tests/shell.rs.
import fs from 'node:fs';
import net from 'node:net';
import { Readable } from 'node:stream';
import { afterEach, describe, expect, it } from 'vitest';
import { MAX_LINE, SHELL_ROWS, listenShellChannel, shellProof, writeLine } from './shell-channel.js';
import { createEdgeDirectory, removeEdgeDirectory } from './held.js';

const KEY = Buffer.alloc(32, 0x42);
const rowsOf = (kind, from) => Object.entries(SHELL_ROWS).filter(([, row]) => row.kind === kind && row.from === from).map(([name]) => name);

const cleanups = [];
afterEach(async () => {
  while (cleanups.length) await cleanups.pop()();
});

const directory = () => {
  const dir = createEdgeDirectory();
  cleanups.push(async () => removeEdgeDirectory(dir));
  return dir;
};

const listen = async (options = {}) => {
  const dir = directory();
  const channel = await listenShellChannel({ dir, key: KEY, log: { warn: () => {} }, ...options });
  cleanups.push(() => channel.close());
  return channel;
};

/** The scripted edge: a raw connection with a queue of the lines it read. */
const connect = (socketPath) => new Promise((resolve, reject) => {
  const socket = net.createConnection(socketPath);
  const lines = [];
  const waiters = [];
  let buffered = '';
  let closed = false;
  socket.setEncoding('utf8');
  socket.on('data', (chunk) => {
    buffered += chunk;
    let end;
    while ((end = buffered.indexOf('\n')) >= 0) {
      lines.push(JSON.parse(buffered.slice(0, end)));
      buffered = buffered.slice(end + 1);
    }
    while (waiters.length && lines.length) waiters.shift()();
  });
  socket.on('close', () => { closed = true; while (waiters.length) waiters.shift()(); });
  socket.on('error', () => {});
  const edge = {
    socket,
    closed: () => closed,
    send: (value) => socket.write(`${JSON.stringify(value)}\n`),
    recv: (ms = 5000) => new Promise((done, fail) => {
      const take = () => (lines.length ? done(lines.shift()) : fail(new Error(closed ? 'closed' : 'timed out')));
      if (lines.length || closed) { take(); return; }
      const timer = setTimeout(() => { waiters.splice(waiters.indexOf(wake), 1); take(); }, ms);
      const wake = () => { clearTimeout(timer); take(); };
      waiters.push(wake);
    }),
  };
  socket.once('connect', () => resolve(edge));
  socket.once('error', reject);
});

/** The edge's side of the handshake with `key`; returns the edge once Electron's proof checked. */
const edgeHandshake = async (channel, key = KEY) => {
  const edge = await connect(channel.path);
  const hello = await edge.recv();
  expect(hello.shell).toBe(1);
  const mine = Buffer.alloc(32, 9).toString('base64url');
  edge.send({ shell: 1, nonce: mine, proof: shellProof(key, 'edge', hello.nonce, mine) });
  const answer = await edge.recv();
  expect(answer.proof).toBe(shellProof(key, 'shell', mine, hello.nonce));
  cleanups.push(async () => edge.socket.destroy());
  return edge;
};

const HUGE = 'x'.repeat(MAX_LINE);

const settled = (promise) => promise.then((value) => ({ value }), (error) => ({ error }));

describe('a line of the channel', () => {
  const written = (value) => {
    const lines = [];
    const sent = writeLine({ destroyed: false, writable: true, write: (line) => { lines.push(line); } }, value);
    return { sent, lines };
  };
  it('is well-formed text, whatever the strings hold: serde_json refuses half a surrogate pair', () => {
    const half = '\u{1F600}'.slice(0, 1);
    const other = '\u{1F600}'.slice(1);
    const { lines: [line] } = written({ method: 'm', params: { text: `cut ${half}`, [other]: [`${half}${half}\u{1F600}`], kept: '\\ud83d \\\\ud83d \u0007 \u{1F600}' } });
    expect(JSON.parse(line)).toEqual({ method: 'm', params: { text: 'cut \uFFFD', '\uFFFD': ['\uFFFD\uFFFD\u{1F600}'], kept: '\\ud83d \\\\ud83d \u0007 \u{1F600}' } });
  });
  it('is refused before it is written when it is longer than the other end reads', () => {
    expect(() => written({ text: 'x'.repeat(MAX_LINE) })).toThrow(expect.objectContaining({ code: 'shell_message_too_large' }));
    expect(() => written({ text: '\u{1F600}'.repeat(MAX_LINE / 4) })).toThrow(expect.objectContaining({ code: 'shell_message_too_large' }));
    expect(written({ text: 'x'.repeat(MAX_LINE / 2) }).sent).toBe(true);
  });
});

describe('the shell channel', () => {
  it('pins the proof vector the Rust edge pins (the_proofs_match_the_shared_vector)', () => {
    const key = Buffer.alloc(32, 0x11);
    const shellNonce = Buffer.alloc(32, 0x22).toString('base64url');
    const edgeNonce = Buffer.alloc(32, 0x33).toString('base64url');
    expect(shellProof(key, 'edge', shellNonce, edgeNonce)).toBe('DzBAxT4zgImWVTj3PS6Kfg9-T6vpikZcKFsvjiaLsN4');
    expect(shellProof(key, 'shell', edgeNonce, shellNonce)).toBe('O9YCIV8rmPMj49HW-KfcAPdzzivpHS7BNqtB_a6yf0Q');
  });

  it('carries the table of design 35 §1.5', () => {
    expect(rowsOf('call', 'edge')).toHaveLength(9);
    expect(rowsOf('stream', 'edge')).toEqual(['browserLease.observe']);
    expect(rowsOf('notify', 'edge')).toEqual(['desktop.notification', 'openCode.startupStatus']);
    expect(rowsOf('push', 'edge')).toEqual(['diagnostics']);
    expect(rowsOf('call', 'shell')).toHaveLength(14);
    expect(rowsOf('call', 'server')).toEqual(['check', 'hosts', 'open', 'close', 'status', 'logs'].map((name) => `ssh.${name}`));
    expect(rowsOf('notify', 'shell')).toEqual(['browserLease.closed']);
    expect(rowsOf('push', 'shell')).toEqual(['window.focused']);
  });

  it('listens in the 0700 private directory and refuses an edge that cannot prove the key', async () => {
    const channel = await listen();
    expect(fs.statSync(channel.path).isSocket()).toBe(true);
    const edge = await connect(channel.path);
    const hello = await edge.recv();
    const mine = Buffer.alloc(32, 9).toString('base64url');
    edge.send({ shell: 1, nonce: mine, proof: shellProof(Buffer.alloc(32), 'edge', hello.nonce, mine) });
    // Nothing more is written; the connection is closed.
    await expect(edge.recv()).rejects.toThrow('closed');
    expect(channel.connected()).toBe(false);
    // The right key is accepted, and a second edge is closed while the first is connected.
    await edgeHandshake(channel);
    expect(channel.connected()).toBe(true);
    const second = await connect(channel.path);
    await expect(second.recv()).rejects.toThrow('closed');
    expect(channel.connected()).toBe(true);
  });

  it('closes an edge that never proves the key after the handshake timeout', async () => {
    const channel = await listen({ handshakeTimeoutMs: 100 });
    const edge = await connect(channel.path);
    await edge.recv();
    await expect(edge.recv(2000)).rejects.toThrow('closed');
  });

  it('answers every edge call row with its handler, with no deadline added', async () => {
    const seen = [];
    const handlers = Object.fromEntries(rowsOf('call', 'edge').map((name) => [name, async (params, { deadlineMs }) => {
      seen.push({ name, params, deadlineMs });
      return { answered: name };
    }]));
    const channel = await listen({ handlers });
    const edge = await edgeHandshake(channel);
    let id = 1;
    for (const name of rowsOf('call', 'edge')) {
      edge.send({ id, method: name, params: { row: name } });
      expect(await edge.recv()).toEqual({ id, result: { answered: name } });
      id += 1;
    }
    expect(seen).toEqual(rowsOf('call', 'edge').map((name) => ({ name, params: { row: name }, deadlineMs: null })));
    // A handler's error is the call's error; an unknown or misdirected row is refused.
    const failing = await listen({ handlers: { checkpoint: async () => { throw Object.assign(new Error('no'), { code: 'settings_hold_failed' }); } } });
    const other = await edgeHandshake(failing);
    other.send({ id: 1, method: 'checkpoint', params: null });
    expect(await other.recv()).toEqual({ id: 1, error: { code: 'settings_hold_failed', message: 'no' } });
    other.send({ id: 2, method: 'runtimeBundle.inspect', params: null });
    expect((await other.recv()).error.code).toBe('shell_unknown_method');
    other.send({ id: 3, method: 'restartHost', params: null });
    expect((await other.recv()).error.code).toBe('shell_no_handler');
    await expect(listenShellChannel({ dir: directory(), key: KEY, handlers: { 'server.stop': () => {} } })).rejects.toMatchObject({ code: 'shell_unknown_method' });
  });

  it('takes every edge notification row and keeps the last diagnostics push', async () => {
    const taken = [];
    const notifications = Object.fromEntries(rowsOf('notify', 'edge').map((name) => [name, (params) => taken.push({ name, params })]));
    const channel = await listen({ notifications, handlers: { 'app.metrics': () => [] } });
    const edge = await edgeHandshake(channel);
    for (const name of rowsOf('notify', 'edge')) edge.send({ method: name, params: { text: name } });
    for (const round of [0, 1, 2]) edge.send({ push: 'diagnostics', value: { sessionChangeRead: { round }, hostStall: {} } });
    // An answered call after them means they were read (one connection, in order).
    edge.send({ id: 1, method: 'app.metrics' });
    await edge.recv();
    expect(taken).toEqual(rowsOf('notify', 'edge').map((name) => ({ name, params: { text: name } })));
    expect(channel.lastPushed('diagnostics')).toEqual({ sessionChangeRead: { round: 2 }, hostStall: {} });
    // A push the table does not give the edge is not kept.
    edge.send({ push: 'window.focused', value: true });
    edge.send({ id: 2, method: 'app.metrics' });
    await edge.recv();
    expect(channel.lastPushed('window.focused')).toBeUndefined();
  });

  it('calls every shell call row on the edge and sends the lease-closed notification', async () => {
    const channel = await listen();
    const edge = await edgeHandshake(channel);
    for (const name of rowsOf('call', 'shell')) {
      const answer = settled(channel.call(name, { row: name }));
      const call = await edge.recv();
      expect(call).toEqual({ id: call.id, method: name, params: { row: name } });
      // The edge's answer today: the owner is still in-process.
      edge.send({ id: call.id, error: { code: 'shell_owner_in_process', message: `${name} is still answered in-process` } });
      expect((await answer).error.code).toBe('shell_owner_in_process');
    }
    const moved = settled(channel.call('quitRisk.status'));
    const call = await edge.recv();
    edge.send({ id: call.id, result: { tunnel: { active: false } } });
    expect((await moved).value).toEqual({ tunnel: { active: false } });
    channel.notify('browserLease.closed', { leaseId: 'l1', detail: { reason: 'window_closed' } });
    expect(await edge.recv()).toEqual({ method: 'browserLease.closed', params: { leaseId: 'l1', detail: { reason: 'window_closed' } } });
    await expect(channel.call('checkpoint')).rejects.toMatchObject({ code: 'shell_unknown_method' });
    expect(() => channel.notify('desktop.notification', {})).toThrow(/not a shell-to-edge/);
  });

  it('pushes window focus and gives a newly connected edge the last value', async () => {
    const channel = await listen();
    channel.push('window.focused', true);
    channel.push('window.focused', false);
    const edge = await edgeHandshake(channel);
    expect(await edge.recv()).toEqual({ push: 'window.focused', value: false });
    channel.push('window.focused', true);
    expect(await edge.recv()).toEqual({ push: 'window.focused', value: true });
    expect(() => channel.push('diagnostics', {})).toThrow(/not a shell-to-edge/);
  });

  it('streams under credit: a slow consumer gets every item in order and the producer waits', async () => {
    const ITEMS = 40;
    let produced = 0;
    const body = new Readable({
      read() {
        if (produced < ITEMS) this.push(Buffer.from([produced++]));
        else this.push(null);
      },
    });
    const opened = [];
    const channel = await listen({ handlers: { 'browserLease.observe': async (params) => { opened.push(params); return { contentType: 'multipart/x-mixed-replace; boundary=b', body }; } } });
    const edge = await edgeHandshake(channel);
    edge.send({ id: 7, method: 'browserLease.observe', params: { leaseId: 'l1' }, stream: true, window: 4 });
    expect(await edge.recv()).toEqual({ id: 7, result: { contentType: 'multipart/x-mixed-replace; boundary=b' } });
    const got = [];
    for (let at = 0; at < 4; at += 1) got.push((await edge.recv()).item.bytes);
    // Window spent: nothing more arrives until the consumer grants credit.
    await expect(edge.recv(150)).rejects.toThrow('timed out');
    while (got.length < ITEMS) {
      await new Promise((resolve) => setTimeout(resolve, 5));
      edge.send({ id: 7, credit: 1 });
      got.push((await edge.recv()).item.bytes);
    }
    edge.send({ id: 7, credit: 1 });
    expect(await edge.recv()).toEqual({ id: 7, end: true });
    expect(got).toEqual(Array.from({ length: ITEMS }, (_, n) => Buffer.from([n]).toString('base64')));
    expect(opened).toEqual([{ leaseId: 'l1' }]);
    expect(channel.connected()).toBe(true);
  });

  it('a cancelled stream destroys its source and aborts the handler signal', async () => {
    let signal;
    const body = new Readable({ read() { this.push(Buffer.from('x')); } });
    const channel = await listen({ handlers: { 'browserLease.observe': async (_params, options) => { signal = options.signal; return { contentType: 'x', body }; } } });
    const edge = await edgeHandshake(channel);
    edge.send({ id: 1, method: 'browserLease.observe', params: null, stream: true, window: 1 });
    await edge.recv();
    await edge.recv();
    edge.send({ id: 1, cancel: true });
    await new Promise((resolve) => body.once('close', resolve));
    expect(signal.aborted).toBe(true);
  });

  it('planted: a dropped reply ends at the caller\'s deadline and the edge is told to cancel', async () => {
    const channel = await listen();
    const edge = await edgeHandshake(channel);
    const started = Date.now();
    const answer = settled(channel.call('openCode.restart', null, { deadlineMs: 150 }));
    const call = await edge.recv();
    expect(call.deadlineMs).toBe(150);
    expect((await answer).error.code).toBe('shell_deadline');
    expect(Date.now() - started).toBeGreaterThanOrEqual(140);
    expect(await edge.recv()).toEqual({ id: call.id, cancel: true });
    // A late answer is dropped; the next call is answered.
    edge.send({ id: call.id, result: 'late' });
    const next = settled(channel.call('quitRisk.status'));
    const second = await edge.recv();
    expect(second.deadlineMs).toBeUndefined();
    edge.send({ id: second.id, result: 'ok' });
    expect((await next).value).toBe('ok');
  });

  it('planted: a dead peer ends every pending call with an error', async () => {
    const channel = await listen();
    const edge = await edgeHandshake(channel);
    const waiting = ['runtimeBundle.inspect', 'issueLocalOwnerSession', 'server.stop'].map((name) => settled(channel.call(name)));
    for (let at = 0; at < 3; at += 1) await edge.recv();
    edge.socket.destroy();
    for (const answer of waiting) expect((await answer).error.code).toBe('shell_peer_gone');
    expect(channel.connected()).toBe(false);
    await expect(channel.call('quitRisk.status')).rejects.toMatchObject({ code: 'shell_peer_gone' });
    // A new edge (a restart with the same key) can connect again.
    await edgeHandshake(channel);
    expect(channel.connected()).toBe(true);
  });

  it('planted: a dead peer mid-stream stops the producer and aborts the handler', async () => {
    let signal;
    const body = new Readable({ read() { this.push(Buffer.from('frame')); } });
    const channel = await listen({ handlers: { 'browserLease.observe': async (_params, options) => { signal = options.signal; return { contentType: 'x', body }; } } });
    const edge = await edgeHandshake(channel);
    edge.send({ id: 1, method: 'browserLease.observe', params: null, stream: true, window: 2 });
    await edge.recv();
    await edge.recv();
    edge.socket.destroy();
    await new Promise((resolve) => body.once('close', resolve));
    expect(signal.aborted).toBe(true);
    expect(signal.reason.code).toBe('shell_peer_gone');
  });

  it('a protocol violation ends the peer and its pending calls', async () => {
    const channel = await listen();
    const edge = await edgeHandshake(channel);
    const answer = settled(channel.call('quitRisk.status'));
    await edge.recv();
    edge.socket.write('not json\n');
    expect((await answer).error.code).toBe('shell_protocol');
  });

  it('a message too large for the channel costs that message, not the channel', async () => {
    const channel = await listen({ handlers: {
      'app.metrics': async () => HUGE,
      'browserLease.observe': async () => ({ contentType: 'x', body: Readable.from([Buffer.from('ok'), Buffer.alloc(MAX_LINE)]) }),
    } });
    const edge = await edgeHandshake(channel);
    edge.send({ id: 1, method: 'app.metrics' });
    expect(await edge.recv()).toMatchObject({ id: 1, error: { code: 'shell_message_too_large' } });
    edge.send({ id: 2, method: 'browserLease.observe', stream: true, window: 8 });
    expect(await edge.recv()).toMatchObject({ id: 2, result: { contentType: 'x' } });
    expect(await edge.recv()).toMatchObject({ id: 2, item: {} });
    expect(await edge.recv()).toMatchObject({ id: 2, error: { code: 'shell_message_too_large' } });
    expect((await settled(channel.call('quitRisk.status', HUGE))).error.code).toBe('shell_message_too_large');
    expect(channel.notify('browserLease.closed', HUGE)).toBe(false);
    expect(channel.push('window.focused', HUGE)).toBe(false);
    expect(channel.connected()).toBe(true);
    // Nor does the value kept for the next edge stop that one.
    edge.socket.destroy();
    await expect.poll(() => channel.connected()).toBe(false);
    await edgeHandshake(channel);
    expect(channel.connected()).toBe(true);
  });
});
