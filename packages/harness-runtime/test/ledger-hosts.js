// Test-only: ledgers on the product's session mutation host, each with its
// own `devryan-ledger` process, closed together when a test ends. No test
// framework: the Bun fixture and the web server's Vitest suites share it.
import { createSessionMutationHost } from '../lib/session-mutation-host.js';
import { privateNativeLedgerOwner } from '../lib/session-mutation-native.js';

/** `{ create(options), close() }`: `create` starts a host (lazily, its process on the first call); `close` closes every host made since the last close (a process ends with its last share). */
export function ledgerHosts() {
  const hosts = [];
  return {
    // `host.ledgerOwner` is the host's process owner, which a change runtime
    // may share (test/change-runtimes.js), as the product's two hosts do.
    create(options) {
      const ledgerOwner = options?.ledgerOwner ?? privateNativeLedgerOwner();
      const host = createSessionMutationHost({ ...options, ledgerOwner });
      host.ledgerOwner = ledgerOwner;
      hosts.push(host);
      return host;
    },
    close: async () => { await Promise.all(hosts.splice(0).map((host) => host.close())); },
  };
}
