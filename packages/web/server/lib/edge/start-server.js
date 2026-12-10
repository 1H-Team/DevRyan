// The one way a script, a QA lane or a test starts the web server in its own
// process (packages/web/server/lib/edge/DOCUMENTATION.md). X4b puts the Rust
// edge in front of the server: every start then goes through here, so the
// edge, its key and the private sockets are set up in one place and no caller
// listens on TCP itself. `devryan serve` and Electron have their own start
// paths (packages/web/bin/cli.js, packages/electron/main.mjs) built on the
// same pieces.

const loadServerEntry = () => import('../../index.js');

/**
 * Imports the server entry (which selects the main or the runtime-bundle
 * recovery application) and starts it with `options`, as `startWebUiServer`
 * did when callers imported it directly. Returns the server handle.
 */
export const startServer = async (options = {}, { loadServer = loadServerEntry } = {}) => {
  const entry = await loadServer();
  return entry.startWebUiServer(options);
};

/**
 * Stops whatever a start that threw left behind (the entry's process-wide
 * graceful shutdown), for callers that never received a handle.
 */
export const stopServerAfterFailedStart = async (options = { exitProcess: false }, { loadServer = loadServerEntry } = {}) => {
  const entry = await loadServer();
  return entry.gracefulShutdown(options);
};
