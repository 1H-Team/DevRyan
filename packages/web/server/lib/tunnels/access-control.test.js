import fs from 'node:fs/promises';
import crypto from 'node:crypto';
import os from 'node:os';
import path from 'node:path';
import http from 'node:http';
import express from 'express';
import request from '../../test-supertest.js';
import WebSocket from 'ws';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { createSupabaseConnection } from '../multi-user/supabase-connection.js';
import { createDisconnectedAuth } from '../multi-user/disconnected-auth.js';
import { createMultiUserRuntime } from '../multi-user/runtime.js';
import { registerAuthAndAccessRoutes } from '../opencode/core-routes.js';
import { createTunnelAccessControl, registerTunnelAccessBoundary, hasTunnelBoundaryAuthorization, TUNNEL_LINK_TTL_MS, TUNNEL_SESSION_TTL_MS } from './access-control.js';
import { attachSupabaseConnectionBoundary } from '../multi-user/connection-routes.js';
import { isDirectLocalRequest } from '../security/direct-local-request.js';
import { createRequestSecurityRuntime } from '../security/request-security.js';
import { createTerminalRuntime } from '../terminal/runtime.js';
import { createMessageStreamWsRuntime } from '../event-stream/runtime.js';
import { createPreviewProxyRuntime } from '../preview/proxy-runtime.js';
import { getRequestPrincipal } from '../multi-user/request-context.js';
import { createProxyMiddleware, responseInterceptor } from 'http-proxy-middleware';

const OTHER = '00000000-0000-4000-8000-000000000002';
const OWNER = '00000000-0000-4000-8000-000000000003';
const remote = { Host: 'tunnel.example.test', Origin: 'https://tunnel.example.test', 'X-Forwarded-For': '192.0.2.1', 'X-Forwarded-Proto': 'https' };
const roots = []; const disposers = [];
afterEach(async () => { for (const close of disposers.splice(0).reverse()) await close(); for (const root of roots.splice(0)) await fs.rm(root, { recursive: true, force: true }); });
// supertest's own listener binds the dual-stack wildcard (::) yet connects to
// 127.0.0.1. macOS can give that listener a port another local process already
// holds on 127.0.0.1 (OpenCode, Docker, a running DevRyan), which then answers
// instead of the fixture: spurious 404s, or a foreign 401/403 passing an
// assertion. An explicit loopback listener is the only possible responder.
// Stand-in for a private desktop capability registered after the boundary (the
// retired runtime-service routes were the real one): its paths must never be
// reached from a tunnel, and its upgrade gate must see the boundary's mark on an
// admitted upgrade and leave that socket to the later account check.
function registerPrivateCapabilityStandIn(app, { server = null, reached } = {}) {
  app.use(['/api/runtime-service', '/auth/runtime-service-bootstrap'], (_req, res) => { reached(); res.sendStatus(200); });
  server?.on('upgrade', (req, socket) => {
    if (req.tunnelAccessDenied || socket.destroyed || hasTunnelBoundaryAuthorization(req)) return;
    socket.write('HTTP/1.1 401 Unauthorized\r\nConnection: close\r\nContent-Length: 0\r\n\r\n');
    socket.destroy();
  });
}
async function listenOnLoopback(server) {
  await new Promise((resolve, reject) => { server.once('error', reject); server.listen(0, '127.0.0.1', resolve); });
  disposers.push(() => new Promise((resolve) => { server.closeAllConnections(); server.close(resolve); }));
  return server;
}
async function fixture(mode = 'absent', ownerAccess = false) {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-tunnel-access-')); roots.push(root);
  const config = { dataDirectory: root, configured: mode !== 'absent', enabled: mode === 'on' };
  const connection = await createSupabaseConnection({ config, fetchImpl: () => { throw new Error('Cloud calls forbidden in this test'); } });
  disposers.push(() => connection.dispose());
  if (mode === 'absent') await connection.bootstrapLocalOwner();
  else await connection.rememberOwner({ id: OWNER, role: 'admin', scope: 'managed' }, { setHeader() {} });
  let now = Date.now();
  const controller = createTunnelAccessControl({ now: () => now });
  await controller.initialize({ connection }); disposers.push(() => controller.dispose());
  await controller.setActiveTunnel({ publicUrl: 'https://tunnel.example.test', mode: 'managed-remote' });
  const app = express(); app.set('trust proxy', true);
  const server = http.createServer(app); const forbidden = vi.fn();
  registerTunnelAccessBoundary(app, server, { controller, connection });
  attachSupabaseConnectionBoundary(app, server, connection, { allowRemoteRequest: hasTunnelBoundaryAuthorization });
  // Mirrors the ordering in bootstrap-runtime: private handlers precede /api
  // auth. No tunnel request may reach them, even with Supabase On.
  app.use('/api/desktop', (_req, res) => { forbidden(); res.sendStatus(200); });
  registerPrivateCapabilityStandIn(app, { reached: forbidden });
  app.use((req, res, next) => {
    if (connection.enabled && !req.principal && !isDirectLocalRequest(req)) return res.sendStatus(401);
    next();
  });
  const unconfiguredRuntime = ownerAccess && mode === 'absent'
    ? await createMultiUserRuntime({ dataDirectory: root, fetchImpl: () => { throw new Error('No cloud requests'); } }) : null;
  if (unconfiguredRuntime) disposers.push(async () => { await unconfiguredRuntime.connection.dispose(); });
  const auth = unconfiguredRuntime ? unconfiguredRuntime.wrapLegacyAuthController({ enabled: false })
    : ownerAccess ? createDisconnectedAuth(connection)
    : { ensureSessionToken: vi.fn(async () => mode === 'on' ? null : 'password-free-fixture') };
  if (ownerAccess) {
    registerAuthAndAccessRoutes(app, { uiAuthController: auth, tunnelAuthController: controller,
      readSettingsFromDiskMigrated: async () => ({}), normalizeTunnelSessionTtlMs: () => TUNNEL_SESSION_TTL_MS });
    app.all('/api/session', (req, res) => res.json({ principal: req.principal, contextualScope: getRequestPrincipal()?.scope }));
    app.get('/api/session/events', (_req, res) => { res.type('text/event-stream'); res.write('event: ready\ndata: {}\n\n'); });
  }
  const rejectWebSocketUpgrade = (socket, status) => { socket.end(`HTTP/1.1 ${status} Rejected\r\nContent-Length: 0\r\n\r\n`); };
  const isRequestOriginAllowed = ownerAccess
    ? createRequestSecurityRuntime({ readSettingsFromDiskMigrated: async () => ({}) }).isRequestOriginAllowed : async () => true;
  const terminal = createTerminalRuntime({ app, server, express, fs: {}, path, uiAuthController: auth,
    buildAugmentedPath: () => '', searchPathFor: () => null, isExecutable: () => false,
    isRequestOriginAllowed, rejectWebSocketUpgrade, TERMINAL_INPUT_WS_HEARTBEAT_INTERVAL_MS: 30000,
    TERMINAL_INPUT_WS_REBIND_WINDOW_MS: 1000, TERMINAL_INPUT_WS_MAX_REBINDS_PER_WINDOW: 3 });
  disposers.push(() => terminal.shutdown());
  const events = createMessageStreamWsRuntime({ server, uiAuthController: auth, isRequestOriginAllowed, rejectWebSocketUpgrade,
    buildOpenCodeUrl: () => { throw new Error('No host event upstream allowed'); }, getOpenCodeAuthHeaders: () => ({}), wsClients: new Set() });
  disposers.push(() => events.close());
  const preview = createPreviewProxyRuntime({ crypto, URL, createProxyMiddleware, responseInterceptor });
  preview.attach(app, { server, express, uiAuthController: auth, isRequestOriginAllowed, rejectWebSocketUpgrade, classifyRequestScope: controller.classifyRequestScope });
  disposers.push(() => preview.shutdown());
  app.use((_req, res) => { forbidden(); res.sendStatus(200); });
  await listenOnLoopback(server);
  const issue = () => controller.issueBootstrapToken();
  const exchange = (token, headers = remote) => request(server).post('/tunnel/connect').set(headers).set('X-DevRyan-CSRF', '1').send({ token });
  const login = async () => {
    const link = await issue(); const response = await exchange(link.token); expect(response.status).toBe(200);
    return response.headers['set-cookie'][0].split(';')[0];
  };
  return { root, config, controller, connection, app, server, forbidden, issue, exchange, login, now: () => now, advance: (ms) => { now += ms; } };
}

describe('managed remote owner access with Supabase Off', () => {
  it('captures a real owner grant without trusting copied principals and rechecks revocation, profile and expiry', async () => {
    const f = await fixture('off', true);
    const mint = async () => {
      const link = await f.controller.issueBootstrapToken();
      const login = await f.exchange(link.token);
      const req = { headers: { host: remote.Host, cookie: login.headers['set-cookie'][0].split(';')[0] } };
      const principal = f.controller.principalFor(f.controller.getTunnelSessionFromRequest(req));
      const check = f.controller.captureAuthorization(principal);
      expect(check()).toBe(true); expect(f.controller.captureAuthorization(structuredClone(principal))).toBeNull();
      return { principal, check };
    };
    const first = await mint(); await f.controller.revokeGrant(first.principal.tunnelGrant.id); expect(first.check()).toBe(false);
    const second = await mint(); await f.controller.setActiveTunnel({ publicUrl: 'https://other.example.test', mode: 'managed-remote' }); expect(second.check()).toBe(false);
    await f.controller.setActiveTunnel({ publicUrl: 'https://tunnel.example.test', mode: 'managed-remote' });
    const third = await mint(); f.advance(TUNNEL_SESSION_TTL_MS + 1); expect(third.check()).toBe(false);
  });
  it.each(['off', 'absent'])('authenticates the owner without cloud dependencies with configuration %s', async (mode) => {
    const f = await fixture(mode, true);
    const link = await f.controller.issueBootstrapToken();
    const localCookie = await f.connection.issueLocalOwnerSession();
    expect((await request(f.server).get('/api/session').set(remote).set('Cookie', `${localCookie.name}=${localCookie.value}`)).status).toBe(401);
    expect((await request(f.server).get('/api/session').set(remote)).status).toBe(401);
    expect((await f.exchange(link.token, { ...remote, Origin: 'https://attacker.test' })).status).toBe(403);
    const login = await f.exchange(link.token);
    expect(login.status).toBe(200); expect(login.body.redirectUrl).toBe('/');
    expect(login.headers['set-cookie'][0]).toContain('HttpOnly; Secure; SameSite=Strict');
    const cookie = login.headers['set-cookie'][0].split(';')[0];
    expect((await f.exchange(link.token)).status).toBe(401);
    const status = await request(f.server).get('/auth/session').set(remote).set('Cookie', cookie);
    expect(status.body).toMatchObject({ authenticated: true, mode: 'local', principal: { role: 'admin', scope: 'local-admin', policy: { terminal: true, files: true } } });
    expect(status.text).not.toContain('settingsOverrides');
    const session = await request(f.server).get('/api/session').set(remote).set('Cookie', cookie);
    expect(session.status).toBe(200); expect(session.body.contextualScope).toBe('local-admin');
    expect((await request(f.server).post('/api/session').set(remote).set('Cookie', cookie)).status).toBe(403);
    expect((await request(f.server).post('/api/session').set(remote).set('Cookie', cookie).set('X-DevRyan-CSRF', '1')).status).toBe(200);
    for (const route of ['/api/desktop/browser-cdp', '/API/DESKTOP/browser-cdp', '/api/runtime-service/handshake', '/api/devryan/tunnel/links', '/API/OPENCHAMBER/TUNNEL/links', '/api/system/supabase-connection', '/api/passkeys', '/auth/passkey/register/options']) {
      expect((await request(f.server).get(route).set(remote).set('Cookie', cookie)).status, route).toBe(403);
    }
    expect(f.forbidden).not.toHaveBeenCalled();
    const logout = await request(f.server).post('/auth/logout').set(remote).set('Cookie', cookie).set('X-DevRyan-CSRF', '1');
    expect(logout.status).toBe(200);
    expect((await request(f.server).get('/api/session').set(remote).set('Cookie', cookie)).status).toBe(401);
    expect(f.connection.authenticateLocalOwner({ socket: { remoteAddress: '127.0.0.1' }, headers: { host: 'localhost', cookie: `${localCookie.name}=${localCookie.value}` } })).not.toBeNull();
  });

  it('authorizes the real terminal WebSocket and closes it on owner grant revocation', async () => {
    const f = await fixture('off', true);
    const link = await f.controller.issueBootstrapToken();
    const login = await f.exchange(link.token);
    const cookie = login.headers['set-cookie'][0].split(';')[0];
    const session = f.controller.getTunnelSessionFromRequest({ headers: { host: remote.Host, cookie } });
    const ws = new WebSocket(`ws://127.0.0.1:${f.server.address().port}/api/terminal/ws`, { headers: { ...remote, Cookie: cookie } });
    disposers.push(() => ws.terminate());
    await new Promise((resolve, reject) => { ws.once('open', resolve); ws.once('error', reject); });
    const closed = new Promise((resolve) => ws.once('close', resolve));
    await f.controller.revokeGrant(session.grantId);
    await closed;
    expect(f.controller.getTunnelSessionFromRequest({ headers: { host: remote.Host, cookie } })).toBeNull();
  });

  it('resumes owner authorization after restart without issuing a fresh link, and enforces expiry', async () => {
    const f = await fixture('off', true);
    const link = await f.controller.issueBootstrapToken();
    const login = await f.exchange(link.token);
    const req = { headers: { host: remote.Host, cookie: login.headers['set-cookie'][0].split(';')[0] } };
    await f.controller.dispose();
    const connection = await createSupabaseConnection({ config: f.config, fetchImpl: () => { throw new Error('No cloud requests'); } });
    disposers.push(() => connection.dispose());
    const controller = createTunnelAccessControl({ now: f.now });
    await controller.initialize({ connection }); disposers.push(() => controller.dispose());
    expect(controller.getResumeProfile()).toMatchObject({ hostname: remote.Host, mode: 'managed-remote' });
    await controller.setActiveTunnel({ publicUrl: `https://${remote.Host}`, mode: 'managed-remote' });
    expect(controller.getTunnelSessionFromRequest(req)?.access).toBe('owner');
    const expiring = await controller.issueBootstrapToken();
    expect((await fs.readFile(path.join(f.root, 'multi-user-vault.json'), 'utf8'))).not.toContain(expiring.token);
    f.advance(TUNNEL_LINK_TTL_MS + 1);
    expect(await controller.exchangeBootstrapToken({ token: expiring.token, req: { method: 'POST', headers: {
      host: remote.Host, origin: remote.Origin, 'x-devryan-csrf': '1',
    } }, res: { setHeader: vi.fn() } })).toMatchObject({ ok: false, reason: 'expired' });
    f.advance(TUNNEL_SESSION_TTL_MS + 1);
    expect(controller.getTunnelSessionFromRequest(req)).toBeNull();
    await controller.clearActiveTunnel();
    expect(controller.getResumeProfile()).toBeNull();
    expect(controller.getTunnelSessionFromRequest(req)).toBeNull();
  });

  it('never issues owner links for managed accounts, including an On-mode outage', async () => {
    const f = await fixture('on');
    await expect(f.controller.issueBootstrapToken()).rejects.toMatchObject({ code: 'tunnel_owner_unavailable' });
    const connection = await createSupabaseConnection({ config: f.config, fetchImpl: () => { throw new Error('Offline'); } });
    disposers.push(() => connection.dispose());
    const controller = createTunnelAccessControl();
    await controller.initialize({ connection }); disposers.push(() => controller.dispose());
    await controller.setActiveTunnel({ publicUrl: `https://${remote.Host}`, mode: 'managed-remote' });
    expect(controller.canUseOwnerLogin()).toBe(false);
    await expect(controller.issueBootstrapToken()).rejects.toMatchObject({ code: 'tunnel_owner_unavailable' });
  });

  it('revokes owner sessions when switching from Off to managed account authentication', async () => {
    const f = await fixture('off');
    const link = await f.controller.issueBootstrapToken();
    const login = await f.exchange(link.token);
    const req = { headers: { host: remote.Host, cookie: login.headers['set-cookie'][0].split(';')[0] } };
    const connection = await createSupabaseConnection({ config: { ...f.config, enabled: true, url: 'https://supabase.invalid' },
      fetchImpl: async (url) => new Response(JSON.stringify(url.includes('/rpc/') ? '99999999999999' : [{ id: OWNER, role: 'admin', status: 'active' }])) });
    disposers.push(() => connection.dispose());
    const controller = createTunnelAccessControl();
    await controller.initialize({ connection }); disposers.push(() => controller.dispose());
    await controller.setActiveTunnel({ publicUrl: `https://${remote.Host}`, mode: 'managed-remote' });
    expect(connection.enabled).toBe(true);
    expect(controller.canUseOwnerLogin()).toBe(false);
    expect(controller.getTunnelSessionFromRequest(req)).toBeNull();
  });
});

describe('tunnel link boundary', () => {
  for (const mode of ['off', 'absent']) describe(mode, () => {
    it('GET previews do not consume a link; POST is same-origin and single-use', async () => {
      const f = await fixture(mode, true); const link = await f.issue();
      const landing = await request(f.server).get('/tunnel/connect').set(remote);
      expect(landing.status).toBe(200); expect(landing.text).not.toContain(link.token);
      expect(landing.text).toContain('owner link');
      expect(landing.headers['referrer-policy']).toBe('no-referrer');
      expect(landing.headers['content-security-policy']).toContain("frame-ancestors 'none'");
      expect(landing.headers['x-frame-options']).toBe('SAMEORIGIN');
      expect(f.controller.getBootstrapStatus().hasBootstrapToken).toBe(true);
      expect((await f.exchange(link.token, { ...remote, Origin: 'https://attacker.test' })).status).toBe(403);
      expect((await request(f.server).post('/tunnel/connect').set(remote).send({ token: link.token })).status).toBe(403);
      const result = await f.exchange(link.token); expect(result.status).toBe(200);
      expect(result.body.redirectUrl).toBe('/');
      expect((await f.exchange(link.token)).status).toBe(401);
      expect((await fs.readFile(path.join(f.root, 'multi-user-vault.json'), 'utf8'))).not.toContain(link.token);
    });
    it('rejects revoked, forged and missing sessions before host and private handlers', async () => {
      const f = await fixture(mode, true); const revokedCookie = await f.login();
      await f.controller.revokeTunnelArtifacts(); const cookie = await f.login();
      for (const route of ['/api/session', '/api/global/event', '/api/terminal/create', '/api/fs', '/api/git/status',
        '/api/preview/proxy/1234567890abcdef', '/api/desktop/browser-cdp', '/api/runtime-service/handshake',
        '/api/devryan/tunnel/status', '/api/system/supabase-connection', '/api/passkeys']) {
        for (const value of [revokedCookie, `oc_tunnel_session=${'A'.repeat(43)}`, '']) {
          const result = await request(f.server).get(route).set(remote).set('Cookie', value);
          expect([401, 403], `${mode}: ${route}, ${value === revokedCookie ? 'revoked' : 'invalid'} cookie`).toContain(result.status);
        }
        for (const headers of [{ ...remote, Host: 'localhost', 'X-Forwarded-Host': 'localhost' }, { ...remote, Origin: 'https://attacker.test' }]) {
          expect([401, 403]).toContain((await request(f.server).get(route).set(headers).set('Cookie', cookie)).status);
        }
      }
      expect(f.forbidden).not.toHaveBeenCalled();
      await f.controller.revokeTunnelArtifacts();
      expect((await request(f.server).get('/api/session').set(remote).set('Cookie', cookie)).status).toBe(401);
    });
    it('denies terminal, OpenCode stream and preview WebSocket upgrades without a valid owner session', async () => {
      const f = await fixture(mode, true); const revokedCookie = await f.login();
      await f.controller.revokeTunnelArtifacts();
      const cookie = await f.login();
      for (const pathname of ['/api/terminal/ws', '/api/global/event/ws', '/api/preview/proxy/1234567890abcdef']) {
        for (const headers of [{ ...remote, Cookie: revokedCookie }, { ...remote, Cookie: 'oc_tunnel_session=forged' }, remote,
          { ...remote, Host: 'localhost', 'X-Forwarded-Host': 'localhost', Cookie: cookie },
          { ...remote, Origin: 'https://attacker.test', Cookie: cookie }]) {
          const status = await new Promise((resolve, reject) => {
            const ws = new WebSocket(`ws://127.0.0.1:${f.server.address().port}${pathname}`, { headers });
            ws.on('unexpected-response', (_req, res) => { res.resume(); resolve(res.statusCode); ws.terminate(); });
            ws.on('open', () => { ws.terminate(); reject(new Error('Unauthorized upgrade succeeded')); });
            ws.on('error', () => {});
          });
          expect([401, 403]).toContain(status);
        }
      }
    });
    it('closes an admitted SSE connection immediately when its grant is revoked', async () => {
      const f = await fixture(mode, true); const cookie = await f.login();
      const session = f.controller.getTunnelSessionFromRequest({ headers: { host: remote.Host, cookie } });
      let closeResolve; const closed = new Promise((resolve) => { closeResolve = resolve; });
      await new Promise((resolve, reject) => {
        const stream = http.get({ hostname: '127.0.0.1', port: f.server.address().port, path: '/api/session/events', headers: { ...remote, Cookie: cookie } }, (response) => {
          expect(response.statusCode).toBe(200);
          response.once('data', resolve); response.once('close', closeResolve);
        });
        stream.on('error', reject);
      });
      await f.controller.revokeGrant(session.grantId); await closed;
      expect((await request(f.server).get('/api/session').set(remote).set('Cookie', cookie)).status).toBe(401);
    });
  });
  it('uses raw socket, Host, Origin and every provenance header, even without an active tunnel', async () => {
    const controller = createTunnelAccessControl();
    const local = { socket: { remoteAddress: '127.0.0.1' }, headers: { host: 'localhost:3000', origin: 'http://localhost:3000' } };
    expect(controller.classifyRequestScope(local)).toBe('local');
    for (const header of ['forwarded', 'x-forwarded-for', 'x-forwarded-host', 'x-forwarded-proto', 'x-forwarded-port', 'cf-ray', 'cf-connecting-ip', 'x-real-ip', 'true-client-ip', 'x-client-ip', 'fly-client-ip', 'x-cluster-client-ip', 'via']) {
      expect(controller.classifyRequestScope({ ...local, hostname: 'localhost', ip: '127.0.0.1', headers: { ...local.headers, [header]: '' } })).toBe('unknown-public');
    }
    expect(controller.classifyRequestScope({ ...local, headers: { host: 'evil.test' } })).toBe('unknown-public');
    expect(controller.classifyRequestScope({ ...local, socket: { remoteAddress: '192.168.0.5' } })).toBe('unknown-public');
  });
  it.each(['X-Real-IP', 'True-Client-IP', 'X-Client-IP', 'Fly-Client-IP', 'X-Cluster-Client-IP', 'Via'])('does not give a relayed request with only %s the access of a direct local one', async (header) => {
    const f = await fixture();
    // A reverse proxy that rewrites Host to its loopback upstream looks local but for this header.
    const local = { Host: `127.0.0.1:${f.server.address().port}` };
    expect((await request(f.server).get('/api/desktop/browser-cdp').set(local)).status).toBe(200);
    expect(f.forbidden).toHaveBeenCalledTimes(1);
    const relayed = await request(f.server).get('/api/desktop/browser-cdp').set(local).set(header, header === 'Via' ? '1.1 proxy.example.test' : '192.0.2.1');
    expect(relayed.status).toBe(403);
    expect(f.forbidden).toHaveBeenCalledTimes(1);
  });
  it('survives ordinary restart and connector recovery, but expires and revokes on Stop or hostname change', async () => {
    const f = await fixture(); const cookie = await f.login();
    const req = { headers: { host: remote.Host, origin: remote.Origin, cookie } };
    const original = f.controller.getTunnelSessionFromRequest(req);
    expect(original.expiresAt - original.createdAt).toBe(TUNNEL_SESSION_TTL_MS);
    await f.controller.dispose();
    const restartedConnection = await createSupabaseConnection({ config: f.config }); disposers.push(() => restartedConnection.dispose());
    const restarted = createTunnelAccessControl(); await restarted.initialize({ connection: restartedConnection }); disposers.push(() => restarted.dispose());
    await restarted.setActiveTunnel({ publicUrl: 'https://tunnel.example.test', mode: 'managed-remote' });
    expect(restarted.getTunnelSessionFromRequest(req)?.sessionId).toBe(original.sessionId);
    restarted.suspendActiveTunnel();
    await restarted.setActiveTunnel({ publicUrl: 'https://tunnel.example.test', mode: 'managed-remote' });
    expect(restarted.getTunnelSessionFromRequest(req)).not.toBeNull();
    const close = vi.fn(); restarted.registerConnection(restarted.principalFor(original), close);
    await restarted.setActiveTunnel({ publicUrl: 'https://changed.example.test', mode: 'managed-remote' });
    expect(close).toHaveBeenCalledOnce(); expect(restarted.getTunnelSessionFromRequest(req)).toBeNull();
    await restarted.clearActiveTunnel(); expect(restarted.listTunnelSessions()).toEqual([]);
  });
  it('requires finite links, limits exchanges independently of forged addresses, and expires sessions', async () => {
    const f = await fixture();
    await expect(f.controller.issueBootstrapToken({ ttlMs: null })).rejects.toMatchObject({ code: 'tunnel_link_expiry_invalid' });
    const link = await f.issue(); f.advance(TUNNEL_LINK_TTL_MS + 1);
    expect((await f.exchange(link.token)).status).toBe(401);
    const cookie = await f.login(); f.advance(TUNNEL_SESSION_TTL_MS + 1);
    expect((await request(f.server).get('/api/session').set(remote).set('Cookie', cookie)).status).toBe(401);
    for (let i = 0; i < 25; i += 1) {
      const response = await f.exchange('invalid', { ...remote, 'X-Forwarded-For': `192.0.2.${i}`, 'CF-Connecting-IP': `192.0.2.${i}` });
      if (i >= 20) expect(response.status).toBe(429);
    }
  });
  it('closes owner connections when the local owner signs out', async () => {
    const f = await fixture(); const cookie = await f.login();
    const principal = f.controller.principalFor(f.controller.getTunnelSessionFromRequest({ headers: { host: remote.Host, cookie } }));
    const closed = vi.fn(); f.controller.registerConnection(principal, closed);
    await f.connection.logoutLocalOwner({ setHeader() {} });
    expect(closed).toHaveBeenCalledOnce();
    expect((await request(f.server).get('/api/session').set(remote).set('Cookie', cookie)).status).toBe(401);
  });
  it.each(['fresh', 'unknown', 'malformed'])('reaches normal managed sign-in with a %s tunnel cookie', async (cookieState) => {
    const f = await fixture('on');
    const cookie = cookieState === 'unknown' ? `oc_tunnel_session=${'A'.repeat(43)}` : cookieState === 'malformed' ? 'oc_tunnel_session=invalid' : '';
    const app = express();
    registerTunnelAccessBoundary(app, null, { controller: f.controller, connection: f.connection });
    const privateReached = vi.fn();
    registerPrivateCapabilityStandIn(app, { reached: privateReached });
    const authenticateAccount = vi.fn((req, res) => {
      expect(req.principal).toBeUndefined();
      res.status(401).json({ authenticated: false, mode: 'multi-user' });
    });
    app.get('/auth/session', authenticateAccount);
    const response = await request(await listenOnLoopback(http.createServer(app))).get('/auth/session').set(remote).set('Cookie', cookie);
    expect(response.status).toBe(401);
    expect(response.body).toEqual({ authenticated: false, mode: 'multi-user' });
    expect(authenticateAccount).toHaveBeenCalledOnce();
    expect(privateReached).not.toHaveBeenCalled();
    if (cookie) expect(response.headers['set-cookie'][0]).toContain('oc_tunnel_session=;');
    if (cookie) expect(response.headers['set-cookie'][0]).toContain('Max-Age=0');
  });

  it('admits managed members through the service gate without granting native authority', async () => {
    const f = await fixture('on');
    const app = express();
    registerTunnelAccessBoundary(app, null, { controller: f.controller, connection: f.connection });
    attachSupabaseConnectionBoundary(app, null, f.connection, { allowRemoteRequest: hasTunnelBoundaryAuthorization });
    const privateReached = vi.fn();
    registerPrivateCapabilityStandIn(app, { reached: privateReached });
    let sessionValid = true;
    const authenticateAccount = vi.fn((req, res, next) => {
      expect(req.principal).toBeUndefined();
      if (!sessionValid || !String(req.headers.cookie || '').includes('account=fixture')) return res.sendStatus(401);
      req.principal = { id: OTHER, scope: 'managed', role: 'member', policy: {} };
      return next();
    });
    app.use(authenticateAccount);
    const hostExecution = vi.fn();
    app.post('/api/session/messages', (_req, res) => { hostExecution(); res.json({ accepted: true }); });
    const server = await listenOnLoopback(http.createServer(app));
    const send = (cookie = 'account=fixture') => request(server).post('/api/session/messages')
      .set(remote).set('Cookie', cookie).set('X-DevRyan-CSRF', '1');
    expect((await send('')).status).toBe(401);
    expect((await send()).status).toBe(200);
    sessionValid = false;
    expect((await send()).status).toBe(401);
    const calls = authenticateAccount.mock.calls.length;
    for (const route of ['/api/desktop/browser-cdp', '/api/runtime-service/handshake', '/auth/runtime-service-bootstrap']) {
      expect((await request(server).get(route).set(remote).set('Cookie', 'account=fixture')).status).toBe(403);
    }
    expect(authenticateAccount).toHaveBeenCalledTimes(calls);
    expect(privateReached).not.toHaveBeenCalled();
    expect(hostExecution).toHaveBeenCalledOnce();
  });
  it('runs tunnel admission before the service upgrade gate and still requires account authentication', async () => {
    const f = await fixture('on');
    const app = express();
    const server = http.createServer(app);
    registerTunnelAccessBoundary(app, server, { controller: f.controller, connection: f.connection });
    attachSupabaseConnectionBoundary(app, server, f.connection, { allowRemoteRequest: hasTunnelBoundaryAuthorization });
    const privateReached = vi.fn();
    registerPrivateCapabilityStandIn(app, { server, reached: privateReached });
    const authenticateAccount = vi.fn((req, socket) => {
      if (socket.destroyed) return;
      expect(hasTunnelBoundaryAuthorization(req)).toBe(true);
      expect(req.principal).toBeUndefined();
      socket.end('HTTP/1.1 401 Account Session Required\r\nContent-Length: 0\r\n\r\n');
    });
    server.on('upgrade', authenticateAccount);
    await listenOnLoopback(server);
    for (const cookie of ['', 'oc_tunnel_session=expired']) {
      const status = await new Promise((resolve, reject) => {
        const ws = new WebSocket(`ws://127.0.0.1:${server.address().port}/api/global/event/ws`, { headers: { ...remote, Cookie: cookie } });
        ws.on('unexpected-response', (_req, res) => { res.resume(); resolve(res.statusCode); ws.terminate(); });
        ws.on('open', () => { ws.terminate(); reject(new Error('Unauthenticated upgrade succeeded')); });
        ws.on('error', () => {});
      });
      expect(status).toBe(401);
    }
    expect(authenticateAccount).toHaveBeenCalledTimes(2);
    expect(privateReached).not.toHaveBeenCalled();
  });

  it('never changes remote authentication policy during a cloud outage', async () => {
    const f = await fixture('on');
    const failed = await createSupabaseConnection({ config: f.config, fetchImpl: async () => { throw new Error('Offline fixture'); } });
    disposers.push(() => failed.dispose());
    expect(failed.enabled).toBe(false);
    expect(failed.authenticationMode).toBe('managed-accounts');
    expect(failed.status()).toMatchObject({ desiredEnabled: true, state: 'connection_failed' });
    const restarted = createTunnelAccessControl();
    await restarted.initialize({ connection: failed });
    disposers.push(() => restarted.dispose());
    const app = express(); registerTunnelAccessBoundary(app, null, { connection: failed, controller: restarted });
    const downstream = vi.fn(); app.use((_req, res) => { downstream(); res.sendStatus(200); });
    const server = await listenOnLoopback(http.createServer(app));
    for (const route of ['/auth/session', '/api/session', '/api/terminal/create']) {
      expect((await request(server).get(route).set(remote)).status).toBe(503);
    }
    expect(downstream).not.toHaveBeenCalled();
    expect(JSON.parse(await fs.readFile(path.join(f.root, 'supabase-connection.json'), 'utf8')).enabled).toBe(true);
    const restart = vi.fn();
    failed.configureDriver({ restart, prepare: vi.fn(), getBlockers: async () => [] });
    await failed.change(false);
    expect(failed.status()).toMatchObject({ desiredEnabled: false, restartRequired: true, state: 'disconnecting' });
    await failed.applyWhenIdle(); expect(restart).toHaveBeenCalledOnce();
  });
  it('revokes active grants and connections on an explicit ownership change', async () => {
    const f = await fixture('off'); const cookie = await f.login();
    const req = { headers: { host: remote.Host, cookie } };
    const close = vi.fn(); f.controller.registerConnection(f.controller.principalFor(f.controller.getTunnelSessionFromRequest(req)), close);
    await f.connection.rememberOwner({ id: OTHER, role: 'admin', scope: 'managed' }, { setHeader() {} });
    expect(close).toHaveBeenCalledOnce(); expect(f.controller.getTunnelSessionFromRequest(req)).toBeNull();
  });
  it('fails closed on damaged authorization state', async () => {
    const f = await fixture();
    const key = 'bot-tunnel-authorization-v1';
    const saved = f.connection.vault.get(key); saved.profile.id = 'damaged';
    await f.connection.vault.set(key, saved);
    const restarted = createTunnelAccessControl();
    await expect(restarted.initialize({ connection: f.connection })).rejects.toMatchObject({ code: 'tunnel_auth_corrupt' });
  });
  it('drops links and sessions saved by the retired Bot-only link mode', async () => {
    const f = await fixture(); const cookie = await f.login(); await f.controller.dispose();
    const key = 'bot-tunnel-authorization-v1';
    const saved = f.connection.vault.get(key);
    const legacy = { ...saved.sessions[0], sessionId: crypto.randomUUID(), access: 'bots', botIds: [OTHER] };
    await f.connection.vault.set(key, { ...saved, sessions: [...saved.sessions, legacy],
      links: [{ id: crypto.randomUUID(), tokenHash: 'a'.repeat(64), botIds: [OTHER], expiresAt: f.now() + 60_000, usedAt: null }] });
    const restarted = createTunnelAccessControl({ now: f.now });
    await restarted.initialize({ connection: f.connection }); disposers.push(() => restarted.dispose());
    await restarted.setActiveTunnel({ publicUrl: 'https://tunnel.example.test', mode: 'managed-remote' });
    expect(restarted.listTunnelSessions().map(session => session.access)).toEqual(['owner']);
    expect(restarted.getBootstrapStatus().hasBootstrapToken).toBe(false);
    expect(restarted.getTunnelSessionFromRequest({ headers: { host: remote.Host, cookie } })?.access).toBe('owner');
    expect(restarted.principalFor(legacy)).toBeNull();
  });
  it('invalidates persisted grants when local UI authentication mode changes across a restart', async () => {
    const f = await fixture(); const cookie = await f.login(); await f.controller.dispose();
    const restarted = createTunnelAccessControl();
    await restarted.initialize({ connection: f.connection, passwordProtected: true });
    disposers.push(() => restarted.dispose());
    await restarted.setActiveTunnel({ publicUrl: 'https://tunnel.example.test', mode: 'managed-remote' });
    expect(restarted.getTunnelSessionFromRequest({ headers: { host: remote.Host, cookie } })).toBeNull();
  });
});
