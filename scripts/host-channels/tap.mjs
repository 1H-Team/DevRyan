// The host-channel tap (X5-0, harness H1 of research file 38 §4.3): a Node
// preload (`node --import=<this file>`) that records, without changing what
// the server does, every exchange between the web server and the OpenCode host
// on the five channels the server drives (research file 27 §2):
//
//   stdio    the controller's stdio pair: the boot record and commands written
//            to its stdin (A, B, Claude requests B′), every line it writes to
//            stdout (`bound`, replies, Claude frames: A′, B′)
//   http     loopback HTTP requests to a controller's bound URL (C), with their
//            permit and grant headers and the answer
//   events   the controller's event stream (D): each SSE event, in order
//   bridge   host-to-server RPC calls on the private host (E): method, params,
//            status, answer and duration
//   writer   the writer protocol (F): each writer process's request and frames,
//            every other confined spawn under the launcher, each SQL statement
//            run on an OpenCode database with its rows, and the file contracts
//            of each bundle a controller starts on (digests at start and exit)
//
// It is inert unless DEVRYAN_HOST_CHANNEL_TAP (or `?setup=` on this module's
// URL, which a forked child inherits with `--import`) names its setup file
// (JSON, written by the recorder inside its run root: `{ "v": 1, "outDir":
// <absolute private directory>, "isolationRoot": <the guard's root> }`), and
// it refuses (patches and writes nothing, one line on stderr) unless that
// isolation root carries a live marker and the process's home is no real home
// (readSetup). Nothing it records leaves the run's scratch; tokens are written
// as they are and the comparer masks them.
//
// Record format: <outDir>/tap-<pid>.ndjson, created exclusively, one JSON
// object per line; every line has `seq` (from 1), `t` (ms since the tap
// armed, performance.now) and `w` (Date.now()). The first line is
// `{ kind: 'tap', format, pid, node, argv, armed: [channels], sql: [drivers] }`;
// the last, written when the process exits, `{ kind: 'end', counts }` with the
// number of records per channel. Every other line has `channel` and `kind`:
//   stdio   spawn {lane, mode, argv, pid} | in {lane, line} | out {lane, line} | exit {lane, code, signal}
//   writer  spawn {lane, mode, argv, pid} | in | out | exit (as stdio) | helper {argv, pid}
//           | sql {db, method, sql, params, rows | result | error} | file {bundle, phase, files}
//   http    request {lane, method, path, headers, body} | response {lane, status, headers, body} | error {lane, error}
//   events  open {lane, path, headers} | event {lane, event, id, data} | close {lane, error}
//   bridge  call {lane, port, method, params, status, response, durationMs}
// `line` is the parsed JSON of a whole line (or `{ text }` when it is not JSON).
//
// How it observes, and why each is behaviour-preserving:
// - Spawns: ChildProcess.prototype.spawn is wrapped (the call and its result
//   unchanged); after it returns, for a controller or writer child the
//   instance's stdin `write`/`end` are wrapped and its stdout's `push` (what
//   the pipe's reader calls with each chunk) is wrapped, so the product's own
//   reads see the same chunks in the same order. An `exit` listener records
//   the exit.
// - HTTP and events: the undici diagnostics channels (create, bodyChunkSent,
//   headers, bodyChunkReceived, trailers, error), for origins a `bound` frame
//   named. Nothing is added to the request.
// - Bridge: the http.server.request.start and http.server.response.finish
//   channels for sockets whose local port a boot record named as its bridge;
//   the request's `push` and the response's `write`/`end` are wrapped on the
//   instance to copy bodies.
// - SQL: node:sqlite's DatabaseSync.prototype.prepare/exec and
//   StatementSync.prototype.all/get/run/iterate, and better-sqlite3's
//   Database.prototype.prepare/exec when the product loads it; only databases
//   named `opencode.db` are recorded.
// - Writes are buffered and flushed with writeSync every 50 ms and at exit.
import childProcess from 'node:child_process';
import crypto from 'node:crypto';
import dc from 'node:diagnostics_channel';
import fs from 'node:fs';
import Module, { createRequire } from 'node:module';
import path from 'node:path';
import { performance } from 'node:perf_hooks';
import os from 'node:os';
import { ISOLATION_ROOT_VARIABLE, inside, readIsolationMarker, realDataRoots } from '../test-isolation-check.mjs';

export const TAP_SETUP_VARIABLE = 'DEVRYAN_HOST_CHANNEL_TAP';
export const TAP_FORMAT = 1;
export const CHANNELS = Object.freeze(['stdio', 'http', 'events', 'bridge', 'writer']);
const TAP_KEY = Symbol.for('devryan.host-channel-tap');
const CONTROLLER = 'DevRyan-native-controller';
const WRITER = 'DevRyan-native-writer';
const LAUNCHER = 'DevRyan-execution-darwin-arm64';
// Bundle contract files (research file 27 §2.2), relative to the bundle root, then to the control root.
const BUNDLE_FILES = Object.freeze(['descriptor.json', 'prepared.json', 'host-operations.json', 'sources/migration.json', 'sources/clone.json',
  'config/reviewed-native.json', 'config/reviewed-plugins.json']);
const CONTROL_FILES = Object.freeze(['selection.json', 'rebind/intent.json']);

const inert = Object.freeze({ armed: false, file: null, flush() {} });

/**
 * What this process should do: `null` when no setup is named (the product's own
 * path: nothing is patched), `{ refused }` when one is named but this process is
 * not a test-isolated one (nothing is patched or written), else `{ setup }`.
 * The setup is named by DEVRYAN_HOST_CHANNEL_TAP or, for a child the product
 * forks (fork passes the parent's `--import` on, but a launch environment
 * built from platform keys drops the variable), by `?setup=` on this module's
 * URL. Recording needs the isolation marker the setup names (its run is alive)
 * and a home that is neither a real home of that marker nor inside one's
 * DevRyan, OpenCode or Electron folders.
 */
export function readSetup({ env = process.env, url = import.meta.url, home = os.homedir() } = {}) {
  const named = env[TAP_SETUP_VARIABLE] || new URL(url).searchParams.get('setup') || '';
  if (named === '') return null;
  const refuse = (reason) => ({ refused: reason });
  if (!path.isAbsolute(named)) return refuse('the setup is not an absolute path');
  let setup;
  try {
    const stat = fs.lstatSync(named);
    if (!stat.isFile() || stat.isSymbolicLink()) return refuse('the setup is not a regular file');
    setup = JSON.parse(fs.readFileSync(named, 'utf8'));
  } catch (error) { return refuse(`the setup cannot be read (${error.code ?? error.message})`); }
  if (setup?.v !== 1) return refuse(`setup version ${setup?.v} is not 1`);
  const marker = typeof setup.isolationRoot === 'string' ? readIsolationMarker({ [ISOLATION_ROOT_VARIABLE]: setup.isolationRoot }) : null;
  if (!marker) return refuse('the setup names no live test isolation root');
  const ownHome = path.resolve(env.HOME || home);
  for (const real of marker.realHomes) {
    if (ownHome === path.resolve(real) || inside(path.resolve(real), ownHome)) return refuse(`the home ${ownHome} is a real home`);
    if (realDataRoots(real).some((data) => inside(ownHome, data))) return refuse(`the home ${ownHome} is inside a real DevRyan or OpenCode folder`);
  }
  if (typeof setup.outDir !== 'string' || !path.isAbsolute(setup.outDir)) return refuse('outDir is not an absolute path');
  try {
    const out = fs.lstatSync(setup.outDir);
    if (!out.isDirectory() || out.isSymbolicLink() || (out.mode & 0o077) !== 0 || fs.realpathSync(setup.outDir) !== setup.outDir) return refuse('outDir is not a private canonical directory');
  } catch (error) { return refuse(`outDir cannot be checked (${error.code})`); }
  return { setup };
}

const toBuffer = (chunk, encoding) => {
  if (chunk === null || chunk === undefined) return null;
  if (Buffer.isBuffer(chunk)) return chunk;
  if (typeof chunk === 'string') return Buffer.from(chunk, typeof encoding === 'string' && Buffer.isEncoding(encoding) ? encoding : 'utf8');
  if (ArrayBuffer.isView(chunk)) return Buffer.from(chunk.buffer, chunk.byteOffset, chunk.byteLength);
  return null;
};
const parseLine = (text) => { try { return JSON.parse(text); } catch { return { text }; } };
const safe = (work) => { try { return work(); } catch { return undefined; } };
/** JSON-safe copy of SQL values (bigint as text, bytes as base64). */
const plain = (value) => {
  if (typeof value === 'bigint') return { bigint: value.toString() };
  if (value instanceof Uint8Array) return { base64: Buffer.from(value).toString('base64') };
  if (Array.isArray(value)) return value.map(plain);
  if (value && typeof value === 'object') return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, plain(item)]));
  return value === undefined ? null : value;
};

function arm(setup) {
  const started = performance.now();
  const file = path.join(setup.outDir, `tap-${process.pid}.ndjson`);
  const fd = fs.openSync(file, fs.constants.O_WRONLY | fs.constants.O_CREAT | fs.constants.O_EXCL | fs.constants.O_NOFOLLOW, 0o600);
  let pending = [];
  let seq = 0;
  let closed = false;
  const counts = Object.fromEntries(CHANNELS.map((channel) => [channel, 0]));
  const flush = () => {
    if (!pending.length) return;
    const text = pending.join('');
    pending = [];
    try { fs.writeSync(fd, text); } catch { /* the run root was removed: nothing more to keep */ }
  };
  const write = (record) => {
    if (closed) return;
    seq += 1;
    if (record.channel) counts[record.channel] += 1;
    let line;
    try { line = JSON.stringify({ seq, t: Math.round((performance.now() - started) * 1000) / 1000, w: Date.now(), ...record }); }
    catch (error) { line = JSON.stringify({ seq, t: 0, w: Date.now(), channel: record.channel, kind: 'unrecordable', error: String(error?.message ?? error) }); }
    pending.push(`${line}\n`);
    if (pending.length >= 512) flush();
  };
  const timer = setInterval(flush, 50);
  timer.unref();
  const sqlDrivers = [];
  process.on('exit', () => { write({ kind: 'end', counts: { ...counts } }); closed = true; flush(); safe(() => fs.closeSync(fd)); });

  // ------------------------------------------------------------------ what the boot records taught
  const controllerOrigins = new Map(); // origin -> controller lane
  const bridgePorts = new Map(); // port -> controller lane
  const laneCount = { controller: 0, writer: 0, http: 0, events: 0, bridge: 0 };
  const nextLane = (kind) => { laneCount[kind] += 1; return `${kind[0]}${laneCount[kind]}`; };

  // ------------------------------------------------------------------ file contracts
  const digestOf = async (absolute) => {
    try {
      const bytes = await fs.promises.readFile(absolute);
      return { size: bytes.length, sha256: crypto.createHash('sha256').update(bytes).digest('hex') };
    } catch (error) { return { absent: error.code ?? 'error' }; }
  };
  const snapshotFiles = (lane, boot, phase) => {
    const bundleRoot = path.dirname(path.dirname(boot.databasePath));
    const controlRoot = path.basename(path.dirname(bundleRoot)) === 'bundles' ? path.dirname(path.dirname(bundleRoot)) : null;
    void (async () => {
      const files = {};
      for (const name of BUNDLE_FILES) files[name] = await digestOf(path.join(bundleRoot, name));
      if (controlRoot) for (const name of CONTROL_FILES) files[`control/${name}`] = await digestOf(path.join(controlRoot, name));
      if (boot.globals?.state) files['state/managed-opencode-processes.json'] = await digestOf(path.join(boot.globals.state, 'managed-opencode-processes.json'));
      write({ channel: 'writer', kind: 'file', lane, bundle: bundleRoot, phase, files });
    })();
  };

  // ------------------------------------------------------------------ stdio and writer children
  const lineSplitter = (onLine) => {
    let rest = '';
    return (text) => {
      rest += text;
      let at = rest.indexOf('\n');
      while (at !== -1) { const line = rest.slice(0, at); rest = rest.slice(at + 1); if (line.length) onLine(line); at = rest.indexOf('\n'); }
    };
  };
  const observeChild = (child, argv) => {
    const controllerAt = argv.findIndex((arg) => path.basename(String(arg)) === CONTROLLER);
    const writerAt = argv.findIndex((arg) => path.basename(String(arg)) === WRITER);
    if (controllerAt === -1 && writerAt === -1) {
      if (argv.some((arg) => path.basename(String(arg)) === LAUNCHER)) write({ channel: 'writer', kind: 'helper', argv, pid: child.pid ?? null });
      return;
    }
    const channel = controllerAt !== -1 ? 'stdio' : 'writer';
    const lane = nextLane(channel === 'stdio' ? 'controller' : 'writer');
    const after = argv.slice((controllerAt !== -1 ? controllerAt : writerAt) + 1);
    const mode = channel === 'stdio' ? (after[0] === 'serve' ? 'serve' : after.find((arg) => String(arg).startsWith('--')) ?? 'none') : (after.find((arg) => String(arg).startsWith('--')) ?? 'tool');
    write({ channel, kind: 'spawn', lane, mode, argv, pid: child.pid ?? null });
    let boot = null;
    const onIn = lineSplitter((text) => {
      const line = parseLine(text);
      if (channel === 'stdio' && !boot && line?.type === 'boot') {
        boot = line;
        const port = safe(() => Number(new URL(line.bridge.url).port));
        if (port) bridgePorts.set(port, lane);
        snapshotFiles(lane, line, 'start');
      }
      write({ channel, kind: 'in', lane, line });
    });
    const onOut = lineSplitter((text) => {
      const line = parseLine(text);
      if (channel === 'stdio' && line?.type === 'bound' && typeof line.url === 'string') {
        const origin = safe(() => new URL(line.url).origin);
        if (origin) controllerOrigins.set(origin, lane);
      }
      write({ channel, kind: 'out', lane, line });
    });
    const stdin = child.stdin;
    if (stdin) {
      const decoder = new TextDecoder();
      const originalWrite = stdin.write;
      const originalEnd = stdin.end;
      stdin.write = function write(...args) {
        const [chunk, encoding] = args;
        const bytes = safe(() => toBuffer(chunk, encoding));
        if (bytes) safe(() => onIn(decoder.decode(bytes, { stream: true })));
        return originalWrite.apply(this, args);
      };
      stdin.end = function end(...args) {
        const [chunk, encoding] = args;
        const bytes = typeof chunk === 'function' ? null : safe(() => toBuffer(chunk, encoding));
        if (bytes) safe(() => onIn(decoder.decode(bytes, { stream: true })));
        return originalEnd.apply(this, args);
      };
    }
    const stdout = child.stdout;
    if (stdout) {
      const decoder = new TextDecoder();
      const originalPush = stdout.push;
      stdout.push = function push(...args) {
        const [chunk, encoding] = args;
        const bytes = safe(() => toBuffer(chunk, encoding));
        if (bytes) safe(() => onOut(decoder.decode(bytes, { stream: true })));
        return originalPush.apply(this, args);
      };
    }
    child.on('exit', (code, signal) => {
      write({ channel, kind: 'exit', lane, code, signal });
      if (boot) snapshotFiles(lane, boot, 'exit');
    });
  };
  const ChildProcess = childProcess.ChildProcess;
  const originalSpawn = ChildProcess.prototype.spawn;
  ChildProcess.prototype.spawn = function spawn(...args) {
    const [options] = args;
    const result = originalSpawn.apply(this, args);
    safe(() => observeChild(this, Array.isArray(options?.args) ? options.args.map(String) : [String(options?.file ?? '')]));
    return result;
  };

  // ------------------------------------------------------------------ http (C) and events (D)
  const pairsOf = (headers) => {
    if (Array.isArray(headers)) { const out = []; for (let index = 0; index + 1 < headers.length; index += 2) out.push([String(headers[index]).toLowerCase(), Buffer.isBuffer(headers[index + 1]) ? headers[index + 1].toString('latin1') : String(headers[index + 1])]); return out; }
    if (typeof headers === 'string') return headers.split('\r\n').filter(Boolean).map((line) => { const at = line.indexOf(':'); return [line.slice(0, at).toLowerCase(), line.slice(at + 1).trim()]; });
    return [];
  };
  const outbound = new WeakMap();
  const isEventStream = (requestPath) => /^\/(?:api\/)?(?:global\/)?event(?:\?|$)/.test(requestPath);
  dc.subscribe('undici:request:create', ({ request }) => {
    const owner = controllerOrigins.get(request.origin);
    if (!owner) return;
    const events = isEventStream(request.path);
    const entry = { owner, events, lane: nextLane(events ? 'events' : 'http'), method: request.method, path: request.path, headers: pairsOf(request.headers), body: [], answer: [], decoder: new TextDecoder(), rest: '' };
    outbound.set(request, entry);
    if (events) {
      write({ channel: 'events', kind: 'open', lane: entry.lane, controller: owner, path: request.path, headers: entry.headers });
      let block = [];
      const blockEnd = () => {
        const fields = { event: null, id: null, data: [] };
        for (const line of block) {
          if (line.startsWith(':')) continue;
          const at = line.indexOf(':');
          const name = at === -1 ? line : line.slice(0, at);
          const value = at === -1 ? '' : line.slice(at + 1).replace(/^ /, '');
          if (name === 'data') fields.data.push(value);
          else if (name === 'event') fields.event = value;
          else if (name === 'id') fields.id = value;
        }
        block = [];
        if (!fields.data.length && fields.event === null) return;
        write({ channel: 'events', kind: 'event', lane: entry.lane, event: fields.event, id: fields.id, data: parseLine(fields.data.join('\n')) });
      };
      // An SSE event ends at a blank line: split on lines, close the block on an empty one.
      entry.feed = (text) => {
        let rest = entry.rest + text;
        let at = rest.indexOf('\n');
        while (at !== -1) {
          const line = rest.slice(0, at).replace(/\r$/, '');
          rest = rest.slice(at + 1);
          if (line === '') blockEnd(); else block.push(line);
          at = rest.indexOf('\n');
        }
        entry.rest = rest;
      };
    }
  });
  dc.subscribe('undici:request:bodyChunkSent', ({ request, chunk }) => {
    const entry = outbound.get(request);
    const bytes = entry && toBuffer(chunk);
    if (bytes) entry.body.push(bytes);
  });
  dc.subscribe('undici:request:headers', ({ request, response }) => {
    const entry = outbound.get(request);
    if (!entry) return;
    entry.status = response?.statusCode ?? null;
    entry.responseHeaders = pairsOf(response?.headers);
    if (!entry.events) write({ channel: 'http', kind: 'request', lane: entry.lane, controller: entry.owner, method: entry.method, path: entry.path, headers: entry.headers, body: Buffer.concat(entry.body).toString('utf8') });
  });
  dc.subscribe('undici:request:bodyChunkReceived', ({ request, chunk }) => {
    const entry = outbound.get(request);
    const bytes = entry && toBuffer(chunk);
    if (!bytes) return;
    if (entry.events) entry.feed(entry.decoder.decode(bytes, { stream: true }));
    else entry.answer.push(bytes);
  });
  const finish = (request, error) => {
    const entry = outbound.get(request);
    if (!entry || entry.done) return;
    entry.done = true;
    if (entry.events) { write({ channel: 'events', kind: 'close', lane: entry.lane, error: error ?? null }); return; }
    if (entry.status === undefined) write({ channel: 'http', kind: 'request', lane: entry.lane, controller: entry.owner, method: entry.method, path: entry.path, headers: entry.headers, body: Buffer.concat(entry.body).toString('utf8') });
    if (error) write({ channel: 'http', kind: 'error', lane: entry.lane, error });
    else write({ channel: 'http', kind: 'response', lane: entry.lane, status: entry.status, headers: entry.responseHeaders, body: Buffer.concat(entry.answer).toString('utf8') });
  };
  dc.subscribe('undici:request:trailers', ({ request }) => finish(request));
  dc.subscribe('undici:request:error', ({ request, error }) => finish(request, String(error?.code ?? error?.name ?? error?.message ?? error)));

  // ------------------------------------------------------------------ bridge (E)
  const bridgeCalls = new WeakMap();
  dc.subscribe('http.server.request.start', ({ request, response, socket }) => {
    const port = socket?.localPort;
    const owner = bridgePorts.get(port);
    if (!owner) return;
    const call = { lane: nextLane('bridge'), owner, port, t0: performance.now(), body: [], answer: [] };
    bridgeCalls.set(response, call);
    const originalPush = request.push;
    request.push = function push(...args) {
      const [chunk, encoding] = args;
      const bytes = safe(() => toBuffer(chunk, encoding));
      if (bytes) call.body.push(bytes);
      return originalPush.apply(this, args);
    };
    const originalWrite = response.write;
    response.write = function write(...args) {
      const [chunk, encoding] = args;
      const bytes = typeof chunk === 'function' ? null : safe(() => toBuffer(chunk, encoding));
      if (bytes) call.answer.push(bytes);
      return originalWrite.apply(this, args);
    };
    const originalEnd = response.end;
    response.end = function end(...args) {
      const [chunk, encoding] = args;
      const bytes = typeof chunk === 'function' ? null : safe(() => toBuffer(chunk, encoding));
      if (bytes) call.answer.push(bytes);
      return originalEnd.apply(this, args);
    };
  });
  dc.subscribe('http.server.response.finish', ({ response }) => {
    const call = bridgeCalls.get(response);
    if (!call) return;
    bridgeCalls.delete(response);
    const body = parseLine(Buffer.concat(call.body).toString('utf8'));
    write({ channel: 'bridge', kind: 'call', lane: call.lane, controller: call.owner, port: call.port, method: typeof body?.method === 'string' ? body.method : null,
      params: body?.params ?? null, request: body?.method === undefined ? body : undefined, status: response.statusCode,
      response: parseLine(Buffer.concat(call.answer).toString('utf8')), durationMs: Math.round((performance.now() - call.t0) * 1000) / 1000 });
  });

  // ------------------------------------------------------------------ SQL on opencode.db
  const recordedDatabase = (location) => typeof location === 'string' && path.basename(location) === 'opencode.db';
  const statementDatabase = new WeakMap();
  const wrapStatementMethods = (prototype, driver, sourceOf) => {
    for (const method of ['all', 'get', 'run', 'iterate']) {
      const original = prototype[method];
      if (typeof original !== 'function') continue;
      prototype[method] = { [method](...args) {
        const db = statementDatabase.get(this);
        if (!db) return original.apply(this, args);
        const record = { channel: 'writer', kind: 'sql', driver, db, method, sql: safe(() => sourceOf(this)) ?? null, params: plain(args) };
        let result;
        try { result = original.apply(this, args); }
        catch (error) { write({ ...record, error: String(error?.code ?? error?.message ?? error) }); throw error; }
        if (method === 'iterate') write({ ...record, rows: 'iterator' });
        else if (method === 'run') write({ ...record, result: plain(result) });
        else write({ ...record, rows: plain(result) });
        return result;
      } }[method];
    }
  };
  const sqlite = safe(() => createRequire(import.meta.url)('node:sqlite'));
  if (sqlite?.DatabaseSync && sqlite?.StatementSync) {
    sqlDrivers.push('node:sqlite');
    const { DatabaseSync, StatementSync } = sqlite;
    const originalPrepare = DatabaseSync.prototype.prepare;
    DatabaseSync.prototype.prepare = function prepare(...args) {
      const statement = originalPrepare.apply(this, args);
      const location = safe(() => this.location());
      if (recordedDatabase(location)) statementDatabase.set(statement, location);
      return statement;
    };
    const originalExec = DatabaseSync.prototype.exec;
    DatabaseSync.prototype.exec = function exec(...args) {
      const location = safe(() => this.location());
      if (recordedDatabase(location)) write({ channel: 'writer', kind: 'sql', driver: 'node:sqlite', db: location, method: 'exec', sql: String(args[0]), params: [] });
      return originalExec.apply(this, args);
    };
    wrapStatementMethods(StatementSync.prototype, 'node:sqlite', (statement) => statement.sourceSQL);
  }
  // better-sqlite3 is wrapped when the product loads it (never loaded here).
  const originalLoad = Module._load;
  let betterWrapped = false;
  Module._load = function _load(request, ...rest) {
    const loaded = originalLoad.call(this, request, ...rest);
    if (!betterWrapped && request === 'better-sqlite3' && typeof loaded === 'function' && loaded.prototype?.prepare) {
      betterWrapped = true;
      safe(() => {
        sqlDrivers.push('better-sqlite3');
        const originalPrepare = loaded.prototype.prepare;
        let statementPrototype = null;
        loaded.prototype.prepare = function prepare(...args) {
          const statement = originalPrepare.apply(this, args);
          if (recordedDatabase(this.name)) {
            statementDatabase.set(statement, this.name);
            if (!statementPrototype) { statementPrototype = Object.getPrototypeOf(statement); wrapStatementMethods(statementPrototype, 'better-sqlite3', (item) => item.source); }
          }
          return statement;
        };
        const originalExec = loaded.prototype.exec;
        loaded.prototype.exec = function exec(...args) {
          if (recordedDatabase(this.name)) write({ channel: 'writer', kind: 'sql', driver: 'better-sqlite3', db: this.name, method: 'exec', sql: String(args[0]), params: [] });
          return originalExec.apply(this, args);
        };
      });
    }
    return loaded;
  };

  // The header is the first line (nothing is recorded while the tap arms): what this process armed.
  write({ kind: 'tap', format: TAP_FORMAT, pid: process.pid, node: process.version, argv: process.argv.slice(1), armed: [...CHANNELS], sql: [...sqlDrivers] });
  return { armed: true, file, flush };
}

function start() {
  const decision = readSetup();
  if (!decision) return inert;
  if (decision.refused) {
    process.stderr.write(`[host-channel tap] not recording in process ${process.pid}: ${decision.refused}\n`);
    return Object.freeze({ ...inert, refused: decision.refused });
  }
  return arm(decision.setup);
}
export const tap = globalThis[TAP_KEY] ?? (globalThis[TAP_KEY] = start());
