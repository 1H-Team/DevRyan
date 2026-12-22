import { describe, expect, test } from 'bun:test';
import { withoutLaunchSecrets } from './launch-secret-names.js';

const plain = { PATH: '/usr/bin', HTTPS_PROXY: 'http://user:made-up@127.0.0.1:9', ACME_SETTING: 'made-up' };
const secret = { DEVRYAN_UI_PASSWORD: 'made-up', ACME_TOKEN: 'made-up', TUNNEL_TOKEN: 'made-up', ACME_URL: 'https://user:made-up@127.0.0.1:9/' };

describe('withoutLaunchSecrets', () => {
  test('leaves out the secrets and the hand-over marker, except a name the program reads', () => {
    const env = { ...plain, ...secret, DEVRYAN_LAUNCH_SECRETS: 'ipc', UNSET: undefined };
    expect(withoutLaunchSecrets(env)).toEqual(plain);
    expect(withoutLaunchSecrets(env, ['TUNNEL_TOKEN'])).toEqual({ ...plain, TUNNEL_TOKEN: 'made-up' });
  });

  test('knows a tunnel credential by name and an authorization header by value', () => {
    expect(withoutLaunchSecrets({ ...plain, TUNNEL_CRED_CONTENTS: 'made-up', GIT_CONFIG_PARAMETERS: "'http.extraHeader=Authorization: Basic made-up'",
      GIT_CONFIG_COUNT: '2', GIT_CONFIG_KEY_0: 'http.https://example.invalid/.extraHeader', GIT_CONFIG_VALUE_0: 'AUTHORIZATION: bearer made-up',
      GIT_CONFIG_KEY_1: 'http.extraHeader', GIT_CONFIG_VALUE_1: 'X-Made-Up: 1' }))
      .toEqual({ ...plain, GIT_CONFIG_COUNT: '1', GIT_CONFIG_KEY_0: 'http.extraHeader', GIT_CONFIG_VALUE_0: 'X-Made-Up: 1' });
  });

  test('keeps the Git configuration pairs complete when one of them holds a password', () => {
    expect(withoutLaunchSecrets({
      GIT_CONFIG_COUNT: '3', GIT_CONFIG_KEY_0: 'url.https://user:made-up@127.0.0.1:9/.insteadOf', GIT_CONFIG_VALUE_0: 'https://example.invalid/',
      GIT_CONFIG_KEY_1: 'safe.directory', GIT_CONFIG_VALUE_1: '/made-up', GIT_CONFIG_KEY_2: 'core.quotePath', GIT_CONFIG_VALUE_2: 'false',
    })).toEqual({
      GIT_CONFIG_COUNT: '2', GIT_CONFIG_KEY_0: 'safe.directory', GIT_CONFIG_VALUE_0: '/made-up', GIT_CONFIG_KEY_1: 'core.quotePath', GIT_CONFIG_VALUE_1: 'false',
    });
  });
});
