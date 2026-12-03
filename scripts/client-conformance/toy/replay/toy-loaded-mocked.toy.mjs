// Toy test of the replayer's load-call family (toy-loaded.mjs) with its port
// module mocked before the module loads (package C22), as a product test
// mocks the opencode client before the directory store loads: the module's
// load-time calls of the mocked exports are its load calls all the same, so
// the replay opens the family with their answers.
import { describe, expect, mock, test } from 'bun:test';

const actual = await import('./toy-loaded-host.mjs');
mock.module('./toy-loaded-host.mjs', () => ({ ...actual, readFlag: (name) => (name === 'fast' ? false : actual.readFlag(name)) }));
const { remember } = await import('./toy-loaded.mjs');

describe('toy loaded, its host mocked', () => {
  test('a mocked port the module called while it loaded answered a load call (package C22)', () => {
    expect(remember('m', 1)).toBe('slow:m');
  });
});
