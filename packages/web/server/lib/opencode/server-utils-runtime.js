import { registerOpenCodeProxy } from './proxy.js';
import { pathLooksUserConfigured, mergePathValues } from './path-utils.js';
import { resolveGen2OpenCodeClient } from './opencode-client-seam.js';

export const createServerUtilsRuntime = (dependencies) => {
  const {
    fs,
    os,
    homeDirectory = os.homedir(),
    path,
    process,
    openCodeReadyGraceMs,
    longRequestTimeoutMs,
    getRuntime,
    getOpenCodeAuthHeaders,
    buildOpenCodeUrl,
    ensureOpenCodeApiPrefix,
    turnTimingRuntime,
    getUiNotificationClients,
    getOpenCodePort,
    setOpenCodePortState,
    syncToHmrState,
    markOpenCodeNotReady,
    setOpenCodeNotReadySince,
    clearLastOpenCodeError,
    getLoginShellPath,
  } = dependencies;

  const setOpenCodePort = (port) => {
    if (!Number.isFinite(port) || port <= 0) {
      return;
    }

    const numericPort = Math.trunc(port);
    const currentPort = getOpenCodePort();
    const portChanged = currentPort !== numericPort;

    if (portChanged || currentPort === null) {
      setOpenCodePortState(numericPort);
      syncToHmrState();
      console.log(`Detected OpenCode port: ${numericPort}`);

      if (portChanged) {
        markOpenCodeNotReady();
      }
      setOpenCodeNotReadySince(Date.now());
    }

    clearLastOpenCodeError();
  };

  const waitForOpenCodePort = async (timeoutMs = 15000) => {
    if (getOpenCodePort() !== null) {
      return getOpenCodePort();
    }

    const deadline = Date.now() + timeoutMs;
    while (Date.now() < deadline) {
      await new Promise((resolve) => setTimeout(resolve, 50));
      if (getOpenCodePort() !== null) {
        return getOpenCodePort();
      }
    }

    throw new Error('Timed out waiting for OpenCode port');
  };

  const buildAugmentedPath = () => {
    const currentPath = process.env.PATH || '';
    const loginShellPath = getLoginShellPath();
    const home = homeDirectory;
    const localBinPath = path.join(home, '.local', 'bin');
    const currentPathLooksUserConfigured = pathLooksUserConfigured(currentPath, home, path.delimiter);
    const primaryPath = currentPathLooksUserConfigured ? currentPath : loginShellPath;
    const fallbackPath = currentPathLooksUserConfigured ? loginShellPath : currentPath;

    return mergePathValues(mergePathValues(primaryPath, localBinPath, path.delimiter), fallbackPath, path.delimiter);
  };

  const buildManagedOpenCodePath = () => {
    const currentPath = process.env.PATH || '';
    const loginShellPath = getLoginShellPath();
    const localBinPath = path.join(homeDirectory, '.local', 'bin');

    return mergePathValues(mergePathValues(loginShellPath || '', localBinPath, path.delimiter), currentPath, path.delimiter);
  };

  const parseSseDataPayload = (block) => {
    if (!block || typeof block !== 'string') {
      return null;
    }
    const dataLines = block
      .split('\n')
      .filter((line) => line.startsWith('data:'))
      .map((line) => line.slice(5).replace(/^\s/, ''));

    if (dataLines.length === 0) {
      return null;
    }

    const payloadText = dataLines.join('\n').trim();
    if (!payloadText) {
      return null;
    }

    try {
      const parsed = JSON.parse(payloadText);
      if (
        parsed &&
        typeof parsed === 'object' &&
        typeof parsed.payload === 'object' &&
        parsed.payload !== null
      ) {
        return parsed.payload;
      }
      return parsed;
    } catch {
      return null;
    }
  };

  const fetchArraySnapshot = async (invalidMessage, readThroughClient, options = {}) => {
    if (!getOpenCodePort()) throw new Error('OpenCode port is not available');
    const client = resolveGen2OpenCodeClient(dependencies.openCodeClient);
    const payload = await readThroughClient(client, { directory: options.directory });
    if (!Array.isArray(payload)) throw new Error(`Invalid ${invalidMessage} payload from OpenCode`);
    return payload;
  };

  const fetchAgentsSnapshot = (options) => fetchArraySnapshot('agents snapshot',
    (client, query) => client.catalog.agents(query), options);
  const fetchProvidersSnapshot = (options) => fetchArraySnapshot('providers snapshot',
    (client, query) => client.catalog.providerList(query), options);

  const setupProxy = (app) => {
    registerOpenCodeProxy(app, {
      fs,
      os,
      path,
      OPEN_CODE_READY_GRACE_MS: openCodeReadyGraceMs,
      LONG_REQUEST_TIMEOUT_MS: longRequestTimeoutMs,
      getRuntime,
      openCodeClient: dependencies.openCodeClient,
      getOpenCodeRuntime: dependencies.getOpenCodeRuntime,
      getNativeRuntimeOwner: dependencies.getNativeRuntimeOwner,
      globalMessageStreamHub: dependencies.globalMessageStreamHub,
      resolveRequestDirectory: dependencies.resolveRequestDirectory,
      launchDirectory: dependencies.launchDirectory,
      assertOpenLocation: dependencies.assertOpenLocation,
      messageStreamEventFilter: dependencies.messageStreamEventFilter,
      getMessageStreamPrincipal: dependencies.getMessageStreamPrincipal,
      registerMessageStreamConnection: dependencies.registerMessageStreamConnection,
      getOpenCodeAuthHeaders,
      buildOpenCodeUrl,
      ensureOpenCodeApiPrefix,
      turnTimingRuntime,
      getUiNotificationClients,
      recordDiagnostic: dependencies.recordDiagnostic,
      sessionRevertCoordinator: dependencies.getSessionRevertCoordinator?.(),
      assertLegacyRevertAllowed: dependencies.getLegacyRevertGuard?.(),
    });
  };

  return {
    setOpenCodePort,
    waitForOpenCodePort,
    buildAugmentedPath,
    buildManagedOpenCodePath,
    parseSseDataPayload,
    fetchAgentsSnapshot,
    fetchProvidersSnapshot,
    setupProxy,
  };
};
