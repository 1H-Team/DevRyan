import { describe, expect, it, vi } from 'vitest';
import { isDirectLocalRequest } from '../security/direct-local-request.js';
import { ownsHost } from './host-owner.js';

const admin = { role: 'admin', scope: 'managed' };
const runtime = ({ configured = true, local = null, principal = null, ...rest } = {}) => ({
  enabled: configured,
  connection: { configured, authenticateLocalOwner: vi.fn(() => local) },
  resolvePrincipal: vi.fn(async () => principal),
  ...rest,
});

describe('who owns the host, for a call of the app', () => {
  it('is the app itself where there are no accounts', async () => {
    const host = runtime({ configured: false });
    expect(await ownsHost(host, null)).toBe(true);
    expect(host.resolvePrincipal).not.toHaveBeenCalled();
  });

  it('is the enrolled local owner or an administrator, by the cookies the app was given', async () => {
    const enrolled = runtime({ local: { id: 'owner' } });
    expect(await ownsHost(enrolled, 'devryan_local_owner=t')).toBe(true);
    const request = enrolled.connection.authenticateLocalOwner.mock.calls[0][0];
    expect(request.headers.cookie).toBe('devryan_local_owner=t');
    expect(isDirectLocalRequest(request)).toBe(true);
    expect(await ownsHost(runtime({ principal: admin }), 'session=t')).toBe(true);
  });

  it.each([
    ['nobody', null, 'session=t'],
    ['a managed user', { role: 'user', scope: 'managed' }, 'session=t'],
    ['an administrator remembered while offline', { ...admin, offlineGrace: true }, 'session=t'],
    ['an administrator of another scope', { role: 'admin', scope: 'tunnel' }, 'session=t'],
    ['no session', admin, null],
    ['no text', admin, { cookie: 'session=t' }],
    ['a header of more than one line', admin, 'session=t\r\nhost: x'],
    ['too much', admin, `session=${'t'.repeat(9000)}`],
  ])('is not %s', async (_name, principal, cookie) => {
    expect(await ownsHost(runtime({ principal }), cookie)).toBe(false);
  });

  it('is nobody when accounts are on and cannot be asked', async () => {
    expect(await ownsHost({ enabled: true }, 'session=t')).toBe(false);
    expect(await ownsHost(runtime({ resolvePrincipal: undefined }), 'session=t')).toBe(false);
    expect(await ownsHost(runtime({ resolvePrincipal: async () => { throw new Error('offline'); } }), 'session=t')).toBe(false);
  });
});
