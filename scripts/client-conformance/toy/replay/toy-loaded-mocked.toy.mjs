// Toy test of the replayer's load-call family (toy-loaded.mjs) with its port
// module mocked before the module loads (package C22), as a product test
// mocks the opencode client before the directory store loads: the module's
// load-time calls of the mocked exports are its load calls all the same, so
// the replay opens the family with their answers. Package C23: the mock's own
// Map of stores, whose entries' getState the family calls, are ports all the
// same (its port is listed with `collections`), as the permission store's test
// mocks the sync refs' child stores.
import { describe, expect, mock, test } from 'bun:test';

const actual = await import('./toy-loaded-host.mjs');
let counts = [5];
mock.module('./toy-loaded-host.mjs', () => ({
  ...actual,
  readFlag: (name) => (name === 'fast' ? false : actual.readFlag(name)),
  childStores: () => ({ children: new Map(counts.map((count, index) => [`/m${index}`, { getState: () => ({ count }) }])) }),
}));
const { remember, totalOf } = await import('./toy-loaded.mjs');

describe('toy loaded, its host mocked', () => {
  test('a mocked port the module called while it loaded answered a load call (package C22)', () => {
    expect(remember('m', 1)).toBe('slow:m');
  });

  test('the stores a mocked port answers in a Map are ports, and their getState calls effects with answers (package C23)', () => {
    counts = [5, 7, 11];
    expect(totalOf()).toBe(23);
  });
});
