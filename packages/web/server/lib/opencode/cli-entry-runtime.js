import { describeStartupCode } from '@devryan/shared-runtime/startup-diagnostics.js';
import { readEdgeChild } from '../edge/child.js';
import { startBehindEdge } from '../edge/held.js';
import { startUnderShell } from '../edge/shell-server.js';
import { reportStartFailure } from '../edge/start-report.js';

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
    startShell = startUnderShell,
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
    reportStartFailure(error);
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
  // With an app behind the edge (`--spawn --shell`) the application's callbacks go to it over the shell channel.
  const start = () => {
    if (!edgeChild) return startHeld(startServer, options);
    return edgeChild.shell ? startShell(startServer, options, edgeChild.shell) : startServer(options);
  };
  start().catch((error) => {
    reportStartFailure(error);
    console.error('Failed to start server:', describeStartupCode(error?.code) ?? error);
    process.exit(1);
  });
};
