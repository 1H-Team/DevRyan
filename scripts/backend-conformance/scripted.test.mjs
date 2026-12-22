// The self-test of BH10's harness parts (fast, in this process, loopback only): the scripted stub
// (scripted-stub.mjs), the candidate's hub event stream (hub-events.mjs), the native stand-ins
// (stand-ins.mjs) and the comparer's rules `scripted` and D (compare.mjs), and BH16's group window
// (group-window.mjs: a group's own mounts, its reach probes, the slot of a group composed after the feature
// routes), pause step (pause.mjs), arm environment (arm-environment.mjs) and exchange reading (exchange-reading.mjs:
// who answered, the envelope of a public principal, the final handler's stack page), BH17's shared folder
// (shared.mjs) and rule shared (compare.mjs), and BH18's child view (child-view.mjs) and PATH shim (observe.mjs). It
// imports nothing but those eleven modules and Node built-ins, so the planted-fault test
// (scripted-plants.full.test.mjs) can run a copy of the twelve files alone.
// Each assertion message starts with the named check it proves.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, test } from 'node:test';
import { allOf, compareRecordings } from './compare.mjs';
import { SHELL_VARIABLES, alongsideOf, digestOf, environmentChange, realCwd, startOfTap, stdinKindOf } from './child-view.mjs';
import { createObservation } from './observe.mjs';
import { sharedDigest, sharedFolder, sharedRecord } from './shared.mjs';
import { firstOrder, probesOf, requestMethods, slottedEntries } from './group-window.mjs';
import { createEventLog, createEventReader } from './hub-events.mjs';
import { SCRIPTED_TRANSPORT_HEADERS, UNSCRIPTED_STATUS, canonicalOrder, scriptProblems, sequentialSchedule, startScriptedStub } from './scripted-stub.mjs';
import { offPath, standIn } from './stand-ins.mjs';
import { PAUSE_MAX_MS, pauseFor, pauseProblems } from './pause.mjs';
import { consoleToStderr, exemptRunSelectors } from './arm-environment.mjs';
import { ENVELOPE_FIELDS, STACK_MARK, envelopeProblems, envelopeSeen, exchangeKind, exchangeRegistration, inGroupPackage, packageOfFile, stackPage } from './exchange-reading.mjs';

const json = (value) => ({ status: 200, headers: [['Content-Type', 'application/json']], body: value });
const send = async (url, path, init = {}) => { const response = await fetch(`${url}${path}`, init); return { status: response.status, text: await response.text() }; };

describe('the scripted stub', () => {
  test('answers each step from its own entries, by method, path and query, as often as the script says', async () => {
    const stub = await startScriptedStub({ name: 'opencode', entries: [
      { step: 'a', method: 'GET', path: '/x', query: null, answer: json({ n: 1 }) },
      { step: 'a', method: 'GET', path: '/x', query: [['b', '2'], ['a', '1']], times: 2, answer: json({ n: 2 }) },
      { step: 'b', method: 'GET', path: '/x', query: null, answer: json({ n: 3 }) },
    ] });
    try {
      stub.setStep('a');
      assert.equal((await send(stub.url, '/x?other=1')).status, UNSCRIPTED_STATUS, 'stub-query: a query no entry names is unscripted');
      assert.equal((await send(stub.url, '/x')).text, '{"n":1}', 'scripted-answer: the first entry answers');
      assert.equal((await send(stub.url, '/x?a=1&b=2')).text, '{"n":2}', 'stub-query: the query matches as a multiset');
      assert.deepEqual(stub.unused('a').map((item) => item.left), [1], 'stub-unused: one use of the second entry is left');
      assert.equal((await send(stub.url, '/x?a=1&b=2')).text, '{"n":2}', 'stub-times: an entry answers as often as it says');
      const third = await send(stub.url, '/x?a=1&b=2');
      assert.equal(third.status, UNSCRIPTED_STATUS, 'stub-times: a use beyond times is unscripted');
      assert.equal((await send(stub.url, '/x?a=1')).status, UNSCRIPTED_STATUS, 'stub-query: another query is unscripted');
      const other = await send(stub.url, '/x');
      assert.equal(other.status, UNSCRIPTED_STATUS, 'stub-step: an entry of step a, used up, never answers twice');
      stub.setStep('b');
      assert.equal((await send(stub.url, '/x')).text, '{"n":3}', 'stub-step: step b has its own entries');
      const taken = stub.take();
      assert.deepEqual(taken.map((item) => [item.step, item.entry, item.unscripted]), [['a', null, true], ['a', 0, false], ['a', 1, false], ['a', 1, false], ['a', null, true], ['a', null, true], ['a', null, true], ['b', 2, false]], 'stub-unscripted: every request is recorded, an unscripted one as such');
      assert.deepEqual(stub.unused('a'), [], 'stub-unused: nothing left in step a');
      assert.deepEqual(stub.take(), [], 'scripted-take: a take returns only what is new');
    } finally { await stub.close(); }
  });

  test('an unscripted request is answered 599, never 204, and a script names its problems', async () => {
    const stub = await startScriptedStub({ name: 'native', entries: [] });
    try {
      stub.setStep('a');
      const answer = await send(stub.url, '/readPrimaryRecord', { method: 'POST', body: '[]' });
      assert.equal(answer.status, 599, 'stub-unscripted: answered 599');
      assert.match(answer.text, /no script entry/, 'stub-unscripted: a harness text says why');
      assert.equal(stub.take()[0].unscripted, true, 'stub-unscripted: recorded as unscripted');
    } finally { await stub.close(); }
    const steps = [{ id: 'a', kind: 'exchange', request: { edge: false } }, { id: 'c', kind: 'concurrent' }];
    const problems = scriptProblems({ opencode: [{ step: 'zz', method: 'GET', path: 'x', query: 'q', answer: { status: 599 } }] }, steps);
    for (const pattern of [/names no step/, /path starts/, /query is null/, /answer.status/, /concurrent step/]) assert.ok(problems.some((line) => pattern.test(line)), `script-problems: ${pattern}`);
  });

  test('a query value may be a function of the arm\'s roots: each arm matches its own (BH16)', async () => {
    const stub = await startScriptedStub({ name: 'opencode', roots: { home: '/h/arm' }, entries: [
      { step: 'a', method: 'GET', path: '/api/session', query: [['limit', '200'], ['directory', (roots) => `${roots.home}/ws`]], answer: json({ n: 1 }) },
    ] });
    try {
      stub.setStep('a');
      assert.equal((await send(stub.url, '/api/session?limit=200&directory=%2Fother%2Fws')).status, UNSCRIPTED_STATUS, 'stub-query-by-arm: another arm\'s directory is unscripted');
      assert.equal((await send(stub.url, '/api/session?directory=%2Fh%2Farm%2Fws&limit=200')).text, '{"n":1}', 'stub-query-by-arm: the arm\'s own directory matches');
    } finally { await stub.close(); }
    const steps = [{ id: 'a', kind: 'exchange', request: { edge: false } }];
    assert.deepEqual(scriptProblems({ opencode: [{ step: 'a', method: 'GET', path: '/x', query: [['d', () => '/x']], answer: json({}) }] }, steps), [], 'stub-query-by-arm: a function value is a well-formed query');
    assert.ok(scriptProblems({ opencode: [{ step: 'a', method: 'GET', path: '/x', query: [['d', 7]], answer: json({}) }] }, steps).some((line) => /query is null/.test(line)), 'stub-query-by-arm: a value neither a text nor a function is refused');
  });

  test('rule scripted orders a declared phase by entry and content, and keeps arrival order elsewhere', () => {
    const r = (entry, phase, body = '') => ({ stub: 'opencode', entry, use: 0, phase, method: 'GET', path: `/${entry}`, query: null, headers: [], body });
    const order = canonicalOrder([r(0, null), r(3, 'p'), r(1, 'p'), r(2, 'p'), r(5, null), r(4, null)]).map((item) => item.entry);
    assert.deepEqual(order, [0, 1, 2, 3, 5, 4], 'scripted-order: a phase sorted, the rest as it arrived');
    assert.ok(!SCRIPTED_TRANSPORT_HEADERS.has('x-opencode-directory') && !SCRIPTED_TRANSPORT_HEADERS.has('authorization'), 'scripted-headers: the caller\'s headers are compared');
  });
});

describe('the candidate\'s hub events', () => {
  test('every publication reaches the reader, in order, with its exchange', async () => {
    const log = createEventLog();
    const reader = createEventReader();
    const chunks = [];
    const stream = { write: (text) => chunks.push(text), on: () => {} };
    log.publish(1, 'diagnostic', { stage: 'received' });
    log.publish(1, 'event', { type: 'a' });
    log.attach(stream);
    log.publish(2, 'event', { type: 'b' });
    log.publish(null, 'event', { type: 'c' });
    const text = chunks.join('');
    // Fed in awkward pieces: an item split across chunks is read once, whole.
    for (let index = 0; index < text.length; index += 7) reader.feed(text.slice(index, index + 7));
    const items = reader.take();
    assert.equal(items.length, 4, 'events(count): every publication is read');
    assert.deepEqual(items.map((item) => item.event.payload.type ?? item.event.payload.stage), ['received', 'a', 'b', 'c'], 'events-order: in publication order');
    assert.deepEqual(items.map((item) => item.seq), [1, 1, 2, null], 'events-seq: each with its exchange');
    assert.equal(log.countFor(1), 2, 'events-count: the writer counts per exchange');
    assert.equal(await reader.waitFor(1, 2, 1000), true, 'events-incomplete: two of exchange 1 were read');
    assert.equal(await reader.waitFor(2, 2, 50), false, 'events-incomplete: a count not reached is not reached');
    reader.feed('data: not json\n\n');
    assert.ok(reader.take()[0].malformed, 'events-malformed: a line outside the protocol is kept as malformed');
  });
});

describe('the native stand-ins', () => {
  test('ask the native stub for every answer, throw its refusals with their fields, and make off-path calls loud', async () => {
    const stub = await startScriptedStub({ name: 'native', entries: [
      { step: 's', method: 'POST', path: '/getRegisteredProjects', query: null, answer: json({ value: [{ path: '/p' }] }) },
      { step: 's', method: 'POST', path: '/verifyPlanSourceSettled', query: null, answer: { status: 503, headers: [], body: { error: { message: 'plan_source_unsettled', fields: { statusCode: 503, reason: 'waited_out' } } } } },
    ] });
    try {
      stub.setStep('s');
      assert.deepEqual(await standIn(stub.url, 'getRegisteredProjects')(), [{ path: '/p' }], 'stand-in-unscripted: the answer is the script\'s');
      await assert.rejects(standIn(stub.url, 'verifyPlanSourceSettled')({ sessionID: 'ses_x' }), (error) => error.message === 'plan_source_unsettled' && error.statusCode === 503 && error.reason === 'waited_out', 'stand-in-error: a refusal with its fields');
      assert.equal(offPath(stub.url, 'getManagedRuntime')(), undefined);
      for (let index = 0; index < 100 && stub.unused('s').length === 0 && stub.take.length === 0; index += 1) break;
      await new Promise((resolve) => { setTimeout(resolve, 100); });
      const taken = stub.take();
      assert.deepEqual(taken.map((item) => item.path), ['/getRegisteredProjects', '/verifyPlanSourceSettled', '/off-path/getManagedRuntime'], 'stand-in-unscripted: every call is a request to the stub (off-path-loud: an off-path call too)');
      assert.equal(Buffer.from(taken[1].body, 'base64').toString('utf8'), '[{"sessionID":"ses_x"}]', 'stand-in-arguments: the arguments go as JSON');
      assert.equal(taken[2].unscripted, true, 'off-path-loud: an off-path call is unscripted');
    } finally { await stub.close(); }
  });
});

// ------------------------------------------------------------------ the comparer's rules
const T = 1_800_000_000_000;
const values = (port, root) => [{ name: 'data-root', kind: 'path', value: root, forms: { given: root, canonical: root } }, { name: 'stub.opencode', kind: 'port', value: port }];
function recording(side, { scripted = [], events = [], port, root, t = T, candidateEvents }) {
  const response = { t0: t, t1: t + 10, status: 200, headers: [['Content-Type', 'application/json'], ['Content-Length', '2'], ['Date', new Date(t + 1).toUTCString()], ['Connection', 'close']], body: Buffer.from('{}').toString('base64'), complete: true, error: null,
    request: { method: 'GET', target: '/api/x', headers: [['Host', '127.0.0.1:1']], bytes: Buffer.from('GET /api/x HTTP/1.1\r\n\r\n').toString('base64') } };
  const record = { member: null, seq: 1, response, replaced: [], removed: [] };
  if (side === 'reference') {
    record.tap = { kind: 'group', request: { body: '', bodyComplete: true }, entry: { method: 'GET', url: '/api/x', rawHeaders: ['Host', '127.0.0.1:1'], principal: { id: 'local-admin' }, context: null },
      response: { status: 200, body: response.body, headers: [{ name: 'Content-Type', value: 'application/json', owner: { owner: 'group' }, group: { value: 'application/json' } }, { name: 'Content-Length', value: '2', owner: { owner: 'group' }, group: { value: '2' } }] },
      effects: [...events.map((event) => ({ kind: 'hub', ...event })), ...scripted.map((item) => ({ kind: 'fetch', method: item.method, url: `http://127.0.0.1:${port}${item.path}`, headers: [], body: [] }))] };
  } else record.effects = { seenBy: ['stubs', 'events'], events: candidateEvents === undefined ? events.map((event) => ({ kind: 'hub', seenBy: 'events', ...event })) : candidateEvents, outbound: [], children: [] };
  const tree = { entries: [], order: { '.': [] }, roots: { home: { entries: [], order: { '.': [] } } }, stable: true, openByArm: [], takenAt: { start: t, end: t + 1 } };
  return { scenario: 'g.s', steps: [{ id: 'one', kind: 'exchange', exchanges: [{ ...record, s1: tree, s2: tree }], scripted: scripted.map((item) => ({ ...item, headers: [...(item.headers ?? []), 'Host', `127.0.0.1:${port}`, 'User-Agent', side] })), problems: [] }],
    values: { scenario: [], arm: values(port, root) }, start: tree, exitTree: tree, observation: { scriptedTargets: [`127.0.0.1:${port}`] }, blobs: {} };
}
const request = (entry, path, body = '', headers = [], phase = null) => ({ kind: 'scripted', stub: 'opencode', step: 'one', entry, use: 0, phase, method: 'GET', path, query: null, headers, body: Buffer.from(body).toString('base64'), unscripted: false });
const DECLARATIONS = { effects: ['events'], diagnostics: { channel: 'diagnostic', durations: ['elapsedMs', 'waitMs', 'holdMs'], elapsed: 'elapsedMs', identifiers: ['requestId'] } };
const compare = (left, right) => {
  const result = compareRecordings({ reference: recording('reference', { ...left, port: 41000, root: '/r/data' }), other: recording('candidate', { ...right, port: 52000, root: '/c/data', t: T + 5000 }), mode: 'candidate', declarations: DECLARATIONS });
  const step = result.steps.get('one');
  return { differences: [...result.differences, ...step.differences], inconclusive: [...result.inconclusive, ...step.inconclusive] };
};
const components = (found) => found.differences.map((item) => item.component);
const UUID_A = '3f0e7b6a-1c2d-4e5f-8a9b-0c1d2e3f4a5b';
const UUID_B = '9a8b7c6d-5e4f-4a3b-9c2d-1e0f9a8b7c6d';
const diagnostic = (stage, elapsedMs, requestId) => ({ channel: 'diagnostic', payload: { type: 'lifecycle', event: 'session_plan_write', payload: { outcome: stage, requestId, elapsedMs } } });

describe('rule scripted', () => {
  const same = [request(0, '/a', '', ['X-OpenCode-Directory', '%2Fp']), request(1, '/b', '{"path":"/r/data/x"}')];
  test('equal requests are equal (the stub port, the transport headers and the data root apart)', () => {
    const found = compare({ scripted: same }, { scripted: [request(0, '/a', '', ['X-OpenCode-Directory', '%2Fp']), request(1, '/b', '{"path":"/c/data/x"}')] });
    assert.deepEqual(found.differences, [], 'scripted-equal: no difference');
    assert.ok(!components(found).includes('outbound(count)'), 'scripted-outbound: the tap\'s requests to the stub are not outbound calls');
  });
  test('a request missing, reordered, with another body or another caller header differs', () => {
    assert.ok(components(compare({ scripted: same }, { scripted: same.slice(0, 1) })).includes('scripted(count)'), 'scripted(count): a request missing');
    assert.ok(components(compare({ scripted: same }, { scripted: [same[1], same[0]] })).includes('scripted[0]'), 'scripted-order: two requests swapped');
    assert.ok(components(compare({ scripted: same }, { scripted: [same[0], request(1, '/b', '{"path":"/c/data/y"}')] })).includes('scripted[1]'), 'scripted[1]: another body');
    assert.ok(components(compare({ scripted: same }, { scripted: [request(0, '/a', '', ['X-OpenCode-Directory', '%2Fq']), same[1]] })).includes('scripted[0]'), 'scripted-headers: another caller header');
  });
  test('requests of one declared phase may arrive in any order', () => {
    const phased = [request(0, '/a', '', [], 'p'), request(1, '/b', '', [], 'p')];
    assert.deepEqual(compare({ scripted: phased }, { scripted: [phased[1], phased[0]] }).differences, [], 'scripted-order: a phase is a set');
  });
});

describe('hub events and rule D', () => {
  const events = [diagnostic('received', 0, UUID_A), diagnostic('saved', 7, UUID_A), { channel: 'event', payload: { event: { type: 'session.plan.updated' } } }];
  test('equal events are equal: durations in the window, identifiers paired by first appearance', () => {
    assert.deepEqual(compare({ events }, { events: [diagnostic('received', 1, UUID_B), diagnostic('saved', 9, UUID_B), events[2]] }).differences, [], 'diagnostic-equal: no difference');
  });
  test('an event dropped or swapped, a duration out of its window, an identifier reused or a decreasing time differs', () => {
    assert.ok(components(compare({ events }, { events: events.slice(0, 2) })).includes('events(count)'), 'events(count): an event dropped');
    assert.ok(components(compare({ events }, { events: [events[0], events[2], events[1]] })).includes('events[1]'), 'events[1]: two events swapped');
    assert.ok(components(compare({ events }, { events: [diagnostic('received', 1, UUID_B), diagnostic('saved', 50, UUID_B), events[2]] })).includes('events[1]'), 'diagnostic-window: 50 ms in a 10 ms exchange');
    assert.ok(components(compare({ events }, { events: [diagnostic('received', 1, UUID_B), diagnostic('saved', 9, UUID_A), events[2]] })).includes('events[1]'), 'diagnostic-identifier: another identifier in one exchange');
    assert.ok(components(compare({ events }, { events: [diagnostic('received', 5, UUID_B), diagnostic('saved', 2, UUID_B), events[2]] })).includes('events'), 'diagnostic-order: an elapsed time that decreases');
  });
  test('a candidate whose events are not observed is never taken as having none', () => {
    const found = compare({ events }, { events, candidateEvents: null });
    assert.ok(found.inconclusive.some((item) => item.component === 'events'), 'candidate-events-unobserved: inconclusive');
    assert.ok(!found.differences.some((item) => item.component.startsWith('events')), 'candidate-events-unobserved: not a difference either');
  });
});

// ------------------------------------------------------------------ BH16: the group window and the pause step
describe('the group window (group-window.mjs)', () => {
  test('the window opens at the group\'s first route or its own mount, whichever comes first', () => {
    assert.equal(firstOrder({ routes: [{ order: 9 }, { order: 7 }], mounts: [{ order: 5 }] }), 5, 'window-mounts: a group\'s own mount opens its window');
    assert.equal(firstOrder({ routes: [{ order: 9 }, { order: 7 }] }), 7, 'window-routes: without mounts, the first route');
    assert.equal(firstOrder({ routes: [{ order: 3 }], mounts: [{ order: 8 }] }), 3, 'window-routes: a route before the mount');
  });
  test('the probes are every path route by method (HEAD for GET) and every reach probe of the group; a regular expression route is probed only through them', () => {
    const concrete = (pattern, values) => pattern.replace(':id', values.id);
    const routes = [{ method: 'GET', path: '/m/:id' }, { method: 'POST', path: '/p' }, { method: 'GET', path: 'regex:^(?!\\/api).*$' }];
    const probes = probesOf({ reachProbes: ['/', '/deep/link'] }, routes, { id: 'x' }, concrete);
    assert.deepEqual(probes.map((item) => `${item.method} ${item.url}`), ['GET /m/x', 'HEAD /m/x', 'POST /p', 'GET /', 'HEAD /', 'GET /deep/link', 'HEAD /deep/link'], 'reach-probes: routes by method, then the group\'s probes, no regular expression route');
    assert.deepEqual(requestMethods('ALL'), ['GET', 'POST', 'PUT', 'DELETE', 'PATCH', 'OPTIONS'], 'reach-probes: ALL is every method');
    assert.deepEqual(probesOf({}, routes.slice(2), {}, concrete), [], 'reach-probes: a group of regular expression routes only, without probes, is probed nowhere');
  });
  test('a slotted group: its slot is the group step, the feature routes and the layers after them before it are not applicable, the rest keeps its class', () => {
    const item = (text, cls, step, reason) => ({ text, class: cls, step, reason });
    const entries = [
      item('edge.use(a)', 'composed', 'edge', 'the edge'),
      item('featureRoutes.register(app)', 'composed', 'group', 'the group'),
      item('preview.register(app)', 'not-applicable', null, 'registered after the group: its routes'),
      item('const x = 1', 'no-request', null, 'runs after the group is composed'),
      item('startupPipelineRuntime.run(app)', 'not-applicable', null, 'registered after the group: the pipeline'),
      item('server.listen()', 'no-request', null, 'runs after the group is composed'),
    ];
    const make = (cls, step, from, reason) => ({ ...from, class: cls, step, reason });
    const out = slottedEntries(entries, 'startupPipelineRuntime.run', { make, before: (what) => `before the group: ${what}` });
    assert.equal(out[1].reason, 'before the group: the feature routes', 'slot-feature-routes: the other groups\' slot is before this one');
    assert.equal(out[2].reason, 'before the group: its preview routes', 'slot-before: a layer registered after the feature routes is before the slotted group');
    assert.equal(out[3].reason, 'runs before the group is composed', 'slot-before: a statement between them runs before the group');
    assert.equal(out[5].reason, 'runs after the group is composed', 'slot-after: a statement after the slot keeps its reason');
    assert.deepEqual(out.map((entry) => [entry.class, entry.step]), [['composed', 'edge'], ['not-applicable', null], ['not-applicable', null], ['no-request', null], ['composed', 'group'], ['no-request', null]], 'slot-classes: the slot composed as the group, the feature routes not applicable');
    assert.throws(() => slottedEntries(entries, 'nowhere.run', { make, before: String }), /calls the slot nowhere\.run/, 'slot-missing: a slot no statement calls is an error');
  });
  test('a slot before the feature routes (BH18): the feature routes are not applicable after the group, and need a reason', () => {
    const item = (text, cls, step, reason) => ({ text, class: cls, step, reason });
    const make = (cls, step, from, reason) => ({ ...from, class: cls, step, reason });
    const entries = [
      item('edge.use(a)', 'composed', 'edge', 'the edge'),
      item('registerEvidenceRoutes(app, deps)', 'not-applicable', null, 'its own'),
      item('const y = 2', 'no-request', null, 'runs after the group is composed'),
      item('featureRoutes.register(app)', 'composed', 'group', 'the group'),
    ];
    const out = slottedEntries(entries, 'registerEvidenceRoutes', { make, before: String, after: 'after the group: the feature routes', slotReason: 'the group slot: its own registrar' });
    assert.deepEqual(out.map((entry) => [entry.class, entry.step, entry.reason]), [['composed', 'edge', 'the edge'], ['composed', 'group', 'the group slot: its own registrar'], ['no-request', null, 'runs after the group is composed'], ['not-applicable', null, 'after the group: the feature routes']], 'slot-after: the slot is the group, the feature routes after it not applicable with the reason given');
    assert.throws(() => slottedEntries(entries, 'registerEvidenceRoutes', { make, before: String }), /comes before the feature routes/, 'slot-after-reason: without a reason for what comes after, an error');
  });
});

// ------------------------------------------------------------------ BH18: a child seen from outside and from inside
describe('the child view (child-view.mjs) and the PATH shim (observe.mjs)', () => {
  test('what the tap writes of a child: its stdin\'s kind, its physical working directory, the children still running', () => {
    assert.deepEqual([undefined, 'pipe', ['pipe', 'ignore'], [{ type: 'pipe' }], 'overlapped'].map(stdinKindOf), ['pipe', 'pipe', 'pipe', 'pipe', 'pipe'], 'child-stdin: Node\'s pipes are pipes');
    assert.deepEqual(['ignore', ['ignore', 'pipe'], [{ type: 'ignore' }]].map(stdinKindOf), ['char', 'char', 'char'], 'child-stdin: ignore is /dev/null, a character device');
    assert.deepEqual(['inherit', [0], [{ type: 'fd', fd: 0 }]].map(stdinKindOf), ['inherited', 'inherited', 'inherited'], 'child-stdin: anything else is the spawning process\'s own');
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'devryan-child-view-self-test-'));
    try {
      fs.mkdirSync(path.join(dir, 'real'));
      fs.symlinkSync('real', path.join(dir, 'link'));
      assert.equal(realCwd(path.join(dir, 'link')), fs.realpathSync(path.join(dir, 'real')), 'child-cwd: the physical path of a link');
      assert.deepEqual([realCwd(null), realCwd(''), realCwd(path.join(dir, 'gone'))], [null, null, null], 'child-cwd: none given, or none there');
    } finally { fs.rmSync(dir, { recursive: true, force: true }); }
    const child = (finished) => ({ kind: 'child', finished });
    assert.equal(alongsideOf([child(true), { kind: 'fetch', finished: false }]), 0, 'child-alongside: finished children and other effects do not count');
    assert.equal(alongsideOf([child(false), child(true), child(false)]), 2, 'child-alongside: each child still running counts');
  });

  test('an environment change: what was set (as digests), what was unset, the shell\'s own variables apart', () => {
    const launch = { A: '1', B: '2', GONE: undefined };
    assert.deepEqual(environmentChange(launch, ['A=1', 'B=2']), { inherited: false, set: {}, unset: [] }, 'env-change: the same environment is no change');
    assert.deepEqual(environmentChange(launch, ['A=1', 'B=3', 'C=4']), { inherited: false, set: { B: digestOf('3'), C: digestOf('4') }, unset: [] }, 'env-change: a changed and a new variable are set, as digests');
    assert.deepEqual(environmentChange(launch, ['B=2']), { inherited: false, set: {}, unset: ['A'] }, 'env-change: a variable gone is unset');
    assert.deepEqual(environmentChange({ ...launch, PWD: '/x', OLDPWD: '/w' }, ['A=1', 'B=2', 'PWD=/y', 'SHLVL=2', '_=/usr/bin/env']), { inherited: false, set: {}, unset: [] }, `env-shell: PWD, OLDPWD, SHLVL and _ are the shell's (${SHELL_VARIABLES.join(', ')})`);
    assert.deepEqual(environmentChange(launch, ['A=x=y', 'B=2']).set, { A: digestOf('x=y') }, 'env-change: a value holding = is the rest of the pair');
    assert.equal(digestOf('3'), `sha256:${createHash('sha256').update('3').digest('hex').slice(0, 16)}`, 'env-change: a value\'s digest is the tap\'s (sha256:, 16 hex)');
  });

  test('what a tapped arm did while it started: its unattributed effects in their final state, every other mark kept', () => {
    const child = (args, finished) => ({ kind: 'child', file: 'git', args, finished });
    const records = [
      { type: 'tap', v: 1 },
      { type: 'registration', method: 'get' },
      { type: 'unattributed', id: 1, effect: child(['git', 'update-ref', '-d', 'a'], false) },
      { type: 'unattributed', id: 2, effect: child(['git', 'update-ref', '-d', 'b'], false) },
      { type: 'effect-update', list: 'unattributed', id: 1, effect: { ...child(['git', 'update-ref', '-d', 'a'], true), status: 0 } },
      { type: 'effect-update', list: 'late', seq: 4, id: 2, effect: child(['git', 'other'], true) },
      { type: 'unattributed', id: 3, effect: { kind: 'fetch', method: 'GET', url: 'http://127.0.0.1:1/x' } },
      { type: 'unattributed', id: 4, effect: { kind: 'hub', channel: 'c', payload: {} } },
    ];
    const { effects, marks } = startOfTap(records);
    assert.deepEqual(effects.children.map((item) => item.args.at(-1)), ['a', 'b'], 'start-children: each unattributed child, in the order they started');
    assert.deepEqual(effects.children.map((item) => item.finished), [true, false], 'start-update: an effect-update naming an unattributed effect is its final state, one naming another list is not');
    assert.equal(effects.children[0].status, 0, 'start-update: the final state\'s own fields');
    assert.deepEqual([effects.outbound.length, effects.events.length], [1, 1], 'start-lists: outbound calls and hub events in their own lists');
    assert.deepEqual(marks, [], 'start-marks: nothing else to say of these records');
    const marked = startOfTap([{ type: 'late', seq: 1, id: 9, effect: child(['x'], true) }, { type: 'problem', text: 'p' }, { type: 'blind', seq: 1, kind: 'k', site: 's' }, { type: 'unattributed', id: 5, effect: { kind: 'timer' } }]).marks;
    assert.equal(marked.length, 4, `start-marks: a late, problem or blind record, and an effect no rule compares, are never silent (${marked.join(' / ')})`);
  });

  test('the PATH shim records a child\'s name, arguments, physical working directory, stdin and environment change', async () => {
    const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'devryan-shim-self-test-')));
    try {
      const run = { makeDirectory: (relative) => { const dir = path.join(root, relative); fs.mkdirSync(dir, { recursive: true }); return dir; } };
      // The original PATH: one folder holding one program, so the shim links one name.
      const programs = run.makeDirectory('programs');
      fs.writeFileSync(path.join(programs, 'probe'), '#!/bin/sh\nexit 0\n', { mode: 0o755 });
      const observation = await createObservation({ run, label: 'arm', children: true, env: { PATH: programs } });
      try {
        const own = run.makeDirectory('own');
        const work = run.makeDirectory('work');
        fs.symlinkSync(work, path.join(root, 'alias'));
        const launchEnv = { PATH: programs, KEEP: 'k', DROP: 'd', ...observation.environment() };
        observation.setLaunch({ cwd: own, env: launchEnv });
        const start = (name, options) => new Promise((resolve, reject) => {
          const child = spawn('probe', [name, 'two words'], { env: launchEnv, ...options });
          child.on('error', reject);
          child.on('close', resolve);
          if (child.stdin) child.stdin.end();
        });
        // A logical working directory (PWD names the link, as a shell would) and /dev/null as stdin.
        const changed = { ...launchEnv, PWD: path.join(root, 'alias'), EXTRA: 'e' };
        delete changed.DROP;
        await start('one', { cwd: path.join(root, 'alias'), stdio: 'ignore', env: changed });
        // The candidate's own working directory, a pipe as stdin, its environment as it was.
        await start('other', { cwd: own, stdio: ['pipe', 'ignore', 'ignore'] });
        const seen = observation.collect().children;
        assert.equal(seen.length, 2, `shim-records: two children seen (${JSON.stringify(seen)})`);
        // By name, not by pid: process numbers start again from the bottom on a busy machine.
        const [first, second] = ['one', 'other'].map((name) => seen.find((child) => child.args[0] === name));
        assert.deepEqual([first?.file, first?.args, first?.seenBy], ['probe', ['one', 'two words'], 'path-shim'], 'shim-records: the name and the arguments');
        assert.deepEqual([second?.file, second?.args, second?.seenBy], ['probe', ['other', 'two words'], 'path-shim'], 'shim-records: the name and the arguments');
        assert.equal(first.cwd, work, 'shim-cwd: the physical working directory, not the link PWD names');
        assert.equal(second.cwd, null, 'shim-own-cwd: the candidate\'s own working directory is written as null');
        assert.deepEqual([first.stdinKind, second.stdinKind], ['char', 'pipe'], 'shim-stdin: /dev/null is a character device, Node\'s pipe a pipe');
        assert.deepEqual(first.env, { inherited: false, set: { EXTRA: digestOf('e') }, unset: ['DROP'] }, 'shim-env: the change from the launch environment, the shell\'s own variables apart');
        assert.deepEqual(second.env, { inherited: false, set: {}, unset: [] }, 'shim-env: an unchanged environment is no change');
        assert.deepEqual(first.sees, ['cwd', 'env', 'stdin'], 'shim-sees: what the comparer may hold the reference\'s child to');
      } finally { await observation.close(); }
    } finally { fs.rmSync(root, { recursive: true, force: true }); }
  });

  test('the PATH shim looks at stdin again before it calls it closed (BH18: macOS misreads an ended pipe now and then)', async () => {
    const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'devryan-shim-looks-self-test-')));
    try {
      const run = { makeDirectory: (relative) => { const dir = path.join(root, relative); fs.mkdirSync(dir, { recursive: true }); return dir; } };
      const programs = run.makeDirectory('programs');
      fs.writeFileSync(path.join(programs, 'probe'), '#!/bin/sh\nexit 0\n', { mode: 0o755 });
      const observation = await createObservation({ run, label: 'arm', children: true, env: { PATH: programs } });
      try {
        const launchEnv = { PATH: programs, ...observation.environment() };
        observation.setLaunch({ cwd: root, env: launchEnv });
        const start = (command, args, stdio) => new Promise((resolve, reject) => {
          const child = spawn(command, args, { env: launchEnv, cwd: root, stdio });
          child.on('error', reject);
          child.on('close', resolve);
          child.stdin?.end();
        });
        // A stdin that is truly closed (the shell closes descriptor 0 before it runs the program), and an ended pipe.
        await start('/bin/sh', ['-c', 'exec probe closed <&-'], ['ignore', 'ignore', 'ignore']);
        await start('probe', ['pipe'], ['pipe', 'ignore', 'ignore']);
        const log = launchEnv.DEVRYAN_HARNESS_SHIM_LOG;
        const records = fs.readdirSync(log).filter((name) => !name.endsWith('.env')).map((name) => fs.readFileSync(path.join(log, name), 'utf8').split('\0'));
        const looks = Object.fromEntries(records.map((fields) => [fields[3], { kind: fields[2], looks: Number(fields.at(-3)) }]));
        assert.deepEqual(looks.closed, { kind: 'closed', looks: 16 }, 'shim-stdin-looks: a closed stdin is closed only after sixteen looks found it so');
        assert.equal(looks.pipe?.kind, 'pipe', 'shim-stdin-looks: an ended pipe is a pipe');
        const seen = observation.collect().children;
        assert.deepEqual(seen.map((item) => [item.args, item.stdinKind]).sort(), [[['closed'], 'closed'], [['pipe'], 'pipe']], 'shim-stdin-looks: the count stays out of the child (its arguments end before it)');
      } finally { await observation.close(); }
    } finally { fs.rmSync(root, { recursive: true, force: true }); }
  });
});

describe('the pause step (pause.mjs)', () => {
  // Two tests, so each check runs whatever the other does: one real timer may fire a millisecond early by Date.now
  // on Linux, so a pause that trusts one timer can fail pause-waits as well as pause-clock (CI on 574fe95a).
  test('a pause waits again until a lagging clock says its time has passed', async () => {
    let clock = 0;
    const lagging = () => { clock += 10; return clock; };
    assert.ok(await pauseFor(30, lagging) >= 30, 'pause-clock: the clock decides, not one timer');
  });

  test('a pause waits at least its time by the clock, and its duration is checked', async () => {
    const real = Date.now();
    const waited = await pauseFor(40);
    assert.ok(waited >= 40 && Date.now() - real >= 40, `pause-waits: waited ${waited} ms of 40`);
    assert.deepEqual(pauseProblems('step 1 (p)', 5000), [], 'pause-problems: 5000 ms is a pause');
    for (const ms of [0, -1, 2.5, PAUSE_MAX_MS + 1, '5000', undefined]) assert.equal(pauseProblems('step 1 (p)', ms).length, 1, `pause-problems: ${String(ms)} is refused`);
    assert.deepEqual(pauseProblems('step 1 (p)', PAUSE_MAX_MS), [], 'pause-problems: the longest pause is a pause');
  });
});

describe('the arm environment (arm-environment.mjs)', () => {
  test('a location variable inside a run root of the scratch family is set aside; any other stays for the guard', () => {
    const isSelector = (name) => name.endsWith('_DIR');
    const scratch = '/t/family';
    const roots = ['/t/family/run-1/home', '/t/family/run-1/data'];
    const env = { DEVRYAN_DIST_DIR: '/t/family/run-1/home/dist', DEVRYAN_DATA_DIR: '/t/family/run-1/data', OTHER_DIR: '/t/family/run-1/home/../../run-2/x', REAL_DIR: '/Users/me/dist', BLANK_DIR: '  ', REL_DIR: 'dist', UP_DIR: `${'../'.repeat(40)}t/family/run-1/home/rel`, PLAIN: '/t/family/run-1/home/x', PADDED_DIR: '/t/family/run-1/home/no-dist  ' };
    const { env: kept, exempt } = exemptRunSelectors(env, { roots, scratch, isSelector });
    assert.equal(kept.REAL_DIR, env.REAL_DIR, 'arm-env-outside: a place outside the run roots is kept for the guard');
    assert.equal(kept.OTHER_DIR, env.OTHER_DIR, 'arm-env-escape: a path that leaves its root through .. is kept for the guard');
    assert.equal(kept.REL_DIR, 'dist', 'arm-env-relative: a relative value is kept for the guard');
    assert.equal(kept.UP_DIR, env.UP_DIR, 'arm-env-relative: a relative value that resolves into a root is kept for the guard');
    assert.equal(kept.BLANK_DIR, '  ', 'arm-env-relative: a blank value is kept for the guard');
    assert.equal(kept.PLAIN, env.PLAIN, 'arm-env-selector: a variable that selects nothing is never touched');
    assert.deepEqual(exempt, ['DEVRYAN_DIST_DIR', 'DEVRYAN_DATA_DIR', 'PADDED_DIR'], 'arm-env-exempt: only absolute places inside a run root are set aside');
    assert.deepEqual(exemptRunSelectors(env, { roots: ['/elsewhere/home'], scratch, isSelector }).exempt, [], 'arm-env-family: a root outside the scratch family exempts nothing');
    assert.deepEqual(exemptRunSelectors({ A_DIR: '/t/family/x' }, { roots: ['/t/family'], scratch, isSelector }).exempt, [], 'arm-env-family: the scratch family itself is not a run root');
    assert.deepEqual(exemptRunSelectors(env, { roots, scratch: null, isSelector }).exempt, [], 'arm-env-family: without a scratch family nothing is exempt');
  });
  test('the console\'s output goes to the writer, formatted, never to stdout', () => {
    const lines = [];
    const stdout = (...args) => { lines.push(`stdout ${args.join(' ')}`); };
    const target = { log: stdout, info: stdout, debug: stdout };
    consoleToStderr(target, (text) => lines.push(text));
    target.log('Serving static files from %s', '/d');
    target.info({ a: 1 });
    target.debug('x', 2);
    assert.deepEqual(lines, ['Serving static files from /d\n', '{ a: 1 }\n', 'x 2\n'], 'arm-console: log, info and debug go to the writer, one line each');
  });
});

describe('the exchange reading (exchange-reading.mjs)', () => {
  test('who answered: the tap\'s kind, a request the group passed on to the tail the tail\'s', () => {
    assert.equal(exchangeKind({ kind: 'group', tail: true }), 'tail', 'exchange-kind: entered, then passed on to the tail, is the tail\'s');
    assert.equal(exchangeKind({ kind: 'group', tail: false }), 'group', 'exchange-kind: entered and answered is the group\'s');
    assert.equal(exchangeKind({ kind: 'edge', tail: false }), 'edge', 'exchange-kind: the edge\'s stays the edge\'s');
    assert.equal(exchangeKind({ kind: 'tail', tail: true }), 'tail', 'exchange-kind: the tail\'s stays the tail\'s');
    assert.equal(exchangeKind(null), null, 'exchange-kind: no record, no kind');
  });
  test('a public principal\'s envelope: no principal, no authorisation to check, the peer as seen', () => {
    const expected = { principal: null, assignment: null, peer: { directLocal: false, tunnel: false }, authorizationActive: null };
    const entry = (context, principal = null) => ({ principal, originalUrl: '/sw.js', context: { assignment: null, peer: { directLocal: false, tunnel: false }, storePrincipalIsRequestPrincipal: true, ...context } });
    assert.deepEqual(envelopeProblems(1, expected, '/sw.js', entry({ authorizationActive: null })), [], 'envelope-public: a null authorisation is confirmed as null');
    assert.ok(envelopeProblems(1, expected, '/sw.js', entry({})).some((line) => /does not confirm the envelope's authorizationActive/.test(line)), 'envelope-public: a record without it confirms nothing');
    assert.ok(envelopeProblems(1, expected, '/sw.js', entry({ authorizationActive: 'no' })).some((line) => /does not confirm the envelope's authorizationActive/.test(line)), 'envelope-public: a value neither boolean nor null confirms nothing');
    assert.ok(envelopeProblems(1, expected, '/sw.js', entry({ authorizationActive: true })).some((line) => /saw authorizationActive true/.test(line)), 'envelope-public: a live authorisation is not the public envelope');
    assert.ok(envelopeProblems(1, { ...expected, authorizationActive: true }, '/sw.js', entry({ authorizationActive: null })).some((line) => /saw authorizationActive null/.test(line)), 'envelope-public: no authorisation is not a live one');
    assert.ok(envelopeProblems(1, expected, '/sw.js', entry({ authorizationActive: null }, { id: 'local-admin' })).some((line) => /saw principal/.test(line)), 'envelope-public: a principal is not the public envelope');
    assert.deepEqual(envelopeProblems(1, null, '/sw.js', entry({})), [], 'envelope-public: no envelope, nothing to confirm');
    assert.deepEqual(Object.keys(envelopeSeen(entry({ authorizationActive: null }))), ENVELOPE_FIELDS, 'envelope-public: every field is read');
  });
  test('the final handler\'s stack page: its frames replaced, anything else not a page', () => {
    const page = (message, frames) => `<!DOCTYPE html>\n<html lang="en">\n<head>\n<meta charset="utf-8">\n<title>Error</title>\n</head>\n<body>\n<pre>${message}${frames.map((frame) => `<br> &nbsp; &nbsp;at ${frame}`).join('')}</pre>\n</body>\n</html>\n`;
    const one = stackPage(Buffer.from(page('E: x', ['a (/r/a.js:1:2)', 'b (/r/b.js:3:4)'])));
    const two = stackPage(Buffer.from(page('E: x', ['native'])));
    assert.ok(one && two && one.equals(two), 'stack-page: two pages of one error line are the same page');
    assert.ok(one.toString('latin1').includes(`<pre>E: x${STACK_MARK}</pre>`), 'stack-page: the error line is kept and the frames are one mark');
    assert.equal(stackPage(Buffer.from(page('E: x', []))), null, 'stack-page: a page without frames is not a stack page');
    assert.equal(stackPage(Buffer.from('{"stack":"Error: x\\n    at a (/r/a.js:1:2)"}')), null, 'stack-page: a body that is not the page is not a stack page');
    assert.equal(stackPage(Buffer.from(`${page('E: x', ['a (/r/a.js:1:2)'])}tail`)), null, 'stack-page: the page must be the whole body');
    assert.equal(stackPage(null), null, 'stack-page: no body, no page');
  });
  test('a staged step in a scripted scenario: allowed only with a sequential schedule', () => {
    const member = (name) => ({ member: name, request: { method: 'GET', target: '/m', headers: [], body: null, edge: false } });
    const staged = (schedule, members = ['a', 'b']) => ({ kind: 'staged', id: 's', members: members.map(member), schedule });
    const sequential = [['send', 'a', 'all'], ['await', 'a'], ['send', 'b', 'all'], ['await', 'b']];
    assert.equal(sequentialSchedule(staged(sequential)), true, 'staged-sequential: each member sent after the one before was awaited');
    assert.equal(sequentialSchedule(staged([['send', 'a', 'all'], ['send', 'b', 'all'], ['await', 'a'], ['await', 'b']])), false, 'staged-sequential: two members in flight');
    assert.equal(sequentialSchedule(staged([['send', 'a', 'head'], ['await', 'a'], ['send', 'b', 'all'], ['await', 'b']])), false, 'staged-sequential: a member sent in parts');
    assert.equal(sequentialSchedule(staged([['send', 'a', 'all'], ['await', 'a'], ['send', 'b', 'all']])), false, 'staged-sequential: the last member never awaited');
    assert.equal(sequentialSchedule(staged([['send', 'a', 'all'], ['await', 'a']])), false, 'staged-sequential: a member never sent');
    assert.equal(sequentialSchedule({ kind: 'concurrent', id: 'c', members: [] }), false, 'staged-sequential: only a staged step');
    const script = (stepId) => ({ native: [{ step: stepId, method: 'POST', path: '/x', query: null, answer: { status: 200 } }] });
    assert.deepEqual(scriptProblems(script('s'), [staged(sequential)]), [], 'staged-sequential: a sequential staged step may be scripted');
    const overlapping = staged([['send', 'a', 'all'], ['send', 'b', 'all'], ['await', 'a'], ['await', 'b']]);
    assert.ok(scriptProblems(script('s'), [overlapping]).some((line) => /cannot use a staged step/.test(line)), 'staged-sequential: an overlapping staged step is refused');
    assert.ok(scriptProblems(script('s'), [overlapping]).some((line) => /is not an exchange the group answers/.test(line)), 'staged-sequential: its entries are refused');
  });
  test('the registration that took an exchange: the last group layer it was dispatched to', () => {
    const mount = { kind: 'use', path: '/' };
    const route = { kind: 'route', method: 'GET', path: '/manifest.webmanifest' };
    assert.equal(exchangeRegistration({ entry: { registration: mount }, layers: [mount, route] }), route, 'exchange-registration: the route the mount passed it to');
    assert.equal(exchangeRegistration({ entry: { registration: mount }, layers: [mount] }), mount, 'exchange-registration: the mount that answered');
    assert.equal(exchangeRegistration({ entry: { registration: route } }), route, 'exchange-registration: a record without layers reads its entry');
    assert.equal(exchangeRegistration({ kind: 'edge', entry: null, layers: [] }), null, 'exchange-registration: an exchange no group layer took');
  });
  test('group packages: a frame in a package the group mounts is the group\'s, any other package is not', () => {
    const send = '/r/node_modules/.bun/send@1.2.1/node_modules/send/index.js';
    assert.equal(packageOfFile(send), 'send', 'group-package: the last node_modules segment names the package');
    assert.equal(packageOfFile('/r/node_modules/@scope/pkg/lib/a.js'), '@scope/pkg', 'group-package: a scoped package keeps its scope');
    assert.equal(packageOfFile('C:\\r\\node_modules\\send\\index.js', '\\'), 'send', 'group-package: the separator is the platform\'s');
    assert.equal(packageOfFile('/r/packages/web/server/send/index.js'), null, 'group-package: a file outside node_modules is in no package');
    assert.equal(inGroupPackage(send, ['serve-static', 'send']), true, 'group-package: send is a group package');
    assert.equal(inGroupPackage('/r/node_modules/express/lib/response.js', ['serve-static', 'send']), false, 'group-package: express is not');
    assert.equal(inGroupPackage('/r/node_modules/sender/index.js', ['send']), false, 'group-package: a package is matched by its whole name');
    assert.equal(inGroupPackage(send, []), false, 'group-package: no group packages, nothing is the group\'s');
  });
});

// ------------------------------------------------------------------ BH17: the shared folder and rule shared
describe('the shared folder (shared.mjs) and rule shared (compare.mjs)', () => {
  // A run of this test's own: a folder in the OS temp dir, removed by its exact path.
  const withRun = (body) => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), 'devryan-shared-self-test-'));
    const run = {
      pathOf: (relative) => path.join(root, relative),
      makeDirectory: (relative) => { const dir = path.join(root, relative); fs.mkdirSync(dir, { recursive: true }); return dir; },
    };
    try { return body(run, root); } finally { fs.rmSync(root, { recursive: true, force: true }); }
  };
  test('built once per run and scenario, at one path for every arm; nothing for a scenario that shares nothing', () => withRun((run, root) => {
    let builds = 0;
    const scenario = { id: 'g.s', shared: (dir) => { builds += 1; fs.writeFileSync(path.join(dir, 'a.txt'), 'a'); } };
    const first = sharedFolder({ run, scenario });
    const second = sharedFolder({ run, scenario });
    assert.equal(builds, 1, 'shared-once: the folder is built once in a run');
    assert.equal(second.path, first.path, 'shared-once: every later arm gets the same path');
    assert.equal(second.digest, first.digest, 'shared-once: and the digest it was built with');
    assert.equal(first.path, path.join(root, 'shared', 'g.s'), 'shared-path: shared/<scenario id> in the run');
    let none;
    try { none = sharedFolder({ run, scenario: { id: 'g.t' } }); } catch (error) { none = error; }
    assert.equal(none, null, 'shared-none: a scenario without shared() has no shared folder');
  }));
  test('the digest changes with any entry\'s name, bytes, mode, link target or anything deeper, and only then', () => withRun((run, root) => {
    const dir = path.join(root, 'tree');
    fs.mkdirSync(path.join(dir, 'sub'), { recursive: true });
    fs.writeFileSync(path.join(dir, 'a.txt'), 'abc');
    fs.writeFileSync(path.join(dir, 'sub', 'b.txt'), 'xyz');
    fs.symlinkSync('a.txt', path.join(dir, 'link'));
    const base = sharedDigest(dir);
    assert.equal(sharedDigest(dir), base, 'shared-digest-stable: one tree, one digest');
    const changed = (label, change, undo) => { change(); const after = sharedDigest(dir); undo(); assert.notEqual(after, base, label); assert.equal(sharedDigest(dir), base, `${label.split(':')[0]}: undone, the digest is back`); };
    changed('shared-digest-bytes: one byte of a file, its size the same', () => fs.writeFileSync(path.join(dir, 'a.txt'), 'abd'), () => fs.writeFileSync(path.join(dir, 'a.txt'), 'abc'));
    changed('shared-digest-mode: a file\'s mode', () => fs.chmodSync(path.join(dir, 'a.txt'), 0o600), () => fs.chmodSync(path.join(dir, 'a.txt'), fs.statSync(path.join(dir, 'sub', 'b.txt')).mode & 0o7777));
    changed('shared-digest-names: a new empty file', () => fs.writeFileSync(path.join(dir, 'c.txt'), ''), () => fs.unlinkSync(path.join(dir, 'c.txt')));
    changed('shared-digest-deep: a file in a folder below', () => fs.writeFileSync(path.join(dir, 'sub', 'b.txt'), 'xyw'), () => fs.writeFileSync(path.join(dir, 'sub', 'b.txt'), 'xyz'));
    fs.writeFileSync(path.join(dir, 'locked'), 'x');
    fs.chmodSync(path.join(dir, 'locked'), 0o000);
    let locked;
    try { locked = sharedDigest(dir); } catch (error) { locked = error; }
    assert.equal(typeof locked, 'string', 'shared-digest-unreadable: a file the harness cannot read is digested by its error');
    assert.notEqual(locked, base, 'shared-digest-unreadable: and it is part of the tree');
    fs.unlinkSync(path.join(dir, 'locked'));
    changed('shared-digest-link: a link\'s target', () => { fs.unlinkSync(path.join(dir, 'link')); fs.symlinkSync('sub', path.join(dir, 'link')); }, () => { fs.unlinkSync(path.join(dir, 'link')); fs.symlinkSync('a.txt', path.join(dir, 'link')); });
  }));
  test('a recording keeps the digest it was built with and the digest at its end', () => withRun((run) => {
    const scenario = { id: 'g.s', shared: (dir) => { fs.writeFileSync(path.join(dir, 'a.txt'), 'a'); } };
    const shared = sharedFolder({ run, scenario });
    const unchanged = sharedRecord(shared);
    assert.deepEqual(unchanged, { path: shared.path, before: shared.digest, after: shared.digest }, 'shared-record: unchanged, after is before');
    fs.writeFileSync(path.join(shared.path, 'a.txt'), 'b');
    const changed = sharedRecord(shared);
    assert.notEqual(changed.after, changed.before, 'shared-record: a change shows at the end');
    assert.equal(sharedRecord(null), null, 'shared-record: no folder, no record');
  }));
  test('rule shared: the same path on both sides, unchanged by either, present on both or neither', () => {
    const compareShared = (left, right) => {
      const reference = recording('reference', { port: 41000, root: '/r/data' });
      const other = recording('candidate', { port: 52000, root: '/c/data', t: T + 5000 });
      if (left) reference.shared = left;
      if (right) other.shared = right;
      return allOf(compareRecordings({ reference, other, mode: 'candidate', declarations: DECLARATIONS }), 'differences').filter((item) => item.rule === 'shared');
    };
    const record = { path: '/run/shared/g.s', before: 'd1', after: 'd1' };
    assert.deepEqual(compareShared(null, null), [], 'shared-equal: no shared folder, nothing to compare');
    assert.deepEqual(compareShared(record, { ...record }), [], 'shared-equal: one path, unchanged on both sides');
    assert.ok(compareShared(record, { ...record, path: '/run/shared/g.t' }).some((item) => item.location === 'path'), 'shared-path: another path differs');
    assert.ok(compareShared(record, { ...record, after: 'd2' }).some((item) => item.location === 'other changed it'), 'shared-changed: a candidate that changed it differs');
    assert.ok(compareShared({ ...record, after: 'd2' }, record).some((item) => item.location === 'reference changed it'), 'shared-changed: a reference that changed it differs');
    assert.ok(compareShared(record, null).some((item) => item.location === 'presence'), 'shared-presence: a side without it differs');
    assert.ok(compareShared(null, record).some((item) => item.location === 'presence'), 'shared-presence: either side');
  });
});
