import request from '../../../test-supertest.js';
import { expect, test, vi } from 'vitest';
import vm from 'node:vm';
import http from 'node:http';
import { createRuntimeBundleRecoveryApplication } from './runtime-bundle-recovery.js';
import { startBehindEdge } from '../../edge/held.js';

// Every start goes through the server's own held devryan-edge, as the product's do.
const startHeld = (application, options) => startBehindEdge(application.startWebUiServer, { host: '127.0.0.1', ...options });
const fetchThroughEdge = (port, target) => new Promise((resolve, reject) => {
  http.get({ host: '127.0.0.1', port, path: target, agent: false }, (res) => {
    let body = '';
    res.setEncoding('utf8');
    res.on('data', (chunk) => { body += chunk; });
    res.on('end', () => resolve({ status: res.statusCode, body }));
  }).on('error', reject);
});

const binding = { descriptor: { bundleID: 'A', launch: { privatePath: '/must/not/expose' } },
  selection: { revision: 3, selectedBundleID: 'A', previousBundleID: 'B', reconciliationRequired: true } };

test('held recovery has an inspectable HTTP listener and no provider/session mutation surface', async () => {
  const application = createRuntimeBundleRecoveryApplication({ binding });
  const runtime = await startHeld(application, { port: 0, attachSignals: false });
  try {
    expect(runtime.isReady()).toBe(false); expect(runtime.getOpenCodePort()).toBeNull();
    // A held-bundle start through the edge: the public port answers, signed by the edge.
    const through = await fetchThroughEdge(runtime.getPort(), '/api/runtime/bundle');
    expect(through.status).toBe(200);
    expect(JSON.parse(through.body)).toMatchObject({ state: 'held', revision: 3 });
    expect((await fetchThroughEdge(runtime.getPort(), '/health')).status).toBe(503);
    expect((await request(runtime.expressApp).get('/')).text).toContain('Runtime recovery is required');
    expect((await request(runtime.expressApp).get('/')).headers).toMatchObject({ 'content-security-policy': "frame-ancestors 'self'", 'x-frame-options': 'SAMEORIGIN' });
    const inspected = await request(runtime.expressApp).get('/api/runtime/bundle');
    expect(inspected.status).toBe(200);
    expect(inspected.body).toMatchObject({ bundleID: 'A', previousBundleID: 'B', state: 'held', revision: 3 });
    expect(JSON.stringify(inspected.body)).not.toContain('/must/not/expose');
    expect((await request(runtime.expressApp).get('/health')).status).toBe(503);
    expect((await request(runtime.expressApp).post('/api/session').send({ title: 'forbidden' })).status).toBe(503);
    await expect(runtime.runtimeBundle.rollback({ expectedRevision: 3 })).rejects.toMatchObject({ code: 'bundle_rollback_reconciliation_required' });
  } finally { await runtime.stop(); }
});

test('recovery has nothing a request from another website could change', async () => {
  const runtime = await startHeld(createRuntimeBundleRecoveryApplication({ binding }), { port: 0, attachSignals: false });
  try {
    for (const method of ['post', 'put', 'patch', 'delete']) {
      for (const path of ['/', '/health', '/api/runtime/bundle', '/api/runtime/bundle/resume', '/api/session', '/auth/session']) {
        const answer = await request(runtime.expressApp)[method](path).set('Sec-Fetch-Site', 'cross-site').send({});
        expect([method, path, answer.status, answer.body.code]).toEqual([method, path, 503, 'bundle_rollback_reconciliation_required']);
      }
    }
  } finally { await runtime.stop(); }
});

test('held recovery does not reuse a requested remote bind or start a saved tunnel', async () => {
  const application = createRuntimeBundleRecoveryApplication({ binding });
  await expect(startHeld(application, { host: '0.0.0.0', port: 0, attachSignals: false })).rejects.toMatchObject({ code: 'bundle_recovery_loopback_required' });
});

test('recovery never listens without the edge', async () => {
  await expect(createRuntimeBundleRecoveryApplication({ binding }).startWebUiServer({ port: 0, attachSignals: false })).rejects.toMatchObject({ code: 'edge_required' });
});

test('pending B remains passive and only the owned local server handle can delegate Resume B',async()=>{
 const resume=vi.fn(async()=>({state:'restart_required',revision:3,restartRequired:true}));
 const application=createRuntimeBundleRecoveryApplication({binding:{...binding,controlRoot:'/owned/control',admission:'held',selection:{...binding.selection,revision:2,selectedBundleID:'B',previousBundleID:'A',reconciliationRequired:false},descriptor:{bundleID:'B'},rollbackRecovery:{reason:'bundle_rollback_pending',candidateBundleID:'B',targetBundleID:'A'}},resume});
 const runtime=await startHeld(application,{port:0,attachSignals:false});
 try{
  expect((await request(runtime.expressApp).get('/api/runtime/bundle')).body).toMatchObject({state:'held',reconciliationRequired:true});
  expect((await request(runtime.expressApp).post('/api/runtime/bundle/resume').send({expectedRevision:2})).status).toBe(503);
  expect(resume).not.toHaveBeenCalled();await expect(runtime.runtimeBundle.resume({expectedRevision:2})).resolves.toMatchObject({revision:3});
  expect(resume).toHaveBeenCalledExactlyOnceWith({controlRoot:'/owned/control',input:{expectedRevision:2}});
 }finally{await runtime.stop();}
});

test('the actual recovery page preserves finite Electron errors without exposing transport messages', async () => {
  const application = createRuntimeBundleRecoveryApplication({ binding: { ...binding, admission: 'held',
    rollbackRecovery: { candidateBundleID: 'A' } } });
  const runtime = await startHeld(application, { port: 0, attachSignals: false });
  try {
    const html = (await request(runtime.expressApp).get('/')).text;
    const script = html.match(/<script>([\s\S]*?)<\/script>/)[1];
    for (const [error, expected] of [
      [new Error("Error invoking remote method 'openchamber:invoke': Error: bundle_recovery_proof_required"), 'bundle_recovery_proof_required'],
      [Object.assign(new Error('fixture'), { code: 'bundle_selection_revision_conflict' }), 'bundle_selection_revision_conflict'],
      [new Error("Error invoking remote method 'foreign:invoke': Error: bundle_recovery_proof_required"), 'bundle_recovery_failed'],
      [new Error("Error invoking remote method 'openchamber:invoke': Error: bundle_recovery_proof_required\nprivate fixture"), 'bundle_recovery_failed'],
      [new Error('private fixture bundle_recovery_proof_required'), 'bundle_recovery_failed'],
    ]) {
      let click;
      const button = { hidden: true, disabled: false, addEventListener: (_event, action) => { click = action; } };
      const result = { textContent: '' };
      const invoke = vi.fn(async () => { throw error; });
      vm.runInNewContext(script, { window: { __TAURI__: { core: { invoke } } },
        document: { getElementById: id => id === 'resume' ? button : result } });
      expect(button.hidden).toBe(false); await click();
      expect(invoke).toHaveBeenCalledExactlyOnceWith('desktop_runtime_bundle_resume', { expectedRevision: 3 });
      expect(result.textContent).toBe(expected); expect(button.disabled).toBe(false);
    }
  } finally { await runtime.stop(); }
});

test('behind the edge, recovery listens on the private socket, reports the public port and refuses unsigned requests', async () => {
  const { createHmac } = await import('node:crypto');
  const fs = await import('node:fs');
  const net = await import('node:net');
  const os = await import('node:os');
  const path = await import('node:path');
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'dre-recovery-'));
  const key = Buffer.alloc(32, 7);
  const ready = vi.fn();
  const application = createRuntimeBundleRecoveryApplication({ binding });
  const runtime = await application.startWebUiServer({ attachSignals: false,
    edge: { dir, key, publicHost: '127.0.0.1', publicPort: 4321, listenHost: '127.0.0.1', ready } });
  const ask = head => new Promise((resolve, reject) => {
    const socket = net.createConnection(path.join(dir, 'c.sock'));
    let text = '';
    socket.on('data', chunk => { text += chunk; });
    socket.on('close', () => resolve(text));
    socket.on('error', reject);
    socket.end(head);
  });
  try {
    expect(ready).toHaveBeenCalledOnce();
    expect(runtime.getPort()).toBe(4321);
    const json = JSON.stringify({ peer: { address: '127.0.0.1', port: 5000, family: 'IPv4' }, local: { address: '127.0.0.1', port: 4321 },
      listen: { address: '127.0.0.1', port: 4321 }, tls: false, conn: 1, seq: 1 });
    const mac = createHmac('sha256', key).update(`devryan-edge-facts\n${json}\nGET /api/runtime/bundle`).digest('base64url');
    const signed = await ask(`GET /api/runtime/bundle HTTP/1.1\r\nHost: localhost:4321\r\nConnection: close\r\nX-DevRyan-Edge-Facts: 1.${Buffer.from(json).toString('base64url')}.${mac}\r\n\r\n`);
    expect(signed).toMatch(/^HTTP\/1\.1 200 OK\r\n/);
    expect(await ask('GET /api/runtime/bundle HTTP/1.1\r\nHost: localhost:4321\r\nConnection: close\r\n\r\n')).toMatch(/^HTTP\/1\.1 400 /);
  } finally {
    await runtime.stop();
    fs.rmSync(path.join(dir, 'c.sock'), { force: true });
  }
  try {
    await expect(createRuntimeBundleRecoveryApplication({ binding }).startWebUiServer({ attachSignals: false,
      edge: { dir, key, publicHost: '0.0.0.0', publicPort: 4321, listenHost: '0.0.0.0' } })).rejects.toMatchObject({ code: 'bundle_recovery_loopback_required' });
  } finally {
    fs.rmSync(path.join(dir, 'c.sock'), { force: true });
    fs.rmdirSync(dir);
  }
});
