import { afterEach, expect, test, vi } from 'vitest';
import { createNativeDocumentParser } from './native-document-parser.js';
import { startReadOnlySessionExecution } from '../../../../../harness-runtime/lib/session-execution.js';

vi.mock('../../../../../harness-runtime/lib/session-execution.js', () => ({ startReadOnlySessionExecution: vi.fn() }));
afterEach(() => vi.resetAllMocks());

test('document parsing preserves pre-launch refusal', async () => {
  const refusal = Object.assign(new Error('private storage refused'), { code: 'session_execution_view_unverified' });
  startReadOnlySessionExecution.mockRejectedValue(refusal);
  const onStarted = vi.fn(), onTermination = vi.fn();
  const parse = createNativeDocumentParser({ launcher: '/fixture/launcher', command: '/fixture/writer',
    storage: '/fixture/storage', onStarted, onTermination });
  await expect(parse({ bytes: Buffer.from('disposable document'), name: 'fixture.txt', type: 'text' },
    new AbortController().signal)).rejects.toBe(refusal);
  expect(startReadOnlySessionExecution).toHaveBeenCalledWith(expect.objectContaining({ socketDirectory: null }));
  expect(onStarted).not.toHaveBeenCalled(); expect(onTermination).not.toHaveBeenCalled();
});

