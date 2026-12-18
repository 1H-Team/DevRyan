// Toy tests of the replayer's load-call family (toy-loaded.mjs, package CH1):
// the replayer's self-test records them and replays the recording. The
// module took a flag, the toy store's count and a storage while it loaded;
// each case uses what it took.
import { describe, expect, spyOn, test } from 'bun:test';
import { client, hostFailure, openStore, signal } from './toy-loaded-host.mjs';
import { checkVia, classify, copyState, countNow, resetCountVia, clockInline, finishVia, firstOf, gateVia, holdVia, homeNow, loadedGlobals, notifyVia, peerNow, persistVia, replyVia, startRead, storesVia, totalOf, waitVia, headerVia, labelVia, openVia, otherVia, recall, remember, saveVia, sizeVia } from './toy-loaded.mjs';
import { boxHook, counterStore, makeBox, runExecutor } from './toy-store.mjs';

// The client under another name the file binds once (package C32): a stub written through it is still the test's own.
const stubbed = client;

describe('toy loaded', () => {
  test('a write to the storage the module took while it loaded is an effect of the step', () => {
    expect(remember('a', 1)).toBe('fast:a');
  });

  test('a read of that storage is answered by the port, and what the module took at load is kept', () => {
    expect(recall('a')).toEqual({ value: '1', countAtLoad: 0, seenAtLoad: null });
  });

  test('a box another family handed out, answered by a port, is a port of this family too', () => {
    makeBox('via').setState({ items: ['one', 'two'] });
    const hook = boxHook('via');
    expect(sizeVia({ open: () => hook }, 'via')).toEqual({ size: 2, same: true });
  });

  test('the test opening a storage of its own is no use of a port the family calls only while it loads (atLoad, package C16a)', () => {
    const open = openStore, mine = open('mine'); // through another name, which the test-seeded rule (C28) does not take: only the atLoad rule keeps it no use
    mine.setItem('x', 1);
    expect(remember('c', 3)).toBe('fast:c');
  });

  test('a read of another family\'s store in a step is a port call, and its action there a step of that family (package C16c)', () => {
    counterStore.setState({ count: 4 });
    expect(countNow('now')).toBe(4);
    expect(counterStore.getState().recall('now')).toBe(4);
  });

  test('a spread of that store\'s state lists its keys, then reads each data member (package C16c)', () => {
    expect(copyState()).toEqual({ count: 4, items: 0, add: 'function' });
  });

  test('a header three plain levels down in a wrapped answer is read through the port (package C16c)', async () => {
    expect(await headerVia({ fetch: async () => ({ data: 1, response: { headers: { get: (name) => `got:${name}` } } }) })).toBe('got:x-next');
  });

  test('a function in a Map a port object holds is flagged, never called unrecorded (package C16c)', () => {
    expect(firstOf({ runs: new Map([['a', () => 7]]) })).toBe(7);
  });

  test('the test using a client member the family\'s port does not list is no use of that port (members, package C16c)', () => {
    expect(openVia('a')).toBe('open:a');
    expect(client.other()).toBe('other'); // after the family's first step: the test-seeded rule (C28) does not take it
  });

  test('the family using a client member its port does not list is flagged (package C16c)', () => {
    expect(otherVia()).toBe('other');
  });

  test('this family\'s port object handed to the toy store in a crossing is read by the store\'s step, never listed as this family\'s keys (package C18)', () => {
    expect(labelVia({ memo: null, label: 'via' })).toBe('via');
  });

  test('a listener the module subscribed while it loaded, called back from outside, is a callback step of the family (package C21)', () => {
    signal('ping');
    expect(recall('heard').value).toBe('ping');
  });

  test('instanceof a port module\'s class is a port call of its Symbol.hasInstance (package C21)', () => {
    expect(classify(new Error('plain'))).toBe('other');
    expect(classify(hostFailure(503))).toBe('host:503');
  });

  test('reads whose answers settle in one turn, each awaiting another async function, are flagged interleaved (package C21)', async () => {
    const seen = [];
    const source = { read: (id) => Promise.resolve(id), seen: (value) => { seen.push(value); }, done: (id) => { seen.push(`done:${id}`); } };
    expect(['a', 'b', 'c'].map((id) => startRead(source, id))).toEqual(['a', 'b', 'c']);
    await new Promise((resolve) => { setTimeout(resolve, 0); });
    expect(seen).toEqual(['a', 'b', 'c', 'done:a', 'done:b', 'done:c']);
  });

  test('what the body read of window and process while it loaded is answered by the recording\'s load reads (package C22)', () => {
    expect(loadedGlobals()).toEqual({ windowAtLoad: 'undefined', homeAtLoad: process.env.HOME ?? null });
  });

  test('a read of process in a step is no input the recorder takes, and is flagged (package C22)', () => {
    expect(homeNow()).toBe(process.env.HOME ?? null);
  });

  test('an answer settled when its call returned comes before the jobs of the async entry the test calls right after (package C22)', async () => {
    const saved = [];
    const saver = { save: async (value) => { saved.push(value); } };
    expect(saveVia(saver, 'first')).toBe('first');
    expect(await finishVia(saver, 'second')).toBe('second');
    expect(saved).toEqual(['first', 'second']);
  });

  test('what a module the family imports read of its client port while it loaded is that module\'s, answered by the real client (package C23)', () => {
    expect(peerNow()).toBe('other');
  });

  test('the stores a port answers in a Map are ports, and their getState calls effects with answers (package C23)', () => {
    expect(totalOf()).toBe(3);
  });

  test('the stores an injected object holds in a Map are ports, and their getState calls effects with answers (package C30)', () => {
    const children = new Map([['/a', { getState: () => ({ count: 2 }) }], ['/bb', { getState: () => ({ count: 5 }) }]]);
    expect(storesVia({ children })).toBe(19);
  });

  test('what a port listed with wrapAnswers answers is a port object, and its reply a port call (package C30)', () => {
    expect(replyVia('/a', 'q1')).toBe('/a:q1');
  });

  test('a function the test seeds into another family\'s store is that store\'s port, called from this family (package C31)', () => {
    const persist = counterStore.getState().persist;
    counterStore.setState({ persist: (value) => `kept:${value}` });
    expect(persistVia('a')).toBe('kept:a');
    expect(counterStore.getState().persist).not.toBe(persist);
  });

  test('the executor this family handed the toy store while it loaded is called by the toy store\'s step (package C31)', () => {
    expect(runExecutor('x')).toBe('ran:x');
  });

  test('an inline export the test calls runs as a pass-through call, and the family\'s own step is still recorded (package C31)', () => {
    expect(clockInline()).toBe(true);
    expect(remember('inline', 1)).toBe('fast:inline');
  });

  test('a dynamic import the family lists is a port call whose settlement is an input, its namespace a port object (package C32)', async () => {
    expect(notifyVia('fast')).toBe('fast');
    await new Promise((resolve) => { setTimeout(resolve, 0); });
    expect(recall('notified').value).toBe('true');
  });

  test('a gate one call derived and a later call hands out settles in the step of the answer that settles it (package C32)', async () => {
    let release = null;
    const source = { read: () => new Promise((resolve) => { release = resolve; }) };
    const first = gateVia(source);
    const second = gateVia(source);
    expect(second).toBe(first);
    await new Promise((resolve) => { setTimeout(resolve, 0); });
    release('open');
    expect(await second).toBe('gate:open');
  });

  test('a settle the test releases while an import\'s answer is pending overtakes it: that answer is no immediate answer (package C32)', async () => {
    let release = null;
    const held = holdVia({ stop: () => new Promise((resolve) => { release = resolve; }) });
    await new Promise((resolve) => { setTimeout(resolve, 0); });
    expect(notifyVia('fast')).toBe('fast');
    release('stopped');
    expect(await held).toBe('stopped');
    await new Promise((resolve) => { setTimeout(resolve, 0); });
    expect(recall('held').value).toBe('stopped');
    expect(recall('notified').value).toBe('true');
  });

  test('a listener called back inside a port call an earlier input\'s chain made in a later input\'s step is nested in that step (package C32)', async () => {
    const api = { wait: (id, { onWaiting }) => { onWaiting(); return `waited:${id}`; } };
    const first = waitVia(api, 'a');
    const second = waitVia(api, 'b');
    expect(await Promise.all([first, second])).toEqual(['waited:a', 'waited:b']);
    expect(recall('waiting:a').value).toBe('a');
  });

  // Package C32: a test that swaps a member of a port object for its own stub, and puts the original back after the
  // family's step, writes the port with no engine chain running. The write's source names the port object (directly, by
  // an alias the file binds once, or as `Object.assign`'s target), so it is test context and the case is recorded.
  // Through a name the file does not bind to the client the source does not show the port, so that case stays flagged.
  test('the test swaps a client member for its stub and puts the original back after the family\'s step (package C32)', () => {
    const original = client.open;
    stubbed.open = (name) => `stub:${name}`;
    expect(openVia('b')).toBe('stub:b');
    Object.assign(client, { open: original });
    expect(openVia('c')).toBe('open:c');
  });

  test('another family\'s store set in a step is a port call of this family and a step of that store (package C34)', () => {
    expect(resetCountVia(7)).toBe(7);
    expect(counterStore.getState().count).toBe(7);
  });

  test('a test spying on an action of another family\'s store state flags that store, whose step would be the test\'s (unrecordable: test-function)', () => {
    const spy = spyOn(counterStore.getState(), 'persist').mockImplementation((value) => `spied:${value}`);
    expect(persistVia('s')).toBe('spied:s');
    spy.mockRestore();
  });

  test('a function a wrapped port\'s promise answers is a port function, its call a port call (package C34)', async () => {
    expect(await checkVia('a')).toBe('current:a');
    expect(await checkVia('b')).toBe('stale:b');
  });

  test('a stub written through a name the file does not bind to the client is flagged (unrecordable: port-no-line)', () => {
    const original = client.open;
    const holder = { target: client };
    holder.target.open = (name) => `held:${name}`;
    expect(openVia('d')).toBe('held:d');
    client.open = original;
  });
});
