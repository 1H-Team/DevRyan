import { describe, expect, test } from 'bun:test';
import {
  decodeDisplaySession,
  decodeDisplaySessionList,
  decodeSessionEventInfo,
  isSessionFork,
  isSessionLifecycleTimestamp,
  isSessionOutcome,
  readSessionLifecycle,
  sameSessionLifecycle,
  withSessionLifecycle,
} from './display-session';
import type { DisplaySession } from './types';

const raw = (extra: Record<string, unknown> = {}, time: Record<string, unknown> = {}) => ({
  id: 'ses_1',
  title: 'Session',
  time: { created: 1, updated: 2, ...time },
  ...extra,
});

describe('decodeDisplaySession', () => {
  test('returns the same reference for valid lifecycle and fork facts', () => {
    const value = raw(
      { outcome: 'failed', fork: { sessionID: 'ses_0', boundary: { type: 'before', messageID: 'msg_1' } } },
      { busy: 10, idle: 20, viewed: 0 },
    );
    const decoded = decodeDisplaySession(value);

    expect(decoded).toBe(value);
    expect(decoded ? readSessionLifecycle(decoded) : null).toEqual({
      busy: 10,
      idle: 20,
      viewed: 0,
      outcome: 'failed',
      fork: { sessionID: 'ses_0', boundary: { type: 'before', messageID: 'msg_1' } },
    });
  });

  test('returns plain sessions unchanged', () => {
    const value = raw();
    expect(decodeDisplaySession(value)).toBe(value);
  });

  test('drops invalid lifecycle values and keeps the rest of the record', () => {
    const decoded = decodeDisplaySession(raw(
      { outcome: 'done', fork: { sessionID: 'ses_0', boundary: { type: 'after', messageID: 'msg_1' } } },
      { busy: Number.NaN, idle: -1, viewed: '5' },
    ));

    expect(decoded).toEqual({ id: 'ses_1', title: 'Session', time: { created: 1, updated: 2 } });
    expect(decoded ? Object.hasOwn(decoded, 'outcome') : true).toBe(false);
    expect(decoded ? Object.hasOwn(decoded.time, 'busy') : true).toBe(false);
  });

  test('drops a fork without a source session or boundary message', () => {
    expect(decodeDisplaySession(raw({ fork: { sessionID: '', boundary: { type: 'through', messageID: 'm' } } }))?.fork)
      .toBeUndefined();
    expect(decodeDisplaySession(raw({ fork: { sessionID: 's', boundary: { type: 'through', messageID: '' } } }))?.fork)
      .toBeUndefined();
    expect(decodeDisplaySession(raw({ fork: { sessionID: 's' } }))?.fork).toBeUndefined();
  });

  test('rejects values without a session identity', () => {
    expect(decodeDisplaySession(null)).toBeNull();
    expect(decodeDisplaySession({ id: '', time: {} })).toBeNull();
    expect(decodeDisplaySession({ id: 'ses_1' })).toBeNull();
    expect(decodeDisplaySession([raw()])).toBeNull();
  });

  test('decodes event info and REST lists', () => {
    const value = raw({}, { idle: 5 });
    expect(decodeSessionEventInfo({ sessionID: 'ses_1', info: value })).toBe(value);
    expect(decodeSessionEventInfo({ info: 'nope' })).toBeNull();
    expect(decodeSessionEventInfo(undefined)).toBeNull();
    expect(decodeDisplaySessionList([value, null, { id: 'x' }])).toEqual([value]);
    expect(decodeDisplaySessionList(undefined)).toEqual([]);
  });
});

describe('lifecycle facts characterization (CT1)', () => {
  test('a negative timestamp is no lifecycle timestamp', () => {
    expect(isSessionLifecycleTimestamp(-1)).toBe(false);
    expect(isSessionLifecycleTimestamp(0)).toBe(true);
  });

  test('interrupted is an outcome', () => {
    expect(isSessionOutcome('interrupted')).toBe(true);
  });

  test('isSessionFork accepts a complete fork and refuses an empty record', () => {
    expect(isSessionFork({ sessionID: 'ses_0', boundary: { type: 'before', messageID: 'msg_1' } })).toBe(true);
    expect(isSessionFork({})).toBe(false);
  });

  test('forks that differ only in their boundary message are not the same lifecycle', () => {
    expect(sameSessionLifecycle(
      { fork: { sessionID: 'ses_0', boundary: { type: 'before', messageID: 'msg_1' } } },
      { fork: { sessionID: 'ses_0', boundary: { type: 'before', messageID: 'msg_2' } } },
    )).toBe(false);
  });

  test('lifecycles that differ only in viewed are not the same', () => {
    expect(sameSessionLifecycle({ viewed: 1 }, { viewed: 2 })).toBe(false);
  });

  test('withSessionLifecycle deletes an outcome and a fork the lifecycle leaves out', () => {
    const session = raw({
      outcome: 'failed',
      fork: { sessionID: 'ses_0', boundary: { type: 'through', messageID: 'msg_1' } },
    }) as unknown as DisplaySession;
    const next = withSessionLifecycle(session, {});
    expect(next).not.toBe(session);
    expect('outcome' in next).toBe(false);
    expect('fork' in next).toBe(false);
  });
});
