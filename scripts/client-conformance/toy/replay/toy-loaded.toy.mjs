// Toy tests of the replayer's load-call family (toy-loaded.mjs, package CH1):
// the replayer's self-test records them and replays the recording. The
// module took a flag, the toy store's count and a storage while it loaded;
// each case uses what it took.
import { describe, expect, test } from 'bun:test';
import { openStore } from './toy-loaded-host.mjs';
import { recall, remember, sizeVia } from './toy-loaded.mjs';
import { boxHook, makeBox } from './toy-store.mjs';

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
    const mine = openStore('mine');
    mine.setItem('x', 1);
    expect(remember('c', 3)).toBe('fast:c');
  });
});
