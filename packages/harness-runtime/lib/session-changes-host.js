import { AsyncLocalStorage } from 'node:async_hooks';
import { createBoundedReadPool } from './bounded-read-pool.js';
import path from 'node:path';
import fs from 'node:fs/promises';
import { createNativeSessionChangeService } from './session-change-native.js';
import { locateNativeLedger, privateNativeLedgerOwner } from './session-mutation-native.js';
import { SESSION_CHANGE_READ_ONLY_TOOLS, classifySessionChangeTool, isSessionChangeProofEligible, isSyntheticSessionChange,
  normalizeSessionChangeTool, sessionChangeCapturePaths, sessionChangeObserves, sessionChangeReceipt } from './session-changes-tools.js';

const error = (code, status = 409) => Object.assign(new Error(code), { code, status });

// Authenticated host routers own principal authorization. Plugin calls arrive
// only on the bearer-authenticated private bridge; validate their session and
// directory against OpenCode before touching the filesystem.
//
// The change runtime is the native ledger process's change service
// (devryan-ledger, session-change-native.js; plan package X2d-4): no switch,
// no JavaScript runtime and no fallback. `ledgerOwner` is the process owner
// the composition shares with the session mutation host
// (createNativeLedgerOwnerFor), so one child serves both; a host built
// without one (tests) gets an owner of its own,
// given the ledger storage beside this data directory so a change call can
// start its process alone. A fatal failure of the owner (a refused binary,
// a failed start, a crash loop) is journaled once by the owner and makes
// every change call reject with `session_changes_unavailable` (503); an exit
// fails the calls in flight and the next call starts a new child, which the
// service opens again (`changes.open`). Captures are owned by the child's
// pid (`ownerPID`), so a child restart while this process lives interrupts
// the captures in flight (`capture_interrupted`), as a server restart does.
export function createSessionChangeHost(options) {
  const ledgerOwner = options.ledgerOwner
    ?? privateNativeLedgerOwner(locateNativeLedger(), path.join(options.dataDirectory, 'harness', 'session-mutations'));
  const runtime = createNativeSessionChangeService({ directory: path.join(options.dataDirectory, 'harness', 'session-changes'),
    // The runtime awaits each observer; their answers carry no meaning (only
    // the owned preview and restore answer), so none crosses the wire.
    ...(typeof options.onDiagnostic === 'function' ? { onDiagnostic: async (event) => { await options.onDiagnostic(event); } } : {}),
    restoreOwned: options.restoreOwned,
    previewOwned: options.previewOwned,
    onChange: async ({ directory, sessionID }) => {
      if (!projectionContext.getStore()) invalidateProjections(directory);
      await options.publishEvent?.({ type: 'session.changes.updated', properties: { sessionID } }, { directory });
    },
  }, { owner: ledgerOwner });
  const readPool = createBoundedReadPool();
  const readContext = new AsyncLocalStorage();
  const responseMetrics = { activeResponses: 0, responseBytes: 0, peakResponseBytes: 0 };
  const observations = new Map();
  const projectionContext = new AsyncLocalStorage();
  const projections = new Map();
  let closing = false;
  const invalidateProjections = (directory) => {
    for (const entry of projections.values()) if (!directory || entry.directory === directory) {
      entry.dirty = true;
      if (!entry.pending) refreshProjection(entry);
    }
  };
  const refreshProjection = (entry) => {
    if (closing || entry.pending) return;
    entry.dirty = false; entry.failed = false;
    entry.pending = readPool.run(`projection:${entry.key}`, signal => projectionContext.run(true,
      () => readContext.run({ signal }, () => requestUnshared('GET', entry.url, {}, { projection: true }))));
    void entry.pending.then(result => {
      if (result?.status === 200) {
        const summary = { ...result.body };
        delete summary.restoreProof; delete summary.current;
        // Display snapshots never imply that current filesystem content was verified.
        entry.summary = { ...summary, files: summary.files.map(file => { const row = { ...file }; delete row.verification; return row; }) };
        entry.generatedAt = Date.now();
      } else entry.failed = true;
    }).catch(() => { entry.failed = true; }).finally(() => {
      entry.pending = null;
      if (closing) return;
      try {
        if (!entry.failed) options.publishEvent?.({ type: 'session.changes.updated', properties: { sessionID: entry.rootSessionID } }, { directory: entry.directory });
      } catch { /* A display observer cannot discard the coalesced trailing refresh. */ }
      if (entry.dirty) refreshProjection(entry);
    }).catch(() => {});
  };
  const projectedSummary = (entry) => {
    const summary = entry.summary;
    const projectionState = !summary ? 'missing' : entry.pending || entry.dirty || entry.failed ? 'refreshing' : 'ready';
    const eligible = projectionState === 'ready' && summary.reconciliationState === 'settled';
    return { ...(summary ?? { rootSessionID: entry.rootSessionID, directory: entry.directory, files: [], fileCount: 0,
      sessionCount: 0, firstUserMessageID: null, hasUnattributedMutations: false }),
      projectionState, generatedAt: entry.generatedAt ?? null, restoreAvailable: false,
      restoreEligibility: !eligible ? { state: 'unknown' } : options.restoreOwned && options.previewOwned && isSessionChangeProofEligible(summary)
        ? { state: 'candidate', action: summary.undone ? 'redo' : 'undo' }
        : { state: 'unavailable', reasons: summary.restoreReasons ?? [] } };
  };
  const callMessages = new Map();
  const rememberCall = (directory, sessionID, callID, messageID) => {
    const key = JSON.stringify([directory, sessionID, callID]);
    callMessages.delete(key); callMessages.set(key, messageID);
    while (callMessages.size > 256) callMessages.delete(callMessages.keys().next().value);
  };
  const gen2Client = () => {
    const client = typeof options.openCodeClient === 'function' ? options.openCodeClient() : options.openCodeClient;
    const generation = typeof client?.generation === 'function' ? client.generation() : undefined;
    if (generation !== 2) throw error('opencode_generation_invalid', 503);
    return client;
  };
  const requestDomain = async (client, pathname, directory, signal) => {
    const url = new URL(pathname, 'http://session-changes.invalid');
    let bytes = 0;
    const readOptions = { directory, signal, maxResponseBytes: 16 * 1024 * 1024,
      onResponseRead: ({ phase, bytes: count }) => {
        if (phase === 'start') responseMetrics.activeResponses++;
        else if (phase === 'end') { responseMetrics.activeResponses--; responseMetrics.responseBytes -= count; }
        else if (phase === 'chunk') {
          bytes += count;
          responseMetrics.responseBytes += count;
          responseMetrics.peakResponseBytes = Math.max(responseMetrics.peakResponseBytes, responseMetrics.responseBytes);
          if (bytes > 16 * 1024 * 1024) throw error('history_limit', 503);
        }
      } };
    const match = url.pathname.match(/^\/session\/([^/]+)(?:\/(children|message)(?:\/([^/]+))?)?$/);
    let data, cursor;
    try {
      if (url.pathname === '/session/status') data = await client.sessions.status({ directory }, readOptions);
      else if (match) {
        const [, id, action, messageID] = match;
        if (!action) data = await client.sessions.get(id, readOptions);
        else if (action === 'children') data = await client.sessions.children(id, readOptions);
        else if (messageID) data = await client.sessions.message(id, messageID, readOptions);
        else {
          const page = await client.sessions.messages(id, { limit: Number(url.searchParams.get('limit')) || 100,
            before: url.searchParams.get('before') ?? undefined }, readOptions);
          data = page.records; cursor = page.cursor;
        }
      } else throw error('session_observation_unavailable', 503);
      signal.throwIfAborted();
      const projectedBytes = Buffer.byteLength(JSON.stringify(data ?? null));
      if (projectedBytes > 16 * 1024 * 1024) throw error('history_limit', 503);
      return { data, cursor, bytes: Math.max(bytes, projectedBytes) };
    } catch (cause) {
      if (cause?.code === 'opencode_response_too_large') throw error('history_limit', 503);
      if (cause?.code === 'history_limit' || cause?.code === 'opencode_runtime_changed' || cause?.code === 'opencode_generation_invalid') {
        if (cause.status === undefined) cause.status = cause.statusCode ?? 503;
        throw cause;
      }
      throw Object.assign(error('session_observation_unavailable', cause?.statusCode === 404 ? 404 : 503), { cause });
    }
  };
  const request = async (pathname, directory, deadline = Date.now() + 15_000) => {
    const client = gen2Client();
    return requestDomain(client, pathname, directory, AbortSignal.any([
      AbortSignal.timeout(Math.max(1, Math.min(15_000, deadline - Date.now()))),
      ...(readContext.getStore()?.signal ? [readContext.getStore().signal] : []),
    ]));
  };
  const session = async (id, directory) => {
    if (typeof id !== 'string' || !/^[a-zA-Z0-9_-]+$/.test(id)) throw error('invalid_session_id', 400);
    if (typeof directory !== 'string' || !path.isAbsolute(directory)) throw error('invalid_change_directory', 400);
    const { data } = await request(`/session/${id}`, directory);
    if (data?.id !== id || typeof data.directory !== 'string'
      || await fs.realpath(data.directory) !== await fs.realpath(directory)) throw error('session_directory_mismatch', 403);
    return data;
  };
  const tree = async (id, directory) => {
    const root = await session(id, directory);
    const entries = [root];
    const seen = new Set([id]);
    for (let i = 0; i < entries.length; i++) {
      const { data } = await request(`/session/${entries[i].id}/children`, directory);
      if (!Array.isArray(data)) throw error('invalid_session_tree', 503);
      for (const child of data) {
        if (!child?.id || child.parentID !== entries[i].id) throw error('invalid_session_lineage', 503);
        if (seen.has(child.id)) continue;
        const verified = await session(child.id, directory);
        if (verified.parentID !== entries[i].id) throw error('invalid_session_lineage', 503);
        seen.add(child.id); entries.push(verified);
      }
    }
    return entries;
  };
  const invokingCall = async (input, deadline) => {
    const known = callMessages.get(JSON.stringify([input.directory, input.sessionID, input.callID]))
      ?? await runtime.findCall(input);
    const matches = (record) => record?.info?.role === 'assistant'
      && record.parts?.some((part) => part.type === 'tool' && part.callID === input.callID);
    if (known) {
      try {
        const { data } = await request(`/session/${input.sessionID}/message/${known}`, input.directory, deadline);
        if (matches(data)) return data;
      } catch (cause) { if (cause.status !== 404) throw cause; }
    }
    let cursor = null, limit = 100;
    const seen = new Set();
    for (;;) {
      if (Date.now() >= deadline) throw error('capture_timeout', 503);
      const query = new URLSearchParams({ limit: String(limit), ...(cursor ? { before: cursor } : {}) });
      let result;
      try { result = await request(`/session/${input.sessionID}/message?${query}`, input.directory, deadline); }
      catch (cause) {
        if (cause.code === 'history_limit' && limit > 1) { limit = Math.max(1, Math.floor(limit / 2)); continue; }
        throw cause;
      }
      if (!Array.isArray(result.data)) throw error('invalid_session_history', 503);
      const record = result.data.find(matches);
      if (record) { rememberCall(input.directory, input.sessionID, input.callID, record.info.id); return record; }
      if (!result.cursor) throw error('capture_call_unresolved', 503);
      if (seen.has(result.cursor)) throw error('invalid_history_cursor', 503);
      seen.add(result.cursor); cursor = result.cursor;
    }
  };
  const history = async (verified, directory) => {
    const id = verified.id;
    await runtime.registerSession({ directory, sessionID: id, parentID: verified.parentID ?? null });
    const saved = await runtime.historyState({ directory, sessionID: id });
    const indexed = saved?.repairVersion === 3;
    const state = indexed ? { ...saved } : { complete: false, cursor: null, first: null, newestID: null, repairVersion: 3 };
    const deadline = Date.now() + 20_000;
    const seen = new Set();
    let cursor = state.complete ? null : state.cursor;
    let newestID = state.newestID;
    let limit = 100;
    const visited = new Set();
    const importRecords = async (records) => {
      const receipts = [], messages = [], terminalCalls = [], failedCalls = [];
      const candidates = records.flatMap(record => (record.parts ?? []).filter(part => part.type === 'tool'
        && !isSyntheticSessionChange(part) && classifySessionChangeTool(part.tool) === 'read-only'
        && !(normalizeSessionChangeTool(part.tool) === 'task'
          && (record.info?.providerID === 'cursor-acp' || part.state?.metadata?.cursorNativeTask?.source === 'cursor-native')))
        .map(part => ({ messageID: record.info?.id, callID: part.callID ?? part.id, tool: part.tool })));
      const trusted = new Set(), covered = new Map();
      if (candidates.length && options.executionOutcomes) {
        const outcomes = await options.executionOutcomes({ directory, sessionID: id, calls: candidates });
        if (!Array.isArray(outcomes) || outcomes.length !== candidates.length || outcomes.some((outcome, index) =>
          outcome?.sessionID !== id || outcome.messageID !== candidates[index].messageID || outcome.callID !== candidates[index].callID
          || !['never_started', 'finished', 'uncertain'].includes(outcome.outcome)
          || outcome.effect !== undefined && outcome.effect !== 'read-only'
          || outcome.coveredBy !== undefined && (typeof outcome.coveredBy !== 'string' || !outcome.coveredBy
            || outcome.coveredBy === outcome.callID))) throw error('capture_identity_mismatch', 503);
        outcomes.forEach((outcome, index) => {
          const key = `${candidates[index].messageID}\0${candidates[index].callID}`;
          if (outcome.effect === 'read-only') trusted.add(key);
          if (outcome.coveredBy) covered.set(key, outcome.coveredBy);
        });
      }
      for (const record of records) {
        if (!record.info?.id || typeof record.info.time?.created !== 'number') throw error('invalid_session_history', 503);
        visited.add(record.info.id);
        const calls = [], readOnlyCalls = [], claimedReadOnlyCalls = [], coveredCalls = [];
        if (record.info.sessionID && record.info.sessionID !== id) throw error('capture_identity_mismatch', 503);
        for (const part of record.parts ?? []) {
          // Native task wrappers need the private execution ledger. Bounded
          // activity previews cannot establish complete edit coverage.
          const nativeTask = normalizeSessionChangeTool(part.tool) === 'task'
            && (record.info.providerID === 'cursor-acp' || part.state?.metadata?.cursorNativeTask?.source === 'cursor-native');
          if (part.type !== 'tool' || isSyntheticSessionChange(part)) continue;
          if (part.sessionID && part.sessionID !== id || part.messageID && part.messageID !== record.info.id) throw error('capture_identity_mismatch', 503);
          const callID = part.callID ?? part.id;
          if (typeof callID !== 'string' || !callID) throw error('capture_identity_mismatch', 503);
          if (classifySessionChangeTool(part.tool) === 'read-only' && !nativeTask && trusted.has(`${record.info.id}\0${callID}`)) {
            readOnlyCalls.push({ callID, tool: part.tool }); continue;
          }
          const coveredBy = record.info.providerID === 'cursor-acp' ? covered.get(`${record.info.id}\0${callID}`) : null;
          if (coveredBy && classifySessionChangeTool(part.tool) === 'read-only' && !nativeTask) {
            coveredCalls.push({ callID, coveredBy }); continue;
          }
          if (classifySessionChangeTool(part.tool) === 'read-only' && !nativeTask) claimedReadOnlyCalls.push(callID);
          calls.push(callID);
          rememberCall(directory, id, callID, record.info.id);
          const receipt = sessionChangeReceipt(part);
          if (receipt) receipts.push({ ...receipt, sessionID: id, callID, messageID: record.info.id,
            userMessageID: record.info.parentID, createdAt: part.state?.time?.start ?? record.info.time.created,
            directory, source: record.info.providerID === 'cursor-acp' ? 'cursor' : 'opencode' });
          else if (part.state?.status === 'error') failedCalls.push({ messageID: record.info.id, callID });
          if (['completed', 'error'].includes(part.state?.status)) terminalCalls.push({ directory, sessionID: id, messageID: record.info.id, callID });
        }
        messages.push({ id: record.info.id, createdAt: record.info.time.created, calls, readOnlyCalls, claimedReadOnlyCalls, coveredCalls });
        if (record.info.role === 'user' && (!state.first || record.info.time.created < state.first.createdAt)) state.first = { id: record.info.id, createdAt: record.info.time.created };
      }
      if (failedCalls.length && options.executionOutcomes) {
        const outcomes = await options.executionOutcomes({ directory, sessionID: id, calls: failedCalls });
        if (!Array.isArray(outcomes) || outcomes.length !== failedCalls.length
          || outcomes.some((outcome, index) => outcome?.sessionID !== id || outcome.messageID !== failedCalls[index].messageID
            || outcome.callID !== failedCalls[index].callID || !['never_started', 'finished', 'uncertain'].includes(outcome.outcome))) {
          throw error('capture_identity_mismatch', 503);
        }
        // Only the constructor's durable no-start attestation can repair a
        // failed call without file metadata; error text never proves no edits.
        await runtime.recordReceipts(outcomes.filter(outcome => outcome.outcome === 'never_started').map(outcome => ({
          directory, sessionID: id, messageID: outcome.messageID, callID: outcome.callID,
          files: [], complete: true, source: 'confined-execution',
        })));
      }
      await runtime.importHistorical(receipts);
      for (const call of terminalCalls) await runtime.settleHistoricalCall(call);
      return messages;
    };
    const repair = async () => {
      for (;;) {
        const page = await runtime.unresolvedHistory({ directory, sessionID: id, cursor: state.repairCursor });
        for (const entry of page.messages) {
          if (Date.now() >= deadline) { await runtime.historyState({ directory, sessionID: id, state }); return false; }
          if (!visited.has(entry.id)) {
            try {
              const { data } = await request(`/session/${id}/message/${entry.id}`, directory, deadline);
              if (data?.info?.id === entry.id) {
                const messages = await importRecords([data]);
                await runtime.historyState({ directory, sessionID: id, messages });
              }
            } catch (cause) { if (cause.status !== 404) throw cause; }
          }
          state.repairCursor = entry.cursor;
        }
        if (!page.more) state.repairCursor = null;
        await runtime.historyState({ directory, sessionID: id, state });
        if (!page.more) return true;
      }
    };
    for (;;) {
      if (Date.now() >= deadline) return { first: state.first?.id ?? null, complete: false };
      const query = new URLSearchParams({ limit: String(limit), ...(cursor ? { before: cursor } : {}) });
      let result;
      try { result = await request(`/session/${id}/message?${query}`, directory, deadline); }
      catch (cause) {
        if (cause.code === 'history_limit' && limit > 1) { limit = Math.max(1, Math.floor(limit / 2)); continue; }
        throw cause;
      }
      if (!Array.isArray(result.data)) throw error('invalid_session_history', 503);
      const messages = await importRecords(result.data);
      const reachedSavedHead = indexed && result.data.some((record) => record.info.id === saved.newestID);
      if (!cursor && result.data.length) newestID = result.data.reduce((newest, record) => record.info.time.created > newest.info.time.created ? record : newest).info.id;
      const complete = !result.cursor || Boolean(saved?.complete && reachedSavedHead);
      if (result.cursor && seen.has(result.cursor)) throw error('invalid_history_cursor', 503);
      state.complete = complete; state.cursor = complete ? null : result.cursor; state.newestID = newestID;
      await runtime.historyState({ directory, sessionID: id, state, messages });
      if (complete) return { first: state.first?.id ?? null, complete: await repair() };
      seen.add(result.cursor); cursor = result.cursor;
    }
  };
  const plugin = async (input) => {
    if (!['message', 'before', 'after'].includes(input.action)) throw error('invalid_capture_identity', 400);
    // A supplied read-only name can only skip observation. Canonical history
    // still checks every executing call and exposes any missing capture.
    if (input.action !== 'message' && typeof input.tool === 'string' && classifySessionChangeTool(input.tool) === 'read-only') return null;
    const captureDeadline = Date.now() + 30_000;
    const current = await session(input.sessionID, input.directory);
    const scope = { directory: input.directory, sessionID: input.sessionID, callID: input.callID, captureDeadline, parentID: current.parentID ?? null };
    if (input.action === 'message') {
      await runtime.registerSession({ ...scope, userMessageID: input.userMessageID });
      return { readOnlyTools: SESSION_CHANGE_READ_ONLY_TOOLS };
    }
    if (typeof input.callID !== 'string' || !input.callID) throw error('invalid_capture_identity', 400);
    const invoking = await invokingCall(input, captureDeadline);
    if (!invoking?.info.id) throw error('capture_call_unresolved', 503);
    const part = invoking.parts.find((entry) => entry.type === 'tool' && entry.callID === input.callID);
    if (invoking.info.sessionID && invoking.info.sessionID !== input.sessionID
      || part.sessionID && part.sessionID !== input.sessionID
      || part.messageID && part.messageID !== invoking.info.id) throw error('capture_identity_mismatch', 503);
    if (classifySessionChangeTool(part.tool) === 'read-only' || isSyntheticSessionChange(part)) return null;
    scope.paths = sessionChangeCapturePaths(part);
    scope.messageID = invoking.info.id;
    scope.userMessageID = invoking.info.parentID;
    scope.source = invoking.info.providerID === 'cursor-acp' ? 'cursor' : 'opencode';
    scope.tool = normalizeSessionChangeTool(part.tool);
    if (input.action === 'before') return runtime.begin(scope);
    await runtime.finish(scope);
    const receipt = sessionChangeReceipt(part);
    if (receipt) await runtime.recordReceipt({ ...scope, ...receipt });
    return null;
  };
  const observe = async (event, directory) => {
      const part = event?.properties?.part;
      if (part?.sessionID && part.messageID && part.callID) rememberCall(directory, part.sessionID, part.callID, part.messageID);
      // Events the runtime ignores are not forwarded (X2d-0, OD-7).
      if (sessionChangeObserves(event)) await runtime.observe(event, directory);
      const receipt = sessionChangeReceipt(part);
      if (!receipt || typeof directory !== 'string' || !part.sessionID || !part.messageID) return;
      const current = await session(part.sessionID, directory);
      const callID = part.callID ?? part.id;
      if (typeof callID !== 'string' || !callID) return;
      // Events carry canonical tool metadata. Persist before notification; a
      // later paged-history replay is deduplicated by this same identity.
      await runtime.recordReceipt({ ...receipt, directory, sessionID: part.sessionID, messageID: part.messageID,
        callID, parentID: current.parentID ?? null, createdAt: part.state?.time?.start, source: 'canonical-event' });
  };
  const host = { ...runtime, plugin,
    getReadDiagnostics: () => ({ ...readPool.snapshot(), ...responseMetrics }),
    async acceptExecution(input) {
      if (!input || !['tool', 'stream-gap', 'run-settled', 'interrupted'].includes(input.phase)
        || !['sessionID', ...(input.phase === 'interrupted' ? [] : ['messageID'])].every((key) => typeof input[key] === 'string' && /^[a-zA-Z0-9_-]{1,512}$/.test(input[key]))
        || ['tool', 'stream-gap'].includes(input.phase) && (typeof input.callID !== 'string' || !input.callID || input.callID.length > 512 || input.callID.includes('\0'))
        || input.parentCallID !== undefined && (typeof input.parentCallID !== 'string' || !input.parentCallID || input.parentCallID.length > 512 || input.parentCallID.includes('\0'))
        || input.phase === 'tool' && !['running', 'completed', 'error', 'cancelled'].includes(input.state)) throw error('capture_identity_mismatch', 400);
      const current = await session(input.sessionID, input.directory);
      const receipt = input.phase === 'tool' ? sessionChangeReceipt({ type: 'tool', tool: input.tool,
        state: { status: input.state, input: input.path ? { filePath: input.path } : {}, metadata: input.metadata } }) : null;
      await runtime.recordExecution({ directory: input.directory, sessionID: input.sessionID,
        messageID: input.messageID, userMessageID: input.userMessageID, parentID: current.parentID ?? null,
        callID: input.callID, parentCallID: input.parentCallID, phase: input.phase, state: input.state,
        tool: input.phase === 'stream-gap' ? 'task' : normalizeSessionChangeTool(input.tool), createdAt: input.createdAt, captureFailed: input.captureFailed === true, receipt });
      return { acknowledged: true };
    },
    observe(event, directory) {
      const sessionID = event?.properties?.part?.sessionID ?? event?.properties?.info?.id ?? event?.properties?.sessionID;
      const pending = observations.get(sessionID) ?? new Set();
      const work = observe(event, directory);
      pending.add(work); observations.set(sessionID, pending);
      const settled = () => { pending.delete(work); if (!pending.size) observations.delete(sessionID); };
      void work.then(settled, settled);
      return work;
    },
    async drain() {
      closing = true;
      await readPool.drain();
      await Promise.allSettled([...projections.values()].map(entry => entry.pending).filter(Boolean));
      projections.clear();
      while (observations.size) await Promise.allSettled([...observations.values()].flatMap((pending) => [...pending]));
      // A live process drains its change queues; with none (never started,
      // or failed) there is nothing queued in one, and none is started here.
      try { if (ledgerOwner.pid !== null) await runtime.drain(); } finally {
        // This host's share of the ledger process; the process ends with the last share.
        await runtime.close();
      }
    },
    async handleRequest(method, rawPath, body = {}, { projection = false } = {}) {
      const url = new URL(rawPath, 'http://session-changes.invalid');
      const match = url.pathname.replace(/^\/api(?=\/)/, '').match(/^\/(?:devryan|openchamber)\/session\/([^/]+)\/changes(?:\/(diff|undo|redo|preview))?$/);
      if (!match) return null;
      const [, rootSessionID, action] = match;
      const directory = url.searchParams.get('directory');
      try {
        if (method === 'GET' && action === 'diff') {
          await session(rootSessionID, directory);
          return { status: 200, body: await runtime.diff({ directory, rootSessionID,
            revision: url.searchParams.get('revision'), file: url.searchParams.get('file'), cursor: url.searchParams.get('cursor'), segment: url.searchParams.get('segment') }) };
        }
        if (method === 'GET' && !action && url.searchParams.has('revision')) {
          await session(rootSessionID, directory);
          return { status: 200, body: await runtime.summaryPage({ directory, rootSessionID,
            revision: url.searchParams.get('revision'), cursor: url.searchParams.get('cursor') }) };
        }
        if (method === 'POST' && action === 'preview' && (typeof body?.revision !== 'string'
          || !/^[a-f0-9]{64}$/.test(body.revision) || !['undo', 'redo'].includes(body?.action)
          || Object.keys(body).some(key => !['revision', 'action'].includes(key)))) throw error('invalid_restore_preview', 400);
        const sessions = await tree(rootSessionID, directory);
        if (method === 'GET' && !action || method === 'POST' && ['undo', 'redo', 'preview'].includes(action)) {
          const receiptStates = [];
          for (const entry of sessions) {
            receiptStates.push(await options.reconcileExecutionReceipts?.({ directory, sessionID: entry.id }));
          }
          const histories = [];
          for (const entry of sessions) {
            readContext.getStore()?.signal?.throwIfAborted();
            histories.push(await history(entry, directory));
          }
          let settleTimer;
          await Promise.race([Promise.allSettled(sessions.flatMap((entry) => [...(observations.get(entry.id) ?? [])])),
            new Promise((resolve) => { settleTimer = setTimeout(resolve, 20_000); })]).finally(() => clearTimeout(settleTimer));
          const firstUserMessageID = histories[0].first;
          // Calls whose confined command still runs (a background shell) have
          // no change record yet; they are reported as running, not missing.
          const activeCalls = [];
          for (const entry of sessions) {
            const calls = await options.activeExecutionCalls?.({ directory, sessionID: entry.id }) ?? [];
            if (!Array.isArray(calls)) throw error('capture_identity_mismatch', 503);
            for (const callID of calls) if (typeof callID === 'string' && callID) activeCalls.push({ sessionID: entry.id, callID });
          }
          const summary = await runtime.summarize({ directory, rootSessionID, sessions, firstUserMessageID, activeCalls,
            reverts: sessions.filter((entry) => entry.revert?.messageID).map((entry) => ({ sessionID: entry.id, messageID: entry.revert.messageID })),
            sessionCoverage: sessions.map((entry, index) => ({ sessionID: entry.id, reasons: [
              ...(entry.revert?.messageID ? ['native_revert_active'] : []),
              ...(!histories[index].complete ? ['history_pending'] : []),
              ...(receiptStates[index]?.reasons ?? []),
              ...(receiptStates[index]?.pending || observations.get(entry.id)?.size ? ['receipts_pending'] : []),
            ] })),
            coverageReasons: [...(sessions.some((entry) => entry.revert?.messageID) ? ['native_revert_active'] : []),
              ...(histories.some((entry) => !entry.complete) ? ['history_pending'] : []),
              ...receiptStates.flatMap((state) => state?.reasons ?? []),
              ...(receiptStates.some((state) => state?.pending) || sessions.some((entry) => observations.get(entry.id)?.size) ? ['receipts_pending'] : [])] });
          if (method === 'GET') return { status: 200, body: projection ? summary : await runtime.previewRestore({ directory, rootSessionID, summary }) };
          if (action === 'preview') {
            if (summary.revision !== body.revision || (summary.undone ? 'redo' : 'undo') !== body.action) throw error('summary_revision_changed');
            const preview = await runtime.previewRestore({ directory, rootSessionID, summary });
            if (!preview.restoreAvailable || !preview.restoreProof) throw error('restore_evidence_unavailable');
            return { status: 200, body: { revision: body.revision, action: body.action, restoreProof: preview.restoreProof } };
          }
          if (summary.revision !== body?.revision) throw error('summary_revision_changed');
        }
        if (method === 'POST' && ['undo', 'redo'].includes(action)) {
          if (typeof options.restoreOwned !== 'function') throw error('mutation_runtime_unsupported');
          const result = await runtime.restore({ directory, rootSessionID, revision: body?.revision, redo: action === 'redo', restoreProof: body?.restoreProof });
          return { status: 200, body: result };
        }
        return { status: 405, body: { code: 'method_not_allowed', error: 'Method not allowed' } };
      } catch (cause) {
        return { status: cause.status ?? 503, body: { code: cause.code ?? 'session_changes_unavailable', error: cause.code ?? 'Session changes unavailable' } };
      }
    },
  };
  const requestUnshared = host.handleRequest;
  host.handleRequest = async (method, rawPath, body = {}, context = {}) => {
    const url = new URL(rawPath, 'http://session-changes.invalid');
    const match = url.pathname.replace(/^\/api(?=\/)/, '').match(/^\/(?:devryan|openchamber)\/session\/([a-zA-Z0-9_-]+)\/changes(?:\/(diff|undo|redo|preview))?$/);
    if (!match) return requestUnshared(method, rawPath, body);
    try {
      const directory = url.searchParams.get('directory');
      if (!directory || !path.isAbsolute(directory)) throw error('invalid_change_directory', 400);
      const canonical = await fs.realpath(directory);
      const key = JSON.stringify([canonical, match[1]]);
      url.searchParams.set('directory', canonical);
      if (method === 'GET' && !match[2] && url.searchParams.get('summary') === '1' && !url.searchParams.has('revision')) {
        await session(match[1], canonical);
        context.signal?.throwIfAborted();
        let entry = projections.get(key);
        if (!entry) {
          // Only requested roots retain display projections; running refreshes are never evicted.
          if (projections.size >= 32) {
            const oldest = [...projections.values()].find(value => !value.pending);
            if (!oldest) throw error('reconciliation_busy', 503);
            projections.delete(oldest.key);
          }
          const refreshUrl = new URL(url); refreshUrl.searchParams.delete('summary');
          entry = { key, directory: canonical, rootSessionID: match[1], url: refreshUrl.pathname + refreshUrl.search, dirty: true };
          projections.set(key, entry);
        }
        if (!entry.pending && (entry.dirty || entry.failed || !entry.summary || Date.now() - entry.generatedAt > 5000)) refreshProjection(entry);
        return { status: 200, body: { ...projectedSummary(entry), directory } };
      }
      const run = () => method === 'POST' && match[2] === 'preview'
        ? readContext.run({ signal: context.signal }, () => requestUnshared(method, url.pathname + url.search, body))
        : requestUnshared(method, url.pathname + url.search, body);
      const result = method === 'GET' && !match[2] && !url.searchParams.has('revision')
        ? await readPool.run(key, signal => readContext.run({ signal }, run), context.signal)
        : await run();
      if (method === 'POST' && ['undo', 'redo'].includes(match[2])) invalidateProjections(canonical);
      // Reconciliation belongs to the canonical scope, but each response must
      // retain its caller's requested directory (including a symlink alias).
      return result?.status === 200 && result.body && Object.hasOwn(result.body, 'directory')
        ? { ...result, body: { ...result.body, directory } } : result;
    } catch (cause) {
      return { status: cause.status ?? 503, body: { code: cause.code ?? 'session_changes_unavailable', error: 'Session changes unavailable' } };
    }
  };
  return host;
}
