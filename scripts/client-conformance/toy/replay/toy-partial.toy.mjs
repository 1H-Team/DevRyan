// Toy tests of the replayer's partial family (toy-partial.mjs, package C27):
// the replayer's self-test records them and replays the recording. The test
// calls the module's code no family maps between the entry's calls: a port
// call and a real timer the test outwaits by far (a 1 ms timer before a 40 ms
// test wait), so what the recording holds does not depend on how fast the
// machine is.
import { describe, expect, test } from 'bun:test';
import { initials, note, noteSoon } from './toy-partial.mjs';

describe('toy partial family', () => {
  test('the entry is judged, and the module\'s code no family maps flags nothing (package C27)', async () => {
    expect(initials(['ada', 'bob'])).toBe('ab');
    expect(note('a')).toBe('note:a');
    const fired = [];
    noteSoon('b', (line) => { fired.push(line); });
    await new Promise((resolve) => { setTimeout(resolve, 40); });
    expect(fired).toEqual(['soon:b']);
    expect(initials(['cy'])).toBe('c');
  });
});
