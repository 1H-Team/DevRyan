import React, { act } from 'react';
import { expect, mock, test } from 'bun:test';
import { withDom } from '@/test/mountedDom';
import type { TerminalChunk } from '@/stores/useTerminalStore';

// What is on the screen: everything written since the last reset.
let screen = '';
const nothing = { dispose() {} };
class FakeTerminal {
  cols = 80; rows = 24; textarea = null;
  loadAddon() {}
  async open() {}
  write(data: string, done?: () => void) { screen += data; done?.(); }
  reset() { screen = ''; }
  focus() {} setVisible() {} setOption() {} scrollToBottom() {} dispose() {}
  onData() { return nothing; } onScroll() { return nothing; } onResize() { return nothing; } onSelectionChange() { return nothing; }
}
mock.module('@/lib/ghostty', () => ({
  Ghostty: { load: async () => ({}) }, Terminal: FakeTerminal, FitAddon: class { fit() {} dispose() {} },
}));
mock.module('@/lib/terminalTheme', () => ({ getGhosttyTerminalOptions: () => ({}) }));
mock.module('@/components/ui/OverlayScrollbar', () => ({ OverlayScrollbar: () => null }));
const translate = { t: (key: string) => key };
mock.module('@/lib/i18n', () => ({ useI18n: () => translate }));
const { TerminalViewport } = await import('./TerminalViewport');

const settle = () => act(async () => { await new Promise((resolve) => { setTimeout(resolve, 60); }); });

test('the output is drawn again after the layout, and with it the key, changed', async () => withDom(async (container) => {
  const originals = { ResizeObserver: globalThis.ResizeObserver };
  Reflect.set(globalThis, 'ResizeObserver', class { observe() {} disconnect() {} });
  Reflect.set(window, 'getComputedStyle', () => ({ overflowY: 'visible' }));
  const { createRoot } = await import('react-dom/client');
  const root = createRoot(container as unknown as Element);
  const chunks: TerminalChunk[] = [{ id: 1, data: 'one ' }, { id: 2, data: 'two' }];
  const theme = {} as React.ComponentProps<typeof TerminalViewport>['theme'];
  const onInput = () => {};
  const draw = (sessionKey: string) => act(async () => root.render(
    <TerminalViewport sessionKey={sessionKey} chunks={chunks} onInput={onInput} onResize={onInput} theme={theme} fontFamily="mono" fontSize={12} autoFocus={false} />,
  ));
  try {
    await draw('session::layout-0');
    await settle();
    expect(screen).toBe('one two');
    await draw('session::layout-1');
    await settle();
    expect(screen).toBe('one two');
  } finally {
    await act(async () => root.unmount());
    Reflect.set(globalThis, 'ResizeObserver', originals.ResizeObserver);
  }
}));
