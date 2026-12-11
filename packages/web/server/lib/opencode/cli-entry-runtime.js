import { readEdgeChild } from '../edge/child.js';
import { startBehindEdge } from '../edge/held.js';

export const runCliEntryIfMain = (dependencies) => {
  const {
    process,
    currentFilename,
    parseServeCliOptions,
    defaultPort,
    cloudflareProvider,
    managedLocalMode,
    setExitOnShutdown,
    startServer,
    readEdge = readEdgeChild,
    startHeld = startBehindEdge,
  } = dependencies;

  const isCliExecution = process.argv[1] === currentFilename;
  if (!isCliExecution) {
    return;
  }

  const cliOptions = parseServeCliOptions({
    argv: process.argv.slice(2),
    env: process.env,
    defaultPort,
    cloudflareProvider,
    managedLocalMode,
  });

  // This file is the process entrypoint even when an outer dev watcher owns
  // restarts. Once signal cleanup finishes, the child must exit so the watcher
  // can settle instead of retaining a detached, listener-less server process.
  setExitOnShutdown(true);
  // Started by `devryan-edge serve --spawn`: the edge's context, and the key and
  // UI password from descriptor 3 (never from the environment or argv).
  let edgeChild;
  try {
    edgeChild = readEdge({ env: process.env });
  } catch (error) {
    console.error(`Failed to start server: ${error?.code ?? 'edge_child_invalid'}`);
    process.exit(1);
    return;
  }
  // Otherwise the server starts its own held edge (the daemon `devryan serve`
  // spawns, `bun server/index.js`, the dev servers): it never listens on TCP.
  const options = {
    port: cliOptions.port,
    host: cliOptions.host,
    tryCfTunnel: cliOptions.tryCfTunnel,
    tunnelProvider: cliOptions.tunnelProvider,
    tunnelMode: cliOptions.tunnelMode,
    tunnelConfigPath: cliOptions.tunnelConfigPath,
    tunnelToken: cliOptions.tunnelToken,
    tunnelHostname: cliOptions.tunnelHostname,
    attachSignals: true,
    exitOnShutdown: true,
    uiPassword: edgeChild ? (edgeChild.uiPassword ?? undefined) : cliOptions.uiPassword,
    ...(edgeChild ? { edge: edgeChild.edge } : {}),
  };
  (edgeChild ? startServer(options) : startHeld(startServer, options)).catch((error) => {
    console.error('Failed to start server:', error);
    process.exit(1);
  });
};
