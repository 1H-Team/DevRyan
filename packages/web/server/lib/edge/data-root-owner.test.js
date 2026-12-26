// The programs the owner lock starts keep their environment readable to the
// user's other processes (`ps`): they get none of the launch secrets.
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { readBootSessionId, readRuntimeProcessStartIdentity } from './data-root-owner.js';

const own = { ACME_TOKEN: 'made-up-token', ACME_DATABASE: 'postgres://user:made-up@db/one', ACME_SETTING: 'plain' };
let before;
beforeEach(() => { before = { ...process.env }; Object.assign(process.env, own); });
afterEach(() => { process.env = before; });

const started = async (probe, output) => {
  const calls = [];
  const answer = await probe((file, _args, options, callback) => { calls.push({ file, env: options.env }); callback(null, output); });
  expect(calls).toHaveLength(1);
  return { answer, ...calls[0] };
};

describe('what the owner lock starts', () => {
  it('starts ps without the launch secrets', async () => {
    const { answer, file, env } = await started((execute) => readRuntimeProcessStartIdentity(792, { platform: 'darwin', execute }), 'Mon Sep 28 10:01:26 2026\n');
    expect([answer, file, env.ACME_SETTING, env.LC_ALL]).toEqual(['darwin:Mon Sep 28 10:01:26 2026', '/bin/ps', 'plain', 'C']);
    expect(JSON.stringify(env)).not.toContain('made-up');
  });

  it('starts sysctl without the launch secrets', async () => {
    const id = '0f8fad5b-d9cb-469f-a165-70867728950e';
    const { answer, file, env } = await started((execute) => readBootSessionId({ platform: 'darwin', execute }), `${id.toUpperCase()}\n`);
    expect([answer, file, env.ACME_SETTING]).toEqual([id, '/usr/sbin/sysctl', 'plain']);
    expect(JSON.stringify(env)).not.toContain('made-up');
  });
});
