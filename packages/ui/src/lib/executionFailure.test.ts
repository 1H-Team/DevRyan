import { describe, expect, test } from 'bun:test';
import { describeExecutionFailure, describeExecutionRecoveryFailure } from './executionFailure';
test('explains typed startup failures and preserves uncertainty about cleanup', () => {
  expect(describeExecutionFailure('local_execution_timeout')).toContain('startup deadline');
  expect(describeExecutionFailure('local_execution_timeout; execution did not start; cleanup unconfirmed')).toContain('Wait for recovery');
  expect(describeExecutionFailure('payload_too_large')).toContain('Reduce attached context');
  expect(describeExecutionFailure('provider error')).toBeUndefined();
});

// The code also means a failed read of the OpenCode session, with a healthy file-change service.
test('an unavailable mutation runtime names no part as the culprit, and says to retry and to restart DevRyan', () => {
  const text = describeExecutionFailure('Error: mutation_runtime_unavailable');
  expect(text).toContain('could not prepare this work\'s file changes');
  expect(text).not.toContain('service');
  expect(text).toContain('Retry');
  expect(text).toContain('restart DevRyan');
  expect(text).toContain('(mutation_runtime_unavailable)');
});

describe('characterization (CT1)', () => {
  test('describeExecutionRecoveryFailure answers only for its two fences and names its own code', () => {
    expect(describeExecutionRecoveryFailure('provider error')).toBeUndefined();
    expect(describeExecutionRecoveryFailure('native_slim_retry_primary_fenced')?.code).toBe('execution_recovery_unavailable');
  });

  test('the first code of the table wins when a value names two', () => {
    expect(describeExecutionFailure('local_execution_timeout and storage_unavailable')).toContain('(local_execution_timeout)');
  });

  test('a code matches only at word boundaries', () => {
    expect(describeExecutionFailure('xpayload_too_large')).toBeUndefined();
  });
});
