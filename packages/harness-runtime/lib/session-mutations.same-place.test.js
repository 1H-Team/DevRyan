// Two commands that changed the same file, on the product's ledger: the same
// place changed differently is a named conflict, as for whole files; other
// places merge. The line itself is tested in native/ledger-core/tests/merge.rs.
import { afterEach, expect, setDefaultTimeout } from 'bun:test';
import fs from 'node:fs/promises';
import path from 'node:path';
import { cleanupRoots, createLedger, fixture, test } from '../test/session-mutations-fixture.js';

setDefaultTimeout(60_000);
afterEach(cleanupRoots);

const put = (lease, name, text) => fs.writeFile(path.join(lease.viewDirectory, name), text);
const redo = async (f, sessionID) => {
  const tx = await f.runtime.prepareRedo({ directory: f.directory, sessionID });
  return f.runtime.settleRevert({ directory: f.directory, transactionID: tx.id, commit: true });
};
/** Two leases from one state of `x`; the second publishes last and its result is returned. */
const race = async (f, base, first, second, sessions = ['a', 'b']) => {
  await f.write('x', base);
  const late = await f.begin(sessions[1], 'p1', 'late'), early = await f.begin(sessions[0], 'p2', 'early');
  await put(late, 'x', second); await put(early, 'x', first);
  expect((await f.finish(early)).conflicts ?? []).toEqual([]);
  return { late, result: await f.finish(late) };
};

for (const [sessions, who] of [[['a', 'a'], 'one session'], [['a', 'b'], 'two sessions']]) {
  for (const [base, first, second] of [
    ['const n = 1;\n', 'const n = 3;\n', 'const n = 2;\n'],
    ['  return 1;\n', '  return other(2);\n', '  return compute(1);\n'],
    ['a\nold line\nz\n', 'a\nz\n', 'a\nnew line\nz\n'],
  ]) {
    test(`${who}: ${JSON.stringify(first)} and ${JSON.stringify(second)} are a named conflict`, async () => {
      const f = await fixture();
      const { result } = await race(f, base, first, second, sessions);
      expect(result).toMatchObject({ outcome: 'partial', conflicts: [{ path: 'x' }], files: [] });
      expect(await f.read('x')).toBe(first);
    });
  }
}

test('the other files of the command are published, and undo and redo leave the kept text alone', async () => {
  const f = await fixture(); await f.write('x', 'n = 1\n');
  const late = await f.begin('b', 'p1', 'late'), early = await f.begin('a', 'p2', 'early');
  await put(late, 'x', 'n = 2\n'); await put(late, 'y', 'other\n'); await put(early, 'x', 'n = 3\n');
  await f.finish(early);
  expect(await f.finish(late)).toMatchObject({ outcome: 'partial', conflicts: [{ path: 'x' }] });
  expect([await f.read('x'), await f.read('y')]).toEqual(['n = 3\n', 'other\n']);
  await f.revert('b', 'p1');
  expect(await f.read('x')).toBe('n = 3\n');
  await expect(f.read('y')).rejects.toMatchObject({ code: 'ENOENT' });
  await redo(f, 'b');
  expect([await f.read('x'), await f.read('y')]).toEqual(['n = 3\n', 'other\n']);
  await f.revert('a', 'p2');
  expect(await f.read('x')).toBe('n = 1\n');
});

test('the same change by two commands is in the file once and stays until both are undone', async () => {
  const f = await fixture();
  const { result } = await race(f, 'n = 1\n', 'n = 2\n', 'n = 2\n');
  expect(result.conflicts ?? []).toEqual([]);
  expect(await f.read('x')).toBe('n = 2\n');
  await f.revert('a', 'p2'); expect(await f.read('x')).toBe('n = 2\n');
  await f.revert('b', 'p1'); expect(await f.read('x')).toBe('n = 1\n');
  await redo(f, 'a'); expect(await f.read('x')).toBe('n = 2\n');
  await redo(f, 'b'); expect(await f.read('x')).toBe('n = 2\n');
});

test('different words of a line and lines added at one point merge', async () => {
  const f = await fixture();
  expect((await race(f, 'a=1; b=1\n', 'a=2; b=1\n', 'a=1; b=2\n')).result.conflicts ?? []).toEqual([]);
  expect(await f.read('x')).toBe('a=2; b=2\n');
  const g = await fixture();
  expect((await race(g, 'a\nz\n', 'a\nb\nz\n', 'a\nc\nz\n')).result.conflicts ?? []).toEqual([]);
  expect(['a\nb\nc\nz\n', 'a\nc\nb\nz\n']).toContain(await g.read('x'));
});

for (const deletedFirst of [true, false]) {
  test(`a file ${deletedFirst ? 'deleted, then edited' : 'edited, then deleted'} by two commands is a named conflict`, async () => {
    const f = await fixture(); await f.write('x', 'a\nb\n');
    const remove = await f.begin('a', 'p', 'remove'), edit = await f.begin('b', 'q', 'edit');
    await fs.rm(path.join(remove.viewDirectory, 'x')); await put(edit, 'x', 'a\nc\n');
    const [first, last] = deletedFirst ? [remove, edit] : [edit, remove];
    await f.finish(first);
    expect((await f.finish(last)).conflicts).toEqual([{ path: 'x' }]);
    if (deletedFirst) await expect(f.read('x')).rejects.toMatchObject({ code: 'ENOENT' });
    else expect(await f.read('x')).toBe('a\nc\n');
  });
}

test('a file changed outside DevRyan in the same place is kept and named', async () => {
  const f = await fixture(); await f.write('x', 'n = 1\nm = 1\n');
  const lease = await f.begin('a', 'p', 'c'); await put(lease, 'x', 'n = 2\nm = 1\n');
  await f.write('x', 'n = 3\nm = 1\n');
  expect((await f.finish(lease)).conflicts).toEqual([{ path: 'x' }]);
  expect(await f.read('x')).toBe('n = 3\nm = 1\n');
  const next = await f.begin('a', 'q', 'd'); await put(next, 'x', 'n = 4\nm = 1\n');
  await f.write('x', 'n = 3\nm = 5\n');
  expect((await f.finish(next)).conflicts ?? []).toEqual([]);
  expect(await f.read('x')).toBe('n = 4\nm = 5\n');
});

test('a renamed file: another place merges into the new name, the same place is a conflict', async () => {
  for (const [text, conflicts, expected] of [
    ['n = 1\nkeep\nm = 2\n', [], 'n = 3\nkeep\nm = 2\n'],
    ['n = 2\nkeep\nm = 1\n', [{ path: 'x' }], 'n = 3\nkeep\nm = 1\n'],
  ]) {
    const f = await fixture(); await f.write('x', 'n = 1\nkeep\nm = 1\n');
    const late = await f.begin('b', 'p1', 'late'), early = await f.begin('a', 'p2', 'early');
    await put(late, 'x', text);
    await fs.rename(path.join(early.viewDirectory, 'x'), path.join(early.viewDirectory, 'moved'));
    await put(early, 'moved', 'n = 3\nkeep\nm = 1\n');
    await f.finish(early);
    const result = await f.finish(late);
    expect((result.conflicts ?? []).map(({ path }) => ({ path }))).toEqual(conflicts);
    const names = (await fs.readdir(f.directory)).filter((name) => name === 'x' || name === 'moved');
    expect(names).toHaveLength(1);
    expect(await f.read(names[0])).toBe(expected);
  }
});

test('a change undone in between is no conflict: publishing after the undo gives what undoing afterwards gives', async () => {
  for (const undoFirst of [true, false]) {
    const f = await fixture(); await f.write('x', 'n = 1\n');
    const one = await f.begin('a', 'p1', 'c1'); await put(one, 'x', 'n = 2\n'); await f.finish(one);
    const two = await f.begin('b', 'p2', 'c2'); await put(two, 'x', 'n = 3\n');
    if (undoFirst) await f.revert('a', 'p1');
    expect((await f.finish(two)).conflicts ?? []).toEqual([]);
    if (!undoFirst) await f.revert('a', 'p1');
    expect(await f.read('x')).toBe('n = 3\n');
  }
});

test('three commands: the later two meet the first, and a restart changes nothing', async () => {
  const f = await fixture(); await f.write('x', 'a=1; b=1; c=1\n');
  const [one, two, three] = [await f.begin('a', 'p', '1'), await f.begin('b', 'p', '2'), await f.begin('c', 'p', '3')];
  await put(one, 'x', 'a=2; b=1; c=1\n'); await put(two, 'x', 'a=3; b=1; c=1\n'); await put(three, 'x', 'a=1; b=1; c=3\n');
  await f.finish(one);
  const refused = await f.finish(two);
  expect(refused.conflicts).toEqual([{ path: 'x' }]);
  await f.runtime.close();
  f.runtime = createLedger({ directory: f.storage });
  expect(await f.finish(two)).toEqual(refused);
  expect((await f.finish(three)).conflicts ?? []).toEqual([]);
  expect(await f.read('x')).toBe('a=2; b=1; c=3\n');
  await f.revert('a', 'p');
  expect(await f.read('x')).toBe('a=1; b=1; c=3\n');
});
