// The self-test of BH10's harness parts (fast, in this process, loopback only): the scripted stub
// (scripted-stub.mjs), the candidate's hub event stream (hub-events.mjs), the native stand-ins
// (stand-ins.mjs) and the comparer's rules `scripted` and D (compare.mjs). It imports nothing but
// those four modules, so the planted-fault test (scripted-plants.full.test.mjs) can run a copy of the
// five files alone. Each assertion message starts with the named check it proves.
import assert from 'node:assert/strict';
import { describe, test } from 'node:test';
import { compareRecordings } from './compare.mjs';
import { createEventLog, createEventReader } from './hub-events.mjs';
import { SCRIPTED_TRANSPORT_HEADERS, UNSCRIPTED_STATUS, canonicalOrder, scriptProblems, startScriptedStub } from './scripted-stub.mjs';
import { offPath, standIn } from './stand-ins.mjs';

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
