import React, { act } from 'react';
import { afterEach, expect, jest, mock, test } from 'bun:test';
import { create } from 'zustand';
import { withDom } from '@/test/mountedDom';

const shown: Array<{ title: string; id?: string; description?: string; duration?: number }> = [];
const dismissed: string[] = [];
mock.module('@/components/ui', () => ({ toast: {
  error: (title: string, options: { id?: string; description?: string; duration?: number }) => { shown.push({ title, ...options }); },
  dismiss: (id: string) => { dismissed.push(id); },
} }));
const connected = { isConnected: true, hasEverConnected: true, localServerStopped: false };
const useConfigStore = create(() => ({ ...connected }));
mock.module('@/stores/useConfigStore', () => ({ useConfigStore }));
const { I18nProvider } = await import('@/lib/i18n');
const { LocalServerStoppedNotice } = await import('./LocalServerStoppedNotice');

afterEach(() => { jest.useRealTimers(); shown.length = 0; dismissed.length = 0; useConfigStore.setState({ ...connected }); });

/** The notice mounted on a page of `origin`, in the desktop app whose own server is at 127.0.0.1:4100. */
const mounted = async (origin: string, run: (page: {
  disconnect: () => Promise<void>; reconnect: () => Promise<void>; seconds: (count: number) => Promise<void>;
  server: (answer: () => Promise<Response>) => void; asked: () => number; sleep: (ms: number) => void;
}) => Promise<void>) => withDom(async container => {
  Object.assign(window, { location: new URL(origin), __DEVRYAN_ELECTRON__: { runtime: 'electron' }, __DEVRYAN_LOCAL_ORIGIN__: 'http://127.0.0.1:4100' });
  const { createRoot } = await import('react-dom/client');
  const root = createRoot(container as unknown as Element), original = globalThis.fetch, clock = Date.now;
  let answer: () => Promise<Response> = async () => { throw new TypeError('Failed to fetch'); }, asked = 0;
  globalThis.fetch = (async () => { asked += 1; return answer(); }) as unknown as typeof fetch;
  try {
    await act(async () => { root.render(<I18nProvider><LocalServerStoppedNotice /></I18nProvider>); });
    jest.useFakeTimers();
    await run({
      disconnect: () => act(async () => { useConfigStore.setState({ isConnected: false }); }),
      reconnect: () => act(async () => { useConfigStore.setState({ isConnected: true }); }),
      seconds: async (count) => { for (let second = 0; second < count; second += 1) await act(async () => {
        jest.advanceTimersByTime(1_000); for (let turn = 0; turn < 10; turn += 1) await Promise.resolve(); }); },
      server: (next) => { answer = next; }, asked: () => asked,
      sleep: (ms) => { const awake = Date.now; Date.now = () => awake() + ms; },
    });
    jest.useRealTimers();
    await act(async () => { root.unmount(); });
  } finally { globalThis.fetch = original; Date.now = clock; }
});

test('the local server stopped: the user is told what happened and what to do, until the connection is back', async () => mounted('http://127.0.0.1:4100', async page => {
  await page.disconnect();
  await page.seconds(8);
  expect(shown).toEqual([]);
  await page.seconds(4);
  expect(shown).toEqual([{ title: 'DevRyan’s local server has stopped', id: 'devryan-local-server-stopped',
    description: 'Running work was interrupted. Quit and reopen DevRyan to continue.', duration: Infinity }]);
  expect(useConfigStore.getState().localServerStopped).toBe(true);
  await page.reconnect();
  expect(dismissed).toEqual(['devryan-local-server-stopped']);
  expect(useConfigStore.getState().localServerStopped).toBe(false);
}));

// The desktop app's window on another DevRyan: a tunnel, a phone's address of it, or a forwarded port of this Mac.
for (const origin of ['https://demo.trycloudflare.com', 'http://192.168.1.20:4100', 'http://127.0.0.1:52011'])
  test(`a client of ${origin} that lost its network is told nothing new`, async () => mounted(origin, async page => {
    await page.disconnect();
    await page.seconds(120);
    expect(shown).toEqual([]);
    expect(page.asked()).toBe(0);
  }));

test('a laptop that woke while the connection comes back is told nothing', async () => mounted('http://127.0.0.1:4100', async page => {
  await page.disconnect();
  await page.seconds(9);
  page.sleep(8 * 3_600_000);
  await page.seconds(6);
  page.server(async () => new Response('{}', { status: 503 }));
  await page.seconds(60);
  await page.reconnect();
  expect(shown).toEqual([]);
}));
