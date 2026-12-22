// The one way anything starts the web server in its own process
// (packages/web/server/lib/edge/DOCUMENTATION.md): Electron, `devryan serve
// --foreground`, the QA lanes and the native drivers. The server always
// listens behind its own held devryan-edge (./held.js): the edge, its key and
// the private socket are set up here and no caller listens on TCP itself.
// The daemon and `bun server/index.js` reach the same helper through the
// entry's command line (lib/opencode/cli-entry-runtime.js).
import { startBehindEdge } from './held.js';

const loadServerEntry = () => import('../../index.js');

/**
 * Imports the server entry (which selects the main or the runtime-bundle
 * recovery application) and starts it with `options` behind its own held
 * edge. Returns the server handle; its `stop` stops the edge too.
 */
export const startServer = async (options = {}, { loadServer = loadServerEntry, ...held } = {}) => {
  const entry = await loadServer();
  return startBehindEdge((startOptions) => entry.startWebUiServer(startOptions), options, held);
};

/**
 * Stops whatever a start that threw left behind (the entry's process-wide
 * graceful shutdown), for callers that never received a handle.
 */
export const stopServerAfterFailedStart = async (options = { exitProcess: false }, { loadServer = loadServerEntry } = {}) => {
  const entry = await loadServer();
  return entry.gracefulShutdown(options);
};
