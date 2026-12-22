import { WebSocketServer } from 'ws';
import { execFileSync } from 'node:child_process';
import {
  TERMINAL_INPUT_WS_MAX_PAYLOAD_BYTES,
  TERMINAL_INPUT_WS_PATH,
  TERMINAL_OUTPUT_REPLAY_MAX_BYTES,
  appendTerminalOutputReplayChunk,
  createTerminalOutputReplayBuffer,
  createTerminalInputWsControlFrame,
  isRebindRateLimited,
  readTerminalOutputReplay,
  normalizeTerminalInputWsMessageToText,
  parseRequestPathname,
  pruneRebindTimestamps,
  readTerminalInputWsControlFrame,
} from './index.js';
import { managedProcessEnv } from '../managed-process-env.js';
import { createNativeEnvironmentIsolation } from './native-environment.js';
import { loadProjectPublicEnvironment } from './project-environment.js';
import { withoutLaunchSecrets } from '@devryan/shared-runtime/lib/launch-secret-names.js';

// Output a client may leave unread before it is dropped. A healthy browser stays far below it even in a flood; what
// it missed comes back with the replay when it connects again.
export const TERMINAL_CLIENT_MAX_UNREAD_BYTES = 8 * 1024 * 1024;
// Private close code. A client that never reads never sees it, so the connection is ended after the grace time.
export const TERMINAL_WS_CLOSE_SLOW_CLIENT = 4008;
const TERMINAL_WS_SLOW_CLIENT_GRACE_MS = 5000;
// Long enough for a program to see both sizes and not only the last, equal one.
const TERMINAL_REDRAW_MS = 150;

export const killTerminalProcess = (ptyProcess, mode = 'term', {
  platform = process.platform, ownPid = process.pid,
  readProcessTable = () => execFileSync('/bin/ps', ['-axo', 'pid=,ppid=,pgid=,lstart='], { encoding: 'utf8', timeout: 1000, maxBuffer: 4 * 1024 * 1024, env: withoutLaunchSecrets(process.env) }),
  signalProcess = (pid, signal) => process.kill(pid, signal),
  waitForEscalation = () => new Promise((resolve) => setTimeout(resolve, 500)),
} = {}) => {
  if (!ptyProcess) return Promise.resolve();
  let captured = [];
  const processRows = () => String(readProcessTable()).split('\n').flatMap((line) => {
    const match = /^\s*(\d+)\s+(\d+)\s+(\d+)(?:\s+(.+?))?\s*$/.exec(line);
    return match ? [{ pid: Number(match[1]), ppid: Number(match[2]), pgid: Number(match[3]), start: match[4]?.trim() }] : [];
  });
  const signal = mode === 'kill' ? 'SIGKILL' : 'SIGTERM';
  const pid = ptyProcess.pid;
  if (platform !== 'win32' && Number.isSafeInteger(pid) && pid > 1 && pid !== ownPid) {
    // Snapshot ancestry before the shell exits and reparents its jobs. Interactive
    // shells give foreground/background jobs their own groups, unlike the shell.
    let groups = [];
    let ownGroup;
    try {
      const rows = processRows();
      ownGroup = rows.find((row) => row.pid === ownPid)?.pgid;
      const children = new Map();
      for (const row of rows) {
        if (!children.has(row.ppid)) children.set(row.ppid, []);
        children.get(row.ppid).push(row.pid);
      }
      const owned = new Set([pid]);
      for (const parent of owned) for (const child of children.get(parent) ?? []) owned.add(child);
      captured = rows.filter((row) => owned.has(row.pid) && row.pid > 1 && row.pid !== ownPid && row.start);
      if (ownGroup && rows.some((row) => row.pid === pid)) {
        groups = [...new Set(rows.filter((row) => owned.has(row.pid)).map((row) => row.pgid))]
          .filter((group) => group > 1 && group !== pid && group !== ownGroup && owned.has(group)
            && rows.every((row) => row.pgid !== group || owned.has(row.pid))).reverse();
      }
    } catch { /* Keep the existing PTY/group fallback when ps is unavailable. */ }
    for (const group of groups) { try { signalProcess(-group, signal); } catch {} }
    if (pid !== ownGroup) { try { signalProcess(-pid, signal); } catch {} }
  }
  try { ptyProcess.kill(mode === 'kill' ? 'SIGKILL' : undefined); } catch {}
  if (!captured.length) return Promise.resolve();
  // Keep the original identities after the shell exits and jobs are reparented.
  // Never escalate by group: unrelated/new members may have joined it meanwhile.
  const killCaptured = () => {
    let current;
    try { current = new Map(processRows().map((row) => [row.pid, row])); } catch { return; }
    for (const original of captured.reverse()) {
      const row = current.get(original.pid);
      if (!row || row.start !== original.start || row.pgid !== original.pgid || row.pid === ownPid) continue;
      try { signalProcess(row.pid, 'SIGKILL'); } catch {}
    }
  };
  if (mode === 'kill') { killCaptured(); return Promise.resolve(); }
  return waitForEscalation().then(killCaptured);
};

export function createTerminalRuntime({
  app,
  server,
  express,
  fs,
  path,
  uiAuthController,
  buildAugmentedPath,
  searchPathFor,
  isExecutable,
  isRequestOriginAllowed,
  rejectWebSocketUpgrade,
  TERMINAL_INPUT_WS_HEARTBEAT_INTERVAL_MS,
  TERMINAL_INPUT_WS_REBIND_WINDOW_MS,
  TERMINAL_INPUT_WS_MAX_REBINDS_PER_WINDOW,
  multiUserRuntime,
  onTerminalSessionClosed,
  killPtyProcess = killTerminalProcess,
  isolateNativeEnvironment = createNativeEnvironmentIsolation,
  platform = process.platform,
}) {
  const capabilities = Object.freeze(platform === 'win32'
    ? { available: false, code: 'terminal_platform_unsupported' }
    : { available: true, code: null });
  // With the transports, so that a reopened page, which creates no session, also gets the socket and its replay.
  app.get('/api/terminal/capabilities', (_req, res) => res.json(
    capabilities.available ? { ...capabilities, transports: terminalTransportCapabilities } : capabilities,
  ));
  if (!capabilities.available) {
    // No pinned Windows PTY or qualified descendant ownership contract exists.
    // Refuse before loading a backend, resolving environment or touching files.
    app.use('/api/terminal', (_req, res) => res.status(503).json({
      ...capabilities, error: 'Persistent terminals are unavailable on this host.',
    }));
    const upgrade = (req, socket) => {
      if (parseRequestPathname(req.url) === TERMINAL_INPUT_WS_PATH) {
        rejectWebSocketUpgrade(socket, 503, 'Persistent terminals are unavailable');
      }
    };
    server.on('upgrade', upgrade);
    const terminateOwnerSessions = async () => 0;
    multiUserRuntime?.setTerminalOwnerTerminator?.(terminateOwnerSessions);
    return {
      getCapabilities: () => capabilities,
      shutdown: async () => { server.off('upgrade', upgrade); },
      terminateOwnerSessions,
      getSessionDescriptor: () => null,
      touchSession: () => null,
    };
  }
  let ptyProviderPromise = null;
  const getPtyProvider = async () => {
    if (ptyProviderPromise) {
      return ptyProviderPromise;
    }

    ptyProviderPromise = (async () => {
      const isBunRuntime = typeof globalThis.Bun !== 'undefined';

      if (isBunRuntime) {
        try {
          const bunPty = await import('bun-pty');
          console.log('Using bun-pty for terminal sessions');
          const isolated = isolateNativeEnvironment();
          return {
            spawn: isolated ? (...args) => isolated(() => bunPty.spawn(...args)) : bunPty.spawn,
            backend: 'bun-pty',
            // Without it the shell also gets every variable of the server's.
            exactEnvironment: Boolean(isolated),
          };
        } catch {
          console.warn('bun-pty unavailable, falling back to node-pty');
        }
      }

      try {
        const nodePty = await import('node-pty');
        console.log('Using node-pty for terminal sessions');
        return { spawn: nodePty.spawn, backend: 'node-pty', exactEnvironment: true };
      } catch (error) {
        console.error('Failed to load node-pty:', error && error.message ? error.message : error);
        if (isBunRuntime) {
          throw new Error('No PTY backend available. Install bun-pty or node-pty.');
        }
        throw new Error('node-pty is not available. Run: npm rebuild node-pty (or install Bun for bun-pty)');
      }
    })();

    return ptyProviderPromise;
  };

  const getTerminalShellCandidates = () => {
    if (process.platform === 'win32') {
      const windowsCandidates = [
        process.env.DEVRYAN_TERMINAL_SHELL,
        process.env.SHELL,
        process.env.ComSpec,
        path.join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'WindowsPowerShell', 'v1.0', 'powershell.exe'),
        'pwsh.exe',
        'powershell.exe',
        'cmd.exe',
      ].filter(Boolean);

      const resolved = [];
      const seen = new Set();
      for (const candidateRaw of windowsCandidates) {
        const candidate = String(candidateRaw).trim();
        if (!candidate) continue;

        const lookedUp = candidate.includes('\\') || candidate.includes('/')
          ? candidate
          : searchPathFor(candidate);
        const executable = lookedUp && isExecutable(lookedUp) ? lookedUp : (isExecutable(candidate) ? candidate : null);
        if (!executable || seen.has(executable)) continue;
        seen.add(executable);
        resolved.push(executable);
      }
      return resolved;
    }

    const unixCandidates = [
      process.env.DEVRYAN_TERMINAL_SHELL,
      process.env.SHELL,
      '/bin/zsh',
      '/bin/bash',
      '/bin/sh',
      'zsh',
      'bash',
      'sh',
    ].filter(Boolean);

    const resolved = [];
    const seen = new Set();
    for (const candidateRaw of unixCandidates) {
      const candidate = String(candidateRaw).trim();
      if (!candidate) continue;

      const lookedUp = candidate.includes('/') ? candidate : searchPathFor(candidate);
      const executable = lookedUp && isExecutable(lookedUp) ? lookedUp : (isExecutable(candidate) ? candidate : null);
      if (!executable || seen.has(executable)) continue;
      seen.add(executable);
      resolved.push(executable);
    }

    return resolved;
  };

  const utf8LocaleFallback = process.platform === 'darwin' ? 'en_US.UTF-8' : 'C.UTF-8';
  const lcCtypeFallback = process.platform === 'darwin' ? 'UTF-8' : 'C.UTF-8';

  const spawnTerminalPtyWithFallback = (pty, { cols, rows, cwd, env, principal }) => {
    if (principal?.scope === 'managed' && !pty.exactEnvironment) {
      throw new Error('Terminals for managed users are unavailable: this server cannot keep its own environment out of them.');
    }
    const shellCandidates = getTerminalShellCandidates();
    if (shellCandidates.length === 0) {
      throw new Error('No executable shell found for terminal session');
    }

    let lastError = null;
    for (const shell of shellCandidates) {
      try {
        const ptyOptions = {
          name: 'xterm-256color',
          cols: cols || 80,
          rows: rows || 24,
          cwd,
          env: {
            ...env,
            TERM: 'xterm-256color',
            COLORTERM: 'truecolor',
            LANG: env.LANG || process.env.LANG || utf8LocaleFallback,
            LC_CTYPE: env.LC_CTYPE || process.env.LC_CTYPE || lcCtypeFallback,
          },
        };

        if (process.platform === 'win32') {
          ptyOptions.useConpty = true;
        }

        if (shuttingDown) throw new Error('Terminal runtime is shutting down');
        const ptyProcess = pty.spawn(shell, [], ptyOptions);

        return { ptyProcess, shell };
      } catch (error) {
        lastError = error;
        console.warn(`Failed to spawn PTY using shell ${shell}:`, error && error.message ? error.message : error);
      }
    }

    const baseMessage = lastError && lastError.message ? lastError.message : 'PTY spawn failed';
    throw new Error(`Failed to spawn terminal PTY with available shells (${shellCandidates.join(', ')}): ${baseMessage}`);
  };

  const terminalSessions = new Map();
  // Programs that ended by themselves: only for their owner to read the end of, on the socket. Not live sessions.
  const exitedSessions = new Map();
  const pendingProcessCleanup = new Set();
  let shuttingDown = false;
  const terminalWsConnections = new Set();
  const MAX_TERMINAL_SESSIONS = 20;
  const TERMINAL_IDLE_TIMEOUT = 30 * 60 * 1000;
  const EXITED_SESSION_KEPT_MS = 30 * 60 * 1000;
  const MAX_EXITED_SESSIONS = 20;
  const terminalRuntimeName = typeof globalThis.Bun === 'undefined' ? 'node' : 'bun';
  const touchSession = (sessionId, ownerUserId) => {
    const normalizedSessionId = String(sessionId || '');
    const normalizedOwnerUserId = String(ownerUserId || '');
    if (!normalizedSessionId || !normalizedOwnerUserId) return false;

    const session = terminalSessions.get(normalizedSessionId);
    if (!session || session.ownerUserId !== normalizedOwnerUserId) return false;

    session.lastActivity = Date.now();
    return true;
  };
  const sanitizeTerminalEnv = (env, principal) => {
    const next = principal?.scope === 'managed'
      ? managedProcessEnv(env)
      : { ...env };
    delete next.BASH_XTRACEFD;
    delete next.BASH_ENV;
    delete next.ENV;
    return next;
  };
  const resolveTerminalEnv = async (cwd, principal) => {
    const baseEnvironment = sanitizeTerminalEnv(
      { ...process.env, PATH: buildAugmentedPath() },
      principal,
    );
    if (principal?.scope !== 'managed') return baseEnvironment;
    if (typeof multiUserRuntime?.resolveManagedProjectForDirectory !== 'function') return baseEnvironment;

    const project = await multiUserRuntime.resolveManagedProjectForDirectory(cwd);
    if (!project?.id) return baseEnvironment;

    const assignment = principal.assignments?.find((entry) => entry.projectId === project.id);
    if (principal.role !== 'admin' && !assignment) return baseEnvironment;

    const repositoryPath = assignment?.repositoryPath || project.repository_path;
    if (typeof repositoryPath !== 'string' || !repositoryPath.trim()) return baseEnvironment;

    const projectEnvironment = await loadProjectPublicEnvironment({
      repositoryPath,
      fileSystem: fs,
      pathApi: path,
    });
    return { ...baseEnvironment, ...projectEnvironment };
  };
  const terminalTransportCapabilities = {
    input: {
      preferred: 'ws',
      transports: ['http', 'ws'],
      ws: {
        path: TERMINAL_INPUT_WS_PATH,
        v: 2,
        enc: 'text+json-bin-control',
      },
    },
    stream: {
      preferred: 'ws',
      transports: ['sse', 'ws'],
      ws: {
        path: TERMINAL_INPUT_WS_PATH,
        v: 2,
        enc: 'text+json-bin-control',
      },
    },
  };

  const keepExitedSession = (sessionId, session, exit) => {
    const { ownerUserId, ptyBackend, outputReplayBuffer, cols, rows } = session;
    exitedSessions.set(sessionId, { ownerUserId, ptyBackend, outputReplayBuffer, cols, rows, exit, exitedAt: Date.now() });
    if (exitedSessions.size > MAX_EXITED_SESSIONS) exitedSessions.delete(exitedSessions.keys().next().value);
  };
  const forgetExitedSessions = (forget) => {
    for (const [sessionId, session] of exitedSessions) if (forget(session)) exitedSessions.delete(sessionId);
  };
  const isExitedTooLongAgo = (session) => Date.now() - session.exitedAt > EXITED_SESSION_KEPT_MS;

  const removeTerminalSession = (sessionId, reason) => {
    const session = terminalSessions.get(sessionId);
    if (!session) return false;
    terminalSessions.delete(sessionId);
    try {
      onTerminalSessionClosed?.({
        sessionId,
        cwd: session.cwd,
        ownerUserId: session.ownerUserId,
        reason,
      });
    } catch (error) {
      console.warn('[terminal] Failed to notify session cleanup:', error?.message || error);
    }
    return true;
  };

  const terminateTerminalSession = (sessionId, reason, mode = 'term') => {
    const session = terminalSessions.get(sessionId);
    if (!session) return false;

    // Remove the authoritative session record before signalling the PTY. Some
    // PTY implementations emit `onExit` synchronously from `kill()`, and that
    // callback must not replace the more specific close reason.
    removeTerminalSession(sessionId, reason);
    const processCleanup = Promise.resolve(killPtyProcess(session.ptyProcess, mode));
    const tracked = processCleanup.finally(() => pendingProcessCleanup.delete(tracked));
    pendingProcessCleanup.add(tracked);
    return tracked;
  };

  const sendTerminalInputWsControl = (socket, payload) => {
    if (!socket || socket.readyState !== 1) {
      return;
    }

    try {
      socket.send(createTerminalInputWsControlFrame(payload), { binary: true });
    } catch {
    }
  };

  /** Never waits for a client: one that stopped reading is let go, so neither the PTY nor other clients notice it. */
  const dropSlowTerminalClient = (connectionState) => {
    const { socket } = connectionState;
    connectionState.boundSessionId = null;
    console.warn(`[terminal] Dropped a client with ${socket.bufferedAmount} unread bytes`);
    socket.close(TERMINAL_WS_CLOSE_SLOW_CLIENT, 'too much unread output');
    connectionState.dropTimer = setTimeout(() => socket.terminate(), TERMINAL_WS_SLOW_CLIENT_GRACE_MS);
    connectionState.dropTimer.unref?.();
  };

  const resizeTerminalSession = (session, cols, rows) => {
    session.ptyProcess.resize(cols, rows);
    session.cols = cols;
    session.rows = rows;
  };

  /** Only a changed size makes a program draw its screen again, so it gets one row less for a moment. */
  const askForRedraw = (session) => {
    if (session.redrawTimer) return;
    const resize = (rows) => {
      try {
        session.ptyProcess.resize(session.cols, rows);
      } catch {
        // The program has just ended: there is nothing left to draw.
      }
    };
    resize(session.rows > 1 ? session.rows - 1 : session.rows + 1);
    session.redrawTimer = setTimeout(() => {
      session.redrawTimer = null;
      resize(session.rows);
    }, TERMINAL_REDRAW_MS);
    session.redrawTimer.unref?.();
  };

  let terminalInputWsServer = new WebSocketServer({
    noServer: true,
    maxPayload: TERMINAL_INPUT_WS_MAX_PAYLOAD_BYTES,
  });

  terminalInputWsServer.on('connection', (socket, req) => {
    const unregisterConnection = typeof uiAuthController?.registerConnection === 'function'
      ? uiAuthController.registerConnection(req.principal, () => socket.close(4001, 'Access revoked'))
      : () => {};
    const connectionState = {
      socket,
      boundSessionId: null,
      invalidFrames: 0,
      rebindTimestamps: [],
      replayCursorBySession: new Map(),
      lastActivityAt: Date.now(),
      principalId: req.principal?.id || 'local-admin',
    };

    terminalWsConnections.add(connectionState);

    sendTerminalInputWsControl(socket, { t: 'ok', v: 2, resize: true });

    const heartbeatInterval = setInterval(() => {
      if (socket.readyState !== 1) {
        return;
      }

      try {
        socket.ping();
      } catch {
      }
    }, TERMINAL_INPUT_WS_HEARTBEAT_INTERVAL_MS);

    socket.on('pong', () => {
      connectionState.lastActivityAt = Date.now();
    });

    socket.on('message', (message, isBinary) => {
      connectionState.lastActivityAt = Date.now();

      if (isBinary) {
        const controlMessage = readTerminalInputWsControlFrame(message);
        if (!controlMessage || typeof controlMessage.t !== 'string') {
          connectionState.invalidFrames += 1;
          sendTerminalInputWsControl(socket, {
            t: 'e',
            c: 'BAD_FRAME',
            f: connectionState.invalidFrames >= 10,
          });
          if (connectionState.invalidFrames >= 10) {
            socket.close(1008, 'protocol violation');
          }
          return;
        }

        if (controlMessage.t === 'p') {
          sendTerminalInputWsControl(socket, { t: 'po', v: 2 });
          return;
        }

        const isSize = (value) => Number.isInteger(value) && value > 0 && value <= 0xffff;
        if (controlMessage.t === 'r' && isSize(controlMessage.cols) && isSize(controlMessage.rows)) {
          const session = controlMessage.s === connectionState.boundSessionId ? terminalSessions.get(controlMessage.s) : undefined;
          if (!session) {
            sendTerminalInputWsControl(socket, { t: 'e', c: 'NOT_BOUND', f: false });
            return;
          }
          try {
            resizeTerminalSession(session, controlMessage.cols, controlMessage.rows);
            session.lastActivity = Date.now();
          } catch (error) {
            console.error('Failed to resize terminal:', error);
          }
          return;
        }

        if (controlMessage.t !== 'b' || typeof controlMessage.s !== 'string') {
          connectionState.invalidFrames += 1;
          sendTerminalInputWsControl(socket, {
            t: 'e',
            c: 'BAD_FRAME',
            f: connectionState.invalidFrames >= 10,
          });
          if (connectionState.invalidFrames >= 10) {
            socket.close(1008, 'protocol violation');
          }
          return;
        }

        const now = Date.now();
        connectionState.rebindTimestamps = pruneRebindTimestamps(
          connectionState.rebindTimestamps,
          now,
          TERMINAL_INPUT_WS_REBIND_WINDOW_MS
        );

        if (isRebindRateLimited(connectionState.rebindTimestamps, TERMINAL_INPUT_WS_MAX_REBINDS_PER_WINDOW)) {
          sendTerminalInputWsControl(socket, { t: 'e', c: 'RATE_LIMIT', f: false });
          return;
        }

        const nextSessionId = controlMessage.s.trim();
        forgetExitedSessions(isExitedTooLongAgo);
        const targetSession = terminalSessions.get(nextSessionId) ?? exitedSessions.get(nextSessionId);
        if (!targetSession) {
          connectionState.boundSessionId = null;
          sendTerminalInputWsControl(socket, { t: 'e', c: 'SESSION_NOT_FOUND', f: false });
          return;
        }
        if (targetSession.ownerUserId !== connectionState.principalId) {
          connectionState.boundSessionId = null;
          sendTerminalInputWsControl(socket, { t: 'e', c: 'SESSION_NOT_FOUND', f: false });
          return;
        }

        // A client that says what it has gets the rest. One that does not gets each chunk once per connection.
        const replaySince = Number.isSafeInteger(controlMessage.r) && controlMessage.r >= 0
          ? controlMessage.r
          : connectionState.replayCursorBySession.get(nextSessionId) ?? 0;
        const { chunks: replayChunks, cut } = readTerminalOutputReplay(targetSession.outputReplayBuffer, replaySince);

        connectionState.rebindTimestamps.push(now);
        connectionState.boundSessionId = nextSessionId;
        sendTerminalInputWsControl(socket, {
          t: 'bok',
          v: 2,
          s: nextSessionId,
          runtime: terminalRuntimeName,
          ptyBackend: targetSession.ptyBackend || 'unknown',
          cols: targetSession.cols,
          rows: targetSession.rows,
          cut,
          // Each text frame from here on is one chunk: the client counts from this number to know what it has.
          from: replayChunks.length > 0 ? replayChunks[0].id - 1 : targetSession.outputReplayBuffer.nextId - 1,
        });

        if (controlMessage.replay === true) sendTerminalInputWsControl(socket, { t: 'replay-start', s: nextSessionId });
        for (const replayChunk of replayChunks) {
          try {
            socket.send(replayChunk.data);
            connectionState.replayCursorBySession.set(nextSessionId, replayChunk.id);
          } catch {
            break;
          }
        }
        if (controlMessage.replay === true) sendTerminalInputWsControl(socket, { t: 'replay-end', s: nextSessionId });
        if (targetSession.exit) {
          connectionState.boundSessionId = null;
          sendTerminalInputWsControl(socket, { t: 'x', v: 2, s: nextSessionId, ...targetSession.exit });
        } else if (cut) askForRedraw(targetSession);
        return;
      }

      const payload = normalizeTerminalInputWsMessageToText(message);
      if (payload.length === 0) {
        return;
      }

      if (!connectionState.boundSessionId) {
        sendTerminalInputWsControl(socket, { t: 'e', c: 'NOT_BOUND', f: false });
        return;
      }

      const session = terminalSessions.get(connectionState.boundSessionId);
      if (!session) {
        connectionState.boundSessionId = null;
        sendTerminalInputWsControl(socket, { t: 'e', c: 'SESSION_NOT_FOUND', f: false });
        return;
      }

      try {
        session.ptyProcess.write(payload);
        session.lastActivity = Date.now();
      } catch {
        sendTerminalInputWsControl(socket, { t: 'e', c: 'WRITE_FAIL', f: false });
      }
    });

    socket.on('close', () => {
      clearInterval(heartbeatInterval);
      clearTimeout(connectionState.dropTimer);
      unregisterConnection();
      connectionState.boundSessionId = null;
      terminalWsConnections.delete(connectionState);
    });

    socket.on('error', (error) => {
      void error;
    });
  });

  const upgradeHandler = (req, socket, head) => {
    const pathname = parseRequestPathname(req.url);
    if (pathname !== TERMINAL_INPUT_WS_PATH) {
      return;
    }

    const handleUpgrade = async () => {
      try {
        if (req.tunnelAccessDenied || socket.destroyed) return;
        if (typeof uiAuthController?.ensureSessionToken === 'function') {
          // Must be awaited: this call performs async token verification.
          const sessionToken = await uiAuthController?.ensureSessionToken?.(req, null);
          if (!sessionToken) {
            rejectWebSocketUpgrade(socket, 401, 'UI authentication required');
            return;
          }

          const originAllowed = await isRequestOriginAllowed(req);
          if (!originAllowed) {
            rejectWebSocketUpgrade(socket, 403, 'Invalid origin');
            return;
          }
        }

        if (!terminalInputWsServer) {
          rejectWebSocketUpgrade(socket, 500, 'Terminal WebSocket unavailable');
          return;
        }

        terminalInputWsServer.handleUpgrade(req, socket, head, (ws) => {
          terminalInputWsServer.emit('connection', ws, req);
        });
      } catch {
        rejectWebSocketUpgrade(socket, 500, 'Upgrade failed');
      }
    };

    void handleUpgrade();
  };

  server.on('upgrade', upgradeHandler);

  const wireTerminalSession = (sessionId, session) => {
    session.ptyProcess.onData((data) => {
      session.lastActivity = Date.now();
      const replayChunk = appendTerminalOutputReplayChunk(
        session.outputReplayBuffer,
        data,
        TERMINAL_OUTPUT_REPLAY_MAX_BYTES
      );

      for (const wsConnection of terminalWsConnections) {
        if (wsConnection.boundSessionId !== sessionId) {
          continue;
        }

        if (!wsConnection.socket || wsConnection.socket.readyState !== 1) {
          continue;
        }

        if (wsConnection.socket.bufferedAmount > TERMINAL_CLIENT_MAX_UNREAD_BYTES) {
          dropSlowTerminalClient(wsConnection);
          continue;
        }

        try {
          wsConnection.socket.send(data);
          if (replayChunk) {
            wsConnection.replayCursorBySession.set(sessionId, replayChunk.id);
          }
        } catch {
        }
      }
    });

    session.ptyProcess.onExit(({ exitCode, signal }) => {
      console.log(`Terminal session ${sessionId} exited with code ${exitCode}, signal ${signal}`);
      for (const wsConnection of terminalWsConnections) {
        if (wsConnection.boundSessionId !== sessionId) {
          continue;
        }

        wsConnection.boundSessionId = null;
        wsConnection.replayCursorBySession.delete(sessionId);
        sendTerminalInputWsControl(wsConnection.socket, {
          t: 'x',
          v: 2,
          s: sessionId,
          exitCode,
          signal,
        });
      }

      if (terminalSessions.get(sessionId) === session) keepExitedSession(sessionId, session, { exitCode, signal });
      removeTerminalSession(sessionId, 'exit');
    });
  };

  const idleSweepInterval = setInterval(() => {
    const now = Date.now();
    forgetExitedSessions(isExitedTooLongAgo);
    for (const [sessionId, session] of terminalSessions.entries()) {
      if (now - session.lastActivity > TERMINAL_IDLE_TIMEOUT) {
        console.log(`Cleaning up idle terminal session: ${sessionId}`);
        terminateTerminalSession(sessionId, 'idle-timeout');
      }
    }
  }, 5 * 60 * 1000);

  app.post('/api/terminal/create', async (req, res) => {
    try {
      if (terminalSessions.size >= MAX_TERMINAL_SESSIONS) {
        return res.status(429).json({ error: 'Maximum terminal sessions reached' });
      }

      const { cwd, cols, rows } = req.body;
      if (!cwd) {
        return res.status(400).json({ error: 'cwd is required' });
      }

      try {
        await fs.promises.access(cwd);
      } catch {
        return res.status(400).json({ error: 'Invalid working directory' });
      }

      const sessionId = Math.random().toString(36).substring(2, 15) +
                        Math.random().toString(36).substring(2, 15);

      const resolvedEnv = await resolveTerminalEnv(cwd, req.principal);

      const pty = await getPtyProvider();
      const { ptyProcess, shell } = spawnTerminalPtyWithFallback(pty, {
        cols,
        rows,
        cwd,
        env: resolvedEnv,
        principal: req.principal,
      });

      const session = {
        ptyProcess,
        ptyBackend: pty.backend,
        cwd,
        lastActivity: Date.now(),
        clients: new Set(),
        outputReplayBuffer: createTerminalOutputReplayBuffer(),
        ownerUserId: req.principal?.id || 'local-admin',
        cols: cols || 80,
        rows: rows || 24,
      };

      terminalSessions.set(sessionId, session);
      wireTerminalSession(sessionId, session);

      console.log(`Created terminal session: ${sessionId} in ${cwd} using shell ${shell}`);
      res.json({ sessionId, cols: cols || 80, rows: rows || 24, capabilities: terminalTransportCapabilities });
    } catch (error) {
      console.error('Failed to create terminal session:', error);
      res.status(500).json({ error: error.message || 'Failed to create terminal session' });
    }
  });

  app.use('/api/terminal/:sessionId', (req, res, next) => {
    if (req.params.sessionId === 'force-kill') return next();
    const session = terminalSessions.get(req.params.sessionId);
    if (!session || session.ownerUserId !== (req.principal?.id || 'local-admin')) {
      return res.status(404).json({ error: 'Terminal session not found' });
    }
    return next();
  });

  app.get('/api/terminal/:sessionId/stream', (req, res) => {
    const { sessionId } = req.params;
    const session = terminalSessions.get(sessionId);

    if (!session) {
      return res.status(404).json({ error: 'Terminal session not found' });
    }

    res.setHeader('Content-Type', 'text/event-stream');
    res.setHeader('Cache-Control', 'no-cache');
    res.setHeader('Connection', 'keep-alive');
    res.setHeader('X-Accel-Buffering', 'no');

    const clientId = Math.random().toString(36).substring(7);
    session.clients.add(clientId);
    session.lastActivity = Date.now();

    const ptyBackend = session.ptyBackend || 'unknown';
    res.write(`data: ${JSON.stringify({ type: 'connected', runtime: terminalRuntimeName, ptyBackend })}\n\n`);

    const heartbeatInterval = setInterval(() => {
      try {

        res.write(': heartbeat\n\n');
      } catch (error) {
        console.error(`Heartbeat failed for client ${clientId}:`, error);
        clearInterval(heartbeatInterval);
      }
    }, 15000);

    const dataHandler = (data) => {
      try {
        session.lastActivity = Date.now();
        // Not paused for: that would stop the program and every other client.
        if (res.writableLength > TERMINAL_CLIENT_MAX_UNREAD_BYTES) {
          console.warn(`[terminal] Dropped a client with ${res.writableLength} unread bytes`);
          cleanup();
          res.destroy();
          return;
        }
        res.write(`data: ${JSON.stringify({ type: 'data', data })}\n\n`);
      } catch (error) {
        console.error(`Error sending data to client ${clientId}:`, error);
        cleanup();
      }
    };

    const exitHandler = ({ exitCode, signal }) => {
      try {
        res.write(`data: ${JSON.stringify({ type: 'exit', exitCode, signal })}\n\n`);
        res.end();
      } catch {

      }
      cleanup();
    };

    const dataDisposable = session.ptyProcess.onData(dataHandler);
    const exitDisposable = session.ptyProcess.onExit(exitHandler);

    const cleanup = () => {
      clearInterval(heartbeatInterval);
      session.clients.delete(clientId);

      if (dataDisposable && typeof dataDisposable.dispose === 'function') {
        dataDisposable.dispose();
      }
      if (exitDisposable && typeof exitDisposable.dispose === 'function') {
        exitDisposable.dispose();
      }

      try {
        res.end();
      } catch {

      }

      console.log(`Client ${clientId} disconnected from terminal session ${sessionId}`);
    };

    req.on('close', cleanup);
    req.on('error', cleanup);

    console.log(`Terminal connected: session=${sessionId} client=${clientId} runtime=${terminalRuntimeName} pty=${ptyBackend}`);
  });

  app.post('/api/terminal/:sessionId/input', express.text({ type: '*/*' }), (req, res) => {
    const { sessionId } = req.params;
    const session = terminalSessions.get(sessionId);

    if (!session) {
      return res.status(404).json({ error: 'Terminal session not found' });
    }

    const data = typeof req.body === 'string' ? req.body : '';

    try {
      session.ptyProcess.write(data);
      session.lastActivity = Date.now();
      res.json({ success: true });
    } catch (error) {
      console.error('Failed to write to terminal:', error);
      res.status(500).json({ error: error.message || 'Failed to write to terminal' });
    }
  });

  app.post('/api/terminal/:sessionId/touch', (req, res) => {
    const { sessionId } = req.params;
    const ownerUserId = req.principal?.id || 'local-admin';
    if (!touchSession(sessionId, ownerUserId)) {
      return res.status(404).json({ error: 'Terminal session not found' });
    }

    res.json({
      success: true,
      lastActivity: terminalSessions.get(sessionId).lastActivity,
    });
  });

  app.post('/api/terminal/:sessionId/resize', (req, res) => {
    const { sessionId } = req.params;
    const session = terminalSessions.get(sessionId);

    if (!session) {
      return res.status(404).json({ error: 'Terminal session not found' });
    }

    const { cols, rows } = req.body;
    if (!cols || !rows) {
      return res.status(400).json({ error: 'cols and rows are required' });
    }

    try {
      resizeTerminalSession(session, cols, rows);
      session.lastActivity = Date.now();
      res.json({ success: true, cols, rows });
    } catch (error) {
      console.error('Failed to resize terminal:', error);
      res.status(500).json({ error: error.message || 'Failed to resize terminal' });
    }
  });

  app.delete('/api/terminal/:sessionId', async (req, res) => {
    const { sessionId } = req.params;
    const session = terminalSessions.get(sessionId);

    if (!session) {
      return res.status(404).json({ error: 'Terminal session not found' });
    }

    try {
      await terminateTerminalSession(sessionId, 'closed');
      console.log(`Closed terminal session: ${sessionId}`);
      res.json({ success: true });
    } catch (error) {
      console.error('Failed to close terminal:', error);
      res.status(500).json({ error: error.message || 'Failed to close terminal' });
    }
  });

  app.post('/api/terminal/:sessionId/restart', async (req, res) => {
    const { sessionId } = req.params;
    const { cwd, cols, rows } = req.body;

    if (!cwd) {
      return res.status(400).json({ error: 'cwd is required' });
    }

    const existingSession = terminalSessions.get(sessionId);
    if (existingSession) {
      await terminateTerminalSession(sessionId, 'restart');
    }

    try {
      try {
        const stats = await fs.promises.stat(cwd);
        if (!stats.isDirectory()) {
          return res.status(400).json({ error: 'Invalid working directory: not a directory' });
        }
      } catch {
        return res.status(400).json({ error: 'Invalid working directory: not accessible' });
      }

      const newSessionId = Math.random().toString(36).substring(2, 15) +
                          Math.random().toString(36).substring(2, 15);

      const resolvedEnv = await resolveTerminalEnv(cwd, req.principal);

      const pty = await getPtyProvider();
      const { ptyProcess, shell } = spawnTerminalPtyWithFallback(pty, {
        cols,
        rows,
        cwd,
        env: resolvedEnv,
        principal: req.principal,
      });

      const session = {
        ptyProcess,
        ptyBackend: pty.backend,
        cwd,
        lastActivity: Date.now(),
        clients: new Set(),
        outputReplayBuffer: createTerminalOutputReplayBuffer(),
        ownerUserId: req.principal?.id || 'local-admin',
        cols: cols || 80,
        rows: rows || 24,
      };

      terminalSessions.set(newSessionId, session);
      wireTerminalSession(newSessionId, session);

      console.log(`Restarted terminal session: ${sessionId} -> ${newSessionId} in ${cwd} using shell ${shell}`);
      res.json({ sessionId: newSessionId, cols: cols || 80, rows: rows || 24, capabilities: terminalTransportCapabilities });
    } catch (error) {
      console.error('Failed to restart terminal session:', error);
      res.status(500).json({ error: error.message || 'Failed to restart terminal session' });
    }
  });

  app.post('/api/terminal/force-kill', (req, res) => {
    const { sessionId, cwd } = req.body;
    let killedCount = 0;

    if (req.principal?.scope === 'managed' && !sessionId) {
      return res.status(403).json({ error: 'A terminal session id is required' });
    }

    if (sessionId) {
      const session = terminalSessions.get(sessionId);
      if (session && session.ownerUserId === (req.principal?.id || 'local-admin')) {
        terminateTerminalSession(sessionId, 'force-kill', 'kill');
        killedCount++;
      }
    } else if (cwd) {
      for (const [id, session] of terminalSessions) {
        if (session.cwd === cwd && session.ownerUserId === (req.principal?.id || 'local-admin')) {
          terminateTerminalSession(id, 'force-kill', 'kill');
          killedCount++;
        }
      }
    } else {
      for (const [id] of terminalSessions) {
        terminateTerminalSession(id, 'force-kill', 'kill');
        killedCount++;
      }
    }

    console.log(`Force killed ${killedCount} terminal session(s)`);
    res.json({ success: true, killedCount });
  });

  const terminateOwnerSessions = async (userId) => {
    const ownerUserId = String(userId || '');
    if (!ownerUserId) return 0;
    let killedCount = 0;
    forgetExitedSessions((session) => session.ownerUserId === ownerUserId);
    for (const [sessionId, session] of terminalSessions) {
      if (session.ownerUserId !== ownerUserId) continue;
      terminateTerminalSession(sessionId, 'owner-revoked', 'kill');
      killedCount += 1;
    }
    for (const connection of terminalWsConnections) {
      if (connection.principalId !== ownerUserId) continue;
      try { connection.socket?.close(4001, 'Access revoked'); } catch { }
    }
    return killedCount;
  };

  multiUserRuntime?.setTerminalOwnerTerminator?.(terminateOwnerSessions);

  const shutdown = async () => {
    shuttingDown = true;
    server.off('upgrade', upgradeHandler);

    if (idleSweepInterval) {
      clearInterval(idleSweepInterval);
    }

    for (const [sessionId] of terminalSessions) {
      terminateTerminalSession(sessionId, 'shutdown', 'kill');
    }

    exitedSessions.clear();
    await Promise.all([...pendingProcessCleanup]);

    if (!terminalInputWsServer) {
      return;
    }

    try {
      for (const client of terminalInputWsServer.clients) {
        try {
          client.terminate();
        } catch {
        }
      }

      await new Promise((resolve) => {
        terminalInputWsServer.close(() => resolve());
      });
    } catch {
    } finally {
      terminalInputWsServer = null;
    }
  };

  const getSessionDescriptor = (sessionId) => {
    const session = terminalSessions.get(String(sessionId || ''));
    if (!session) return null;
    return {
      sessionId: String(sessionId),
      cwd: session.cwd,
      ownerUserId: session.ownerUserId,
      lastActivity: session.lastActivity,
    };
  };

  return { shutdown, terminateOwnerSessions, getSessionDescriptor, touchSession, getCapabilities: () => capabilities };
}
