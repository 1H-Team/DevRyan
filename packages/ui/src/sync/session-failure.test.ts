import { describe, expect, test } from 'bun:test';
import { PROVIDER_AUTH_FAILURE_MESSAGE } from '@/lib/messages/providerAuthError';
import { PROVIDER_TOKEN_EXPIRED_MESSAGE } from '@/lib/messages/providerTokenExpired';
import { describeSessionFailure, sessionFailureRetryAt, type SessionFailure } from './session-failure';

// The exact session.error Meridian produced when the Claude transport could not sign in.
const meridianSignInFailure = {
  name: 'APIError',
  data: {
    message: "Claude OAuth token has expired and could not be refreshed automatically. Run 'claude login' in your terminal to re-authenticate.",
  },
};

describe('describeSessionFailure', () => {
  test('names an expired provider sign-in instead of the generic failure', () => {
    const described = describeSessionFailure(meridianSignInFailure);
    expect(described).toEqual({ code: 'provider_token_expired', message: PROVIDER_TOKEN_EXPIRED_MESSAGE });
    expect(described.message).not.toContain('claude login');
  });

  test('names other provider authentication failures', () => {
    expect(describeSessionFailure({ name: 'APIError', data: { message: '401 Unauthorized' } }))
      .toEqual({ code: 'provider_auth_failed', message: PROVIDER_AUTH_FAILURE_MESSAGE });
    expect(describeSessionFailure({ name: 'UnknownError', data: {
      message: 'bot_opencode_provider_authentication: Reconnect the selected host OpenAI account in Providers and Bot Settings.',
    } })).toEqual({ code: 'provider_auth_failed', message: PROVIDER_AUTH_FAILURE_MESSAGE });
  });

  test('explains the native credential fence without claiming tool failure', () => {
    const described = describeSessionFailure({ name: 'UnknownError', data: {
      message: 'DevRyan refused credential.provider: native_credential_changed',
    } });
    expect(described).toEqual({
      code: 'provider_credentials_changed',
      message: 'The provider account changed while this request was being prepared. Check the selected account in Providers, then retry.',
    });
    expect(describeSessionFailure({ code: described.code })).toEqual(described);
  });

  test('restores each classification from its persisted code alone', () => {
    for (const code of ['provider_token_expired', 'provider_auth_failed', 'provider_credentials_changed', 'provider_quota_exceeded', 'provider_free_limit',
      'provider_request_unsupported', 'provider_rate_limited', 'provider_transport_failed', 'session_timeout', 'session_cancelled',
      'execution_recovery_unavailable']) {
      expect(describeSessionFailure({ code }).code).toBe(code);
    }
  });

  test('identifies a recovery ownership fence without provider blame or raw exception details', () => {
    const described = describeSessionFailure({ name: 'UnknownError', data: {
      message: 'DevRyan refused retry: native_slim_retry_primary_fenced\nprivate stack with 403',
      statusCode: 403,
    } });
    expect(described).toEqual({
      code: 'execution_recovery_unavailable',
      message: 'Automatic recovery could not verify this task\'s execution. Review the task and its recovery options before continuing.',
    });
    expect(describeSessionFailure({ code: described.code })).toEqual(described);
    expect(describeSessionFailure({ code: 'native_slim_retry_primary_fenced' })).toEqual(described);
    expect(described.message).not.toContain('private stack');
    expect(describeSessionFailure({ message: 'native_slim_retry_primary_fenced_extra' }).code).toBe('session_failed');
  });

  test('uses bounded provider evidence and restores its classification', () => {
    const cases: Array<[NonNullable<SessionFailure['data']>, string]> = [
    [{ v2Type: 'provider.auth' }, 'provider_auth_failed'],
    [{ statusCode: 401 }, 'provider_auth_failed'],
    [{ providerCode: 'chatpass_v2_scope_not_authorized' }, 'provider_auth_failed'],
    [{ providerCode: 'subscription_sharing_invalid_user' }, 'provider_auth_failed'],
    [{ v2Type: 'provider.free-limit' }, 'provider_free_limit'],
    [{ v2Type: 'provider.free-limit', statusCode: 429 }, 'provider_free_limit'],
    [{ message: "Error from provider (Console): OpenCode's free tier can only be used from within OpenCode", statusCode: 403 }, 'provider_free_limit'],
    [{ v2Type: 'provider.quota' }, 'provider_quota_exceeded'],
    [{ providerCode: 'subscription_sharing_usage_limit_exceeded' }, 'provider_quota_exceeded'],
    [{ v2Type: 'provider.unsupported-operation' }, 'provider_request_unsupported'],
    [{ providerCode: 'subscription_sharing_unsupported_capability', providerParam: 'tools' }, 'provider_request_unsupported'],
    [{ providerCode: 'subscription_sharing_route_not_supported', statusCode: 403, v2Type: 'provider.auth', message: '403 Forbidden' }, 'provider_request_unsupported'],
    [{ providerCode: 'subscription_sharing_user_not_eligible', statusCode: 403, v2Type: 'provider.auth' }, 'provider_request_unsupported'],
    [{ v2Type: 'provider.transport' }, 'provider_transport_failed'],
    [{ v2Type: 'provider.timeout' }, 'provider_transport_failed'],
    [{ v2Type: 'provider.invalid-output', message: 'Failed to read openai/openai-responses stream' }, 'provider_transport_failed'],
    [{ message: 'chatgpt_siwc_stream_incomplete' }, 'provider_transport_failed'],
    [{ v2Type: 'provider.rate-limit' }, 'provider_rate_limited'],
    ];
    for (const [data, code] of cases) {
      const described = describeSessionFailure({ name: 'UnknownError', data });
      expect(described.code).toBe(code);
      expect(describeSessionFailure({ code })).toEqual(described);
    }
  });

  test('does not echo provider body details or blame transport for unrelated structured output', () => {
    expect(describeSessionFailure({ data: { providerCode: 'unsupported_parameter', providerParam: 'tools', message: 'private prompt fixture' } }).message)
      .not.toContain('private prompt fixture');
    expect(describeSessionFailure({ data: { v2Type: 'provider.invalid-output', message: 'Invalid structured output' } }).code).toBe('session_failed');
  });

  test('keeps timeout and unknown failures unchanged', () => {
    expect(describeSessionFailure({ name: 'UnknownError', data: { message: 'TimeoutError: The operation timed out.' } }).code)
      .toBe('session_timeout');
    expect(describeSessionFailure({ name: 'UnknownError', data: { message: 'Something else broke' } })).toEqual({
      code: 'session_failed',
      message: 'The request failed. Review the conversation and failed tools before continuing.',
    });
  });

  test('names output-limit failures and round-trips the code', () => {
    const described = describeSessionFailure({ name: 'MessageOutputLengthError', data: { message: 'boom', v2Type: 'output-limit' } });
    expect(described.code).toBe('output_limit');
    expect(describeSessionFailure({ code: 'output_limit' })).toEqual(described);
  });

  test('names a response that stayed empty and round-trips the code', () => {
    const described = describeSessionFailure({ name: 'UnknownError', data: { message: 'Response remained empty after two continuations', v2Type: 'empty-response' } });
    expect(described.code).toBe('empty_response');
    expect(describeSessionFailure({ code: 'empty_response' })).toEqual(described);
  });

  test('reports a provider reset time only for limited providers', () => {
    const at = 1_000_000;
    expect(sessionFailureRetryAt({ name: 'APIError', data: { v2Type: 'provider.rate-limit', retryAfterMs: 30_000 } }, at)).toBe(1_030_000);
    expect(sessionFailureRetryAt({ name: 'APIError', data: { v2Type: 'provider.quota', retryAfterMs: 0 } }, at)).toBe(at);
    expect(sessionFailureRetryAt({ name: 'APIError', data: { v2Type: 'provider.free-limit', retryAfterMs: 60_000 } }, at)).toBe(1_060_000);
    // A persisted absolute time wins; it survives storage that keeps only the code.
    expect(sessionFailureRetryAt({ code: 'provider_quota_exceeded', retryAt: 5_000_000 }, at)).toBe(5_000_000);
    expect(sessionFailureRetryAt({ name: 'APIError', data: { v2Type: 'provider.transport', retryAfterMs: 30_000 } }, at)).toBeUndefined();
    expect(sessionFailureRetryAt({ name: 'APIError', data: { v2Type: 'provider.rate-limit' } }, at)).toBeUndefined();
    for (const retryAfterMs of [Number.NaN, -1, Number.POSITIVE_INFINITY]) {
      expect(sessionFailureRetryAt({ name: 'APIError', data: { v2Type: 'provider.rate-limit', retryAfterMs } }, at)).toBeUndefined();
    }
    expect(sessionFailureRetryAt({ code: 'provider_rate_limited', retryAt: -5 }, at)).toBeUndefined();
  });
});

describe('describeSessionFailure characterization (CT1)', () => {
  test('a MessageAbortedError is a cancellation', () => {
    expect(describeSessionFailure({ name: 'MessageAbortedError', message: 'payload_too_large' }).code).toBe('session_cancelled');
  });

  test('a known execution code is described as a local execution failure', () => {
    const result = describeSessionFailure({ message: 'payload_too_large' });
    expect(result.code).toBe('local_execution_failed');
    expect(result.message).toBe('This request exceeds the execution input limit. Reduce attached context or start a new task. (payload_too_large)');
  });

  test('the free tier rejection matches whatever its case', () => {
    expect(describeSessionFailure({ message: 'The Free Tier Can Only Be Used from OpenCode' }).code).toBe('provider_free_limit');
  });

  test('a timeout named only by the error name is a session timeout', () => {
    expect(describeSessionFailure({ name: 'TimeoutError', message: 'request ended' }).code).toBe('session_timeout');
  });

  test('status 403 is an authentication failure', () => {
    expect(describeSessionFailure({ message: 'forbidden', data: { statusCode: 403 } }).code).toBe('provider_auth_failed');
  });

  test('a bare 401 without auth wording is no authentication failure', () => {
    expect(describeSessionFailure({ message: 'HTTP 401 returned' }).code).toBe('session_failed');
  });
});
