import { afterEach, beforeEach, expect, test } from 'bun:test';

import { connectTerminalStream, getTerminalCapabilities, resizeTerminal, sendTerminalInput, type TerminalStreamEvent } from './terminalApi';

const sleep = (ms: number) => new Promise<void>((resolve) => { setTimeout(resolve, ms); });
const originals = { WebSocket: globalThis.WebSocket, fetch: globalThis.fetch, window: Reflect.get(globalThis, 'window') as unknown };
const ws = { preferred: 'ws', transports: ['ws'], ws: { path: '/api/terminal/ws', v: 2 } };

/** The server's side of one connection. */
class FakeSocket {
  static readonly all: FakeSocket[] = [];
  static get last(): FakeSocket { return FakeSocket.all.at(-1)!; }
  readyState = 0;
  binaryType = '';
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: unknown }) => void) | null = null;
  onerror: (() => void) | null = null;
  onclose: (() => void) | null = null;
  readonly control: Array<Record<string, unknown>> = [];
  readonly text: string[] = [];
  readonly order: string[] = [];
  constructor() { FakeSocket.all.push(this); }
  send(data: string | Uint8Array): void {
    this.order.push(typeof data === 'string' ? data : new TextDecoder().decode(data.subarray(1)));
    if (typeof data === 'string') this.text.push(data);
    else this.control.push(JSON.parse(new TextDecoder().decode(data.subarray(1))) as Record<string, unknown>);
  }
  close(): void { this.readyState = 3; }
  async open(ok = {}): Promise<void> { this.readyState = 1; this.onopen?.(); await this.say({ t: 'ok', v: 2, ...ok }); }
  async say(...frames: Array<string | Record<string, unknown>>): Promise<void> {
    for (const frame of frames) {
      this.onmessage?.({ data: typeof frame === 'string' ? frame : Uint8Array.from([1, ...new TextEncoder().encode(JSON.stringify(frame))]) });
    }
    await sleep(5);
  }
  async drop(): Promise<void> { this.readyState = 3; this.onclose?.(); await sleep(300); }
  get binds() { return this.control.filter((frame) => frame.t === 'b'); }
}

const close: Array<() => void> = [];
const connect = (sessionId: string, resumeFrom?: number) => {
  const events: TerminalStreamEvent[] = [];
  const stop = connectTerminalStream(sessionId, (event) => events.push(event), undefined, { initialRetryDelay: 1, resumeFrom });
  close.push(stop);
  return { stop, events, text: () => events.map((event) => event.data ?? '').join(''), cursor: () => events.filter((event) => event.type === 'data').at(-1)?.cursor };
};

beforeEach(async () => {
  FakeSocket.all.length = 0;
  Reflect.deleteProperty(globalThis, '__devryanTerminalTransportState');
  Reflect.set(globalThis, 'WebSocket', FakeSocket);
  Reflect.set(globalThis, 'window', { location: { protocol: 'http:', host: 'terminal.test' } });
  globalThis.fetch = (async () => Response.json({ available: true, code: null, transports: { input: ws, stream: ws } })) as unknown as typeof fetch;
  // As a reopened page does: it creates no session.
  expect(await getTerminalCapabilities()).toEqual({ available: true, code: null });
});
afterEach(() => {
  for (const stop of close.splice(0)) stop();
  Reflect.deleteProperty(globalThis, '__devryanTerminalTransportState');
  globalThis.fetch = originals.fetch;
  Reflect.set(globalThis, 'WebSocket', originals.WebSocket);
  if (originals.window === undefined) Reflect.deleteProperty(globalThis, 'window'); else Reflect.set(globalThis, 'window', originals.window);
});

test('after a drop the client asks for what it missed and for nothing twice', async () => {
  const client = connect('one');
  await FakeSocket.last.open();
  expect(FakeSocket.last.binds).toEqual([{ t: 'b', s: 'one', v: 2, replay: true, r: 0 }]);
  // The first chunk still held is number 8.
  await FakeSocket.last.say({ t: 'bok', s: 'one', cols: 80, rows: 24, cut: true, from: 7 }, { t: 'replay-start', s: 'one' }, 'a', { t: 'replay-end', s: 'one' }, 'b');
  expect(client.events.find((event) => event.type === 'connected')).toMatchObject({ cols: 80, rows: 24 });
  expect(client.cursor()).toBe(9);
  await FakeSocket.last.drop();
  expect(FakeSocket.all).toHaveLength(2);
  await FakeSocket.last.open();
  expect(FakeSocket.last.binds).toEqual([{ t: 'b', s: 'one', v: 2, replay: true, r: 9 }]);
  await FakeSocket.last.say({ t: 'bok', s: 'one', cut: false, from: 9 }, 'c');
  expect(client.text()).toBe('abc');
  expect(client.cursor()).toBe(10);
});

test('input before the bind is answered does not bind, and so replay, a second time', async () => {
  connect('one');
  await FakeSocket.last.open();
  await sendTerminalInput('one', 'ls\r');
  expect(FakeSocket.last.binds).toHaveLength(1);
  expect(FakeSocket.last.text).toEqual(['ls\r']);
});

test('a tab shown again continues from its buffer, and late output of the other tab stays out of it', async () => {
  const one = connect('one');
  await FakeSocket.last.open();
  await FakeSocket.last.say({ t: 'bok', s: 'one', from: 0 }, 'a');
  const two = connect('two', 4);
  expect(FakeSocket.last.binds.at(-1)).toMatchObject({ s: 'two', r: 4 });
  await FakeSocket.last.say('late', { t: 'bok', s: 'two', from: 4 }, 'b');
  expect(two.text()).toBe('b');
  expect(two.cursor()).toBe(5);
  expect(one.text()).toBe('a');
});

test('with a server that does not number its output everything stays as it was', async () => {
  const client = connect('one');
  await FakeSocket.last.open();
  await FakeSocket.last.say({ t: 'bok', s: 'one', v: 2 }, 'a');
  expect(client.cursor()).toBeUndefined();
  await FakeSocket.last.drop();
  await FakeSocket.last.open();
  expect(FakeSocket.last.binds).toEqual([{ t: 'b', s: 'one', v: 2, replay: true }]);
});

test('a resize goes over the socket in order with input, and over HTTP where the socket cannot take it', async () => {
  const requests: string[] = [];
  globalThis.fetch = (async (input: RequestInfo | URL) => { requests.push(String(input)); return Response.json({ success: true }); }) as typeof fetch;
  connect('one');
  await FakeSocket.last.open({ resize: true });
  await FakeSocket.last.say({ t: 'bok', s: 'one', from: 0 });
  FakeSocket.last.order.length = 0;
  await Promise.all([sendTerminalInput('one', 'a'), resizeTerminal('one', 90, 20), sendTerminalInput('one', 'b')]);
  expect(FakeSocket.last.order).toEqual(['a', '{"t":"r","s":"one","v":2,"cols":90,"rows":20}', 'b']);
  expect(requests).toEqual([]);
  await resizeTerminal('another', 90, 20);
  expect(requests).toEqual(['/api/terminal/another/resize']);
  await FakeSocket.last.drop();
  await FakeSocket.last.open();
  await FakeSocket.last.say({ t: 'bok', s: 'one' });
  await resizeTerminal('one', 90, 20);
  expect(requests).toEqual(['/api/terminal/another/resize', '/api/terminal/one/resize']);
});
