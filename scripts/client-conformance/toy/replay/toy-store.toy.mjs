// Toy tests of the replayer's store and timer family (toy-store.mjs, package
// C0e): the replayer's self-test records them and replays the recording.
// Timers run on fake timers the test installs, or on real timers the test
// outwaits by far (a 1 ms engine timer before a 40 ms test wait), or that the
// test leaves pending (a 200 ms timer of a test that returns at once, recorded
// as pending at its end), so what the recording holds does not depend on how
// fast the machine is.
import { describe, expect, jest, test } from 'bun:test';
import { addFromHost, addLaterFromHost, addSoonFromHost, fillBox, recallFromHost, rememberFromHost } from './toy-store-host.mjs';
import { label } from './toy-relay.mjs';
import { cancel, cancelSettle, chain, counterStore, debounce, flush, holderOf, settleLater, later, laterThen, loadInto, loadVia, makeBox, memoOf, nudge, register, rememberLater, shelfForTest, shelve, stamp, tallySelectors, tickTwice, makeTally, unregister } from './toy-store.mjs';

const resetStore = () => counterStore.setState({ count: 0, items: [], tags: new Set() });

describe('toy store', () => {
  test('actions replace what they change, and every change notifies in order', () => {
    resetStore();
    const seen = [];
    const first = counterStore.subscribe((state, previous) => { seen.push(['first', state.count, previous.count]); });
    const second = counterStore.subscribe((state) => { seen.push(['second', state.items.length]); });
    counterStore.getState().add('a');
    counterStore.getState().tag('x');
    counterStore.getState().keep();
    first();
    counterStore.getState().add('b');
    second();
    expect(seen).toEqual([['first', 1, 0], ['second', 1], ['first', 1, 1], ['second', 1], ['second', 2]]);
    expect(counterStore.getState().count).toBe(2);
  });

  test('the test sets the state itself, with a partial, an updater and a replacement', () => {
    resetStore();
    counterStore.setState({ count: 5 });
    counterStore.setState((state) => ({ count: state.count + 1 }));
    const kept = counterStore.getState();
    counterStore.setState({ ...kept, items: ['z'] }, true);
    expect(counterStore.getState().count).toBe(6);
    expect(counterStore.getState().tags).toBe(kept.tags);
  });

  test('a subscriber that calls back into the store makes an input inside the notification', () => {
    resetStore();
    const unsubscribe = counterStore.subscribe((state) => { if (!state.tags.has('nested')) counterStore.getState().tag('nested'); });
    counterStore.getState().add('a');
    unsubscribe();
    expect([...counterStore.getState().tags]).toEqual(['nested']);
  });

  test('module state beside the store is kept across calls and cases', () => {
    resetStore();
    counterStore.getState().remember('k', 'v1');
    expect(counterStore.getState().recall('k')).toBe('v1');
    expect(counterStore.getState().persist()).toBe('persist:0');
  });

  test('a later case sees the module state the earlier case left', () => {
    expect(counterStore.getState().recall('k')).toBe('v1');
  });

  test('a module no family maps moves the state between the test\'s own calls (unrecordable: state-moved)', () => {
    resetStore();
    addFromHost('from-host');
    counterStore.getState().add('own');
    expect(counterStore.getState().count).toBe(2);
  });

  // Package C19: a promise job the passed-through call started writes the store with no step open. That flags the toy
  // store's line, as a port call there would, and leaves the toy relay's case of the same test recorded.
  test('a job a module no family maps started writes the store (unrecordable: outside-chain, state-moved), the relay case stays recorded (package C19)', async () => {
    resetStore();
    expect(label(' soon ')).toEqual({ text: 'soon', units: 6 });
    await addSoonFromHost('soon');
    expect(counterStore.getState().items).toEqual(['soon']);
  });

  // Package C34: the timer a call no family maps set fires as part of that call (a pass-through call of the toy store),
  // so the port call its callback makes flags no case, and the relay case stays recorded.
  test('a timer a module no family maps set calls the family\'s port as part of that call, the relay case stays recorded (package C34)', async () => {
    expect(label(' later ')).toEqual({ text: 'later', units: 7 });
    expect(addLaterFromHost('later')).toBe('later');
    await new Promise((resolve) => { setTimeout(resolve, 40); });
  });

  // C0e fix round: a passed-through call moves the state only when the state differs after it.
  test('a module no family maps only reads the state between the test\'s own calls', () => {
    resetStore();
    counterStore.getState().remember('read', 'kept');
    expect(recallFromHost('read')).toBe('kept');
    counterStore.getState().add('own');
    expect(counterStore.getState().count).toBe(1);
  });

  test('a module no family maps writes the module state, with no notification, between the test\'s own calls (unrecordable: state-moved)', () => {
    resetStore();
    counterStore.getState().remember('host', 'before');
    rememberFromHost('host', 'after');
    expect(counterStore.getState().recall('host')).toBe('after');
  });

  test('a module no family maps writes a box the family handed out, through the family\'s own reference (unrecordable: handed-out-touched)', () => {
    const box = makeBox('host-box');
    fillBox('host-box', 'from-host');
    expect(box.getState().items).toEqual(['from-host']);
  });

  test('a box the family handed out, written by the test through what it was handed', () => {
    const box = makeBox('own-box');
    box.setState({ items: ['own'] });
    expect(box.getState().items).toEqual(['own']);
  });

  test('a loader answer that settles after the test ended is a late step of its case', () => {
    resetStore();
    void loadInto(() => Bun.sleep(50).then(() => 'loaded'));
    expect(counterStore.getState().count).toBe(0);
  });

  test('the next test touches no family while the late answer settles', async () => {
    await new Promise((resolve) => { setTimeout(resolve, 100); });
  });

  test('a later case starts from what the late step left', () => {
    expect(counterStore.getState().recall('host')).toBe('after');
    expect(counterStore.getState().count).toBe(1);
  });

  // Package CH1: an argument that holds a weak collection, at an injected port position and at a plain one.
  test('a source handed in that holds a weak collection is a port, and what it answers settles as an input', async () => {
    resetStore();
    class Source {
      constructor() { this.sizes = new WeakMap(); this.seen = new WeakSet(); }
      load() { return Promise.resolve('via'); }
    }
    expect(await loadVia(new Source())).toBe('via');
    expect(counterStore.getState().count).toBe(1);
  });

  test('a weak collection in a plain argument is handed back as itself', () => {
    const memo = new WeakMap();
    const result = memoOf({ memo, label: 'weak' });
    expect(result.memo).toBe(memo);
    expect(result.again).toBe(memo);
  });
});

describe('toy owner (package C16c)', () => {
  const owner = (label) => {
    const seen = [];
    return { label, seen, nudge(name) { seen.push(name); } };
  };

  test('the owner handed in again is the same object: clearing it by identity clears the registration', () => {
    const first = owner('first');
    register(first);
    nudge('a');
    first.label = 'changed between the two hand-overs';
    unregister(first);
    nudge('b');
    expect(first.seen).toEqual(['a']);
  });

  test('another object with the same content is no owner: clearing it leaves the registration', () => {
    const first = owner('same');
    register(first);
    unregister(owner('same'));
    nudge('c');
    expect(first.seen).toEqual(['c']);
    unregister(first);
  });

  test('a holder of a port object handed over again is rebuilt in place, the port object untouched', () => {
    const holder = holderOf({ label: 'held', load: () => 1 });
    register(holder);
    holder.note = 'added by the test';
    unregister(holder);
    expect(holder.source.label).toBe('held');
  });
});

describe('toy timers', () => {
  test('a real timer fires before the test outwaits it, and a clock read is nominal', async () => {
    later(1, 'real');
    await new Promise((resolve) => { setTimeout(resolve, 40); });
    expect(stamp('now')).toMatch(/^now@\d+$/);
  });

  test('a real timer whose callback logs before it returns and after, in the job it started', async () => {
    laterThen(1, 'split');
    await new Promise((resolve) => { setTimeout(resolve, 40); });
  });

  test('a timer still pending when the test ends is recorded as pending, and its firing is no step', () => {
    resetStore();
    rememberLater(200, 'pending');
    expect(counterStore.getState().recall('pending')).toBe(null);
  });

  test('the next test touches no family while the pending timer fires', async () => {
    await new Promise((resolve) => { setTimeout(resolve, 300); });
  });

  test('a later case starts from the module state the pending timer left (seeded in file order too)', () => {
    expect(counterStore.getState().recall('pending')).toBe('fired');
  });

  test('a vanilla store in a module binding is the family state, read through getState and seeded (package C16a)', () => {
    expect(shelve('a')).toBe(1);
    expect(shelfForTest().getState().items).toEqual(['a']);
  });

  test('the store a test getter hands out again in a later case is named in that case (package C16a)', () => {
    expect(shelve('b')).toBe(2);
    expect(shelfForTest().getState().items).toEqual(['a', 'b']);
  });

  test('a debounce timer set in one case is left pending in a module binding (package C18)', () => {
    expect(debounce('a')).toBe('a');
  });

  test('a later case clears the handle the binding holds, a timer of an earlier case, alone too (package C18)', () => {
    expect(debounce('b')).toBe('b');
    flush();
  });

  // Package C33: the test answers setTimeout with its own numbers; the family keeps them in a module Map, so the state
  // holds them, and a replay, which has no such fake, hands back the recorded number.
  test('a timer handle the test\'s own setTimeout answers is kept in the module state and fired by the test (package C33)', () => {
    const fired = new Map();
    let next = 7000;
    const realSetTimeout = globalThis.setTimeout;
    const realClearTimeout = globalThis.clearTimeout;
    globalThis.setTimeout = (handler, delay) => { if (delay !== 250) return realSetTimeout(handler, delay); const id = next++; fired.set(id, handler); return id; };
    globalThis.clearTimeout = (id) => { if (!fired.delete(id)) realClearTimeout(id); };
    try {
      expect(settleLater('a')).toBe('a');
      expect(settleLater('a')).toBe('a');
      const due = [...fired.values()];
      fired.clear();
      for (const fire of due) fire();
      expect(settleLater('b')).toBe('b');
      cancelSettle('b');
      expect(fired.size).toBe(0);
    } finally {
      globalThis.setTimeout = realSetTimeout;
      globalThis.clearTimeout = realClearTimeout;
    }
  });

  test('a clear of a timer the test set itself names its handle, not a timer of the family', () => {
    const own = setTimeout(() => {}, 1000);
    expect(cancel(own)).toBe('cancelled');
  });

  test('fake timers the test installs: a timer that sets another, an interval its own callback clears, a cancel', () => {
    jest.useFakeTimers();
    try {
      chain('c');
      tickTwice('t');
      const handle = later(50, 'never');
      jest.advanceTimersByTime(20);
      expect(cancel(handle)).toBe('cancelled');
      jest.advanceTimersByTime(100);
    } finally {
      jest.useRealTimers();
    }
  });

  // Package C26: the selectors of a namespace export are entries (one calls the family's port), each handing out the
  // selector it makes, which the test runs on the store's state.
  test('a namespace of selectors over the store\'s state (package C26)', () => {
    resetStore();
    const size = tallySelectors.size();
    expect(size(counterStore.getState())).toBe(0);
    expect(tallySelectors.itemsOr('none')(counterStore.getState())).toBe('none');
    counterStore.getState().add('a');
    expect(size(counterStore.getState())).toBe(1);
    expect(tallySelectors.itemsOr(tallySelectors.none)(counterStore.getState())).toEqual(['a']);
    expect(tallySelectors.logged('counter')(counterStore.getState())).toBe('selected:counter:1');
  });

  // Package C26: the state a store the family made hands out, given back to one of its entries (a selector), stays the
  // engine's: the action read from it afterwards is still the family's input, never the test's own function.
  test('a store the family made, its state handed back to a selector between its action\'s calls (package C26)', () => {
    const tally = makeTally();
    const size = tallySelectors.size();
    expect(size(tally.getState())).toBe(0);
    tally.getState().add('a');
    expect(size(tally.getState())).toBe(1);
    tally.getState().add('b');
    expect(tallySelectors.itemsOr(tallySelectors.none)(tally.getState())).toEqual(['a', 'b']);
    expect(tallySelectors.logged('tally')(tally.getState())).toBe('selected:tally:2');
  });

  // Package C27: a test that replaces Array.prototype.filter to count the calls (as the message records' test does)
  // counts the family's own only: the recorder filters through the method it took at load, never the one put in.
  test('a test that counts Array.prototype.filter calls counts the family\'s own only (package C27)', () => {
    resetStore();
    const original = Array.prototype.filter;
    let calls = 0;
    let found;
    let afterSteps;
    Array.prototype.filter = function filter(...args) { calls += 1; return original.apply(this, args); };
    try {
      counterStore.getState().add('ab');
      counterStore.getState().add('c');
      afterSteps = calls;
      found = tallySelectors.matching('a')(counterStore.getState());
    } finally {
      Array.prototype.filter = original;
    }
    expect(found).toEqual(['ab']);
    expect([afterSteps, calls]).toEqual([0, 1]);
  });
});
