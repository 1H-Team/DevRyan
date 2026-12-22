import { describe, expect, it } from 'vitest';

import { assertGitValue, assertOptionalGitValue, assertWorktreeAddArgs, gitFlags } from './arguments.js';

const refused = { code: 'GIT_INVALID_ARGUMENT', statusCode: 400 };

describe('Git argument rule', () => {
  it.each(['main', 'feature/a-b', 'HEAD~2', 'stash@{0}', '@{upstream}', '^main', 'origin/main', 'https://example.com/a.git', 'refs/heads/main', 'é'])(
    'returns %s unchanged', (value) => expect(assertGitValue(value, 'Branch')).toBe(value),
  );

  it.each(['-', '-x', '--output=x', ' --x', 'refs/heads/-x', 'heads/-x', 'refs/remotes/--x/y', 'a\nb', 'a\0', 'a\x7f', ['main'], { a: 1 }, 1, undefined])(
    'refuses %j', (value) => {
      let error;
      try { assertGitValue(value, 'Branch'); } catch (cause) { error = cause; }
      expect(error).toMatchObject(refused);
      expect(error.message).toMatch(/^Branch /);
    },
  );

  it('lets an absent optional value through', () => {
    expect(assertOptionalGitValue(undefined, 'Branch')).toBeUndefined();
    expect(assertOptionalGitValue('', 'Branch')).toBe('');
  });

  it('accepts only listed flags, without values', () => {
    expect(gitFlags('push', ['--set-upstream'])).toEqual(['--set-upstream']);
    expect(gitFlags('pull', { '--ff-only': null })).toEqual(['--ff-only']);
    expect(gitFlags('fetch', undefined)).toEqual([]);
    expect(gitFlags('fetch', 'text')).toEqual([]);
    for (const options of [['--upload-pack=x'], ['main'], { '--exec': 'x' }, { '--force': 'x' }, [['--force']]]) {
      expect(() => gitFlags('push', options)).toThrow(expect.objectContaining(refused));
    }
  });

  it('checks a stored worktree command', () => {
    const stored = ['worktree', 'add', '--no-checkout', '-b', 'next', '/tmp/next', 'origin/main'];
    expect(assertWorktreeAddArgs(stored)).toBe(stored);
    expect(assertWorktreeAddArgs(['worktree', 'add', '--no-checkout', '/tmp/next', 'main'])).toHaveLength(5);
    for (const args of [
      ['worktree', 'add', '--no-checkout', '-b', 'next', '/tmp/next', '--force'],
      ['worktree', 'add', '--no-checkout', '-b', '-x', '/tmp/next'],
      ['worktree', 'remove', '--force', '/tmp/next'],
    ]) expect(() => assertWorktreeAddArgs(args)).toThrow(expect.objectContaining(refused));
  });
});
