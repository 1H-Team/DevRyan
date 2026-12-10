// Test-only: ledgers on the product's session mutation host, each with its
// own `devryan-ledger` process, closed together when a test ends. No test
// framework: the Bun fixture and the web server's Vitest suites share it.
import { createSessionMutationHost } from '../lib/session-mutation-host.js';

/** `{ create(options), close() }`: `create` starts a host (lazily, its process on the first call); `close` closes every host made since the last close. */
export function ledgerHosts() {
  const hosts = [];
  return {
    create(options) {
      const host = createSessionMutationHost(options);
      hosts.push(host);
      return host;
    },
    close: async () => { await Promise.all(hosts.splice(0).map((host) => host.close())); },
  };
}
