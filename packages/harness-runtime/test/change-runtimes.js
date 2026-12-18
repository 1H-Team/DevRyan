// Test-only: session change runtimes on the product's change service, each in
// its own `devryan-ledger` process (createNativeSessionChangeService on an
// owner of its own), closed together when a test ends. The change runtime
// runs only there since X2d-4; what it left on disk is read by Git plumbing
// (ledger-store-reader.js), never through the JavaScript runtime. No test
// framework: the Bun suites and the web server's suites share it.
//
// A runtime made again on the same storage after `restart` is a restart: the
// previous process is closed first, so its pending captures belong to a dead
// pid, as a previous server's did when the runtime ran in the server.
import path from 'node:path';
import { createNativeSessionChangeService } from '../lib/session-change-native.js';
import { privateNativeLedgerOwner } from '../lib/session-mutation-native.js';

/**
 * `{ create(options, { owner }), restart(runtime, options, { owner }), close() }`.
 * `create` takes the runtime's options (`directory`, the numeric options,
 * the callbacks) and starts its process lazily, at the first call. With
 * `owner` (a mutation host's `ledgerOwner`, test/ledger-hosts.js) it shares
 * that host's process, as the product's two hosts do; without one it has a
 * process of its own, whose mutation storage is `<directory>.ledger` beside
 * the change storage. `restart` closes `runtime` and creates another;
 * `close` closes every open runtime; `settle(runtime, cleanup)` is a
 * test's teardown.
 */
export function changeRuntimes() {
  const open = new Set();
  const create = (options, { owner: shared } = {}) => {
    const directory = path.resolve(options.directory);
    const owner = shared ?? privateNativeLedgerOwner(undefined, `${directory}.ledger`);
    const service = createNativeSessionChangeService({ ...options, directory }, { owner });
    const runtime = { ...service, owner, close: async () => { open.delete(runtime); await service.close(); } };
    open.add(runtime);
    return runtime;
  };
  const close = async () => { await Promise.all([...open].map((runtime) => runtime.close())); };
  return {
    create,
    restart: async (runtime, options, shared) => { await runtime?.close(); return create(options, shared); },
    close,
    /**
     * A test's teardown on every path: drains `runtime` unless it is already
     * closed (a test that failed between closing it and making another),
     * closes every open runtime, then runs `cleanup` (the scratch removal)
     * whatever failed before it.
     */
    settle: async (runtime, cleanup) => {
      try { if (runtime && open.has(runtime)) await runtime.drain(); } finally {
        try { await close(); } finally { await cleanup?.(); }
      }
    },
  };
}
