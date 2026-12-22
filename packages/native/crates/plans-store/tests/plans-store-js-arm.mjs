// The JavaScript arm of the plans-store differential: the product's
// packages/web/server/lib/plans/revisions.js, run under Electron's Node by
// tests/plans-store-differential.mjs, speaking the probe's protocol (one JSON
// request per line on stdin, one answer per line on stdout). Every call the
// storage core and its lock make on `fsApi` is recorded, as the probe records
// its `PlanFs`. Test-only.
import { closeSync, mkdirSync, openSync, renameSync, chmodSync, symlinkSync, unlinkSync, writeFileSync } from 'node:fs';
import fs from 'node:fs/promises';
import readline from 'node:readline';
import { readPlanRevision, resolveSessionPlanRevision, writePlanRevision } from '../../../../web/server/lib/plans/revisions.js';

/** A tagged input (see the probe's `input`). */
const input = (value) => {
  if (!Array.isArray(value)) return undefined;
  const [tag, item] = value;
  if (tag === 'null') return null;
  if (tag === 'b') return item;
  if (tag === 'n') return item === '-0' ? -0 : Number(item);
  if (tag === 's') return item;
  return undefined;
};

const outcomeOf = (error) => (error && typeof error.code === 'string' ? error.code : 'error');

/** `node:fs/promises` with each call written to `log` as `[call, args..., 'ok' | code]`. */
const recording = (log) => {
  const note = async (entry, action) => {
    try { const result = await action(); log.push([...entry, 'ok']); return result; }
    catch (error) { log.push([...entry, outcomeOf(error)]); throw error; }
  };
  const handle = (path, inner) => ({
    stat: () => note(['fh.stat', path], () => inner.stat()),
    readFile: (...args) => note(['fh.readFile', path], () => inner.readFile(...args)),
    writeFile: (...args) => note(['fh.writeFile', path], () => inner.writeFile(...args)),
    sync: () => note(['fh.sync', path], () => inner.sync()),
    close: () => note(['fh.close', path], () => inner.close()),
  });
  const mkdirArgs = (options) => (options === undefined ? 'default' : options.recursive ? `recursive:${options.mode}` : `mode:${options.mode}`);
  return {
    realpath: (path) => note(['realpath', path], () => fs.realpath(path)),
    lstat: (path) => note(['lstat', path], () => fs.lstat(path)),
    stat: (path) => note(['stat', path], () => fs.stat(path)),
    mkdir: (path, options) => note(['mkdir', path, mkdirArgs(options)], () => fs.mkdir(path, options)),
    open: async (path, flags, mode) => handle(path, await note(['open', path, String(flags), mode === undefined ? 'default' : String(mode)], () => fs.open(path, flags, mode))),
    rename: (from, to) => note(['rename', from, to], () => fs.rename(from, to)),
    unlink: (path) => note(['unlink', path], () => fs.unlink(path)),
    link: (from, to) => note(['link', from, to], () => fs.link(from, to)),
    readFile: (path, encoding) => note(['readFile', path, String(encoding)], () => fs.readFile(path, encoding)),
    rm: (path, options) => note(['rm', path, options?.force ? 'force' : 'plain'], () => fs.rm(path, options)),
    chmod: (path, mode) => note(['chmod', path, String(mode)], () => fs.chmod(path, mode)),
    readdir: (path, options) => note(['readdir', path], () => fs.readdir(path, options)),
  };
};

const errorValue = (error) => {
  const out = { message: String(error?.message), code: error?.code };
  for (const key of ['statusCode', 'version', 'errno', 'syscall', 'path', 'dest']) if (error?.[key] !== undefined) out[key] = error[key];
  return out;
};

const planError = (code, message, statusCode) => Object.assign(new Error(message), { code, ...(statusCode === null || statusCode === undefined ? {} : { statusCode }) });

/** The hook actions (see the probe's `run_action`), with `node:fs` outside `fsApi`. */
const runAction = async ([name, ...args]) => {
  const io = (action) => { try { action(); } catch (error) { throw planError('ACTION_FAILED', String(error.message), 500); } };
  switch (name) {
    case 'fail': throw planError(args[0], args[1], args[2]);
    case 'chmod': return io(() => chmodSync(args[0], args[1]));
    case 'rename': return io(() => renameSync(args[0], args[1]));
    case 'symlink': return io(() => symlinkSync(args[0], args[1]));
    case 'unlink': return io(() => unlinkSync(args[0]));
    case 'write': return io(() => writeFileSync(args[0], args[1]));
    case 'mkdir': return io(() => mkdirSync(args[0]));
    case 'sleep': return new Promise((resolve) => setTimeout(resolve, args[0]));
    case 'enter': {
      let fd;
      try { fd = openSync(args[0], 'wx'); } catch { throw planError('SERIALISATION_BROKEN', 'two writers inside the lock', 500); }
      closeSync(fd);
      await new Promise((resolve) => setTimeout(resolve, args[1]));
      return io(() => unlinkSync(args[0]));
    }
    case 'crash': process.kill(process.pid, 'SIGKILL'); return new Promise(() => {});
    default: throw planError('ACTION_UNKNOWN', String(name), 500);
  }
};

const hooksFor = (calls, stages) => {
  let next = 0;
  return {
    authorize: async () => { const actions = calls?.[next++] ?? []; for (const action of actions) await runAction(action); },
    observe: (mark) => stages.push({ stage: mark.stage, hold: mark.holdMs !== undefined, numbers: mark.elapsedMs >= 0 && mark.waitMs >= 0 }),
  };
};

const contend = async ({ revision, count, marker, label }) => {
  let done = 0; let conflicts = 0; const failures = [];
  while (done < count && failures.length === 0) {
    let current;
    try { current = await readPlanRevision(revision); } catch (error) { failures.push(errorValue(error)); break; }
    const enter = ['enter', marker, 2];
    const { authorize } = hooksFor([[enter], [enter]], []);
    try {
      await writePlanRevision(revision, { text: `${current.content}${label}-${done}\n`, expectedVersion: current.version, authorize });
      done += 1;
    } catch (error) {
      if (error?.code === 'plan_version_conflict') conflicts += 1; else failures.push(errorValue(error));
    }
  }
  return { done, conflicts, failures };
};

const answer = async (request) => {
  const out = { id: request.id };
  const log = [];
  const fsApi = recording(log);
  try {
    if (request.op === 'resolve') {
      const fields = request.input ?? {};
      out.result = await resolveSessionPlanRevision({ dataDirectory: input(fields.dataDirectory), directory: input(fields.directory),
        sessionCreated: input(fields.sessionCreated), sessionSlug: input(fields.sessionSlug), sourceMessageID: input(fields.sourceMessageID) });
    } else if (request.op === 'read') {
      out.result = await readPlanRevision(request.revision, { fsApi });
    } else if (request.op === 'write') {
      const stages = [];
      const { authorize, observe } = hooksFor(request.hooks, stages);
      try {
        out.result = await writePlanRevision(request.revision, { text: input(request.text), expectedVersion: input(request.expectedVersion),
          create: request.create === true, authorize, observe, fsApi });
      } finally { out.stages = stages; }
    } else if (request.op === 'contend') {
      out.result = await contend(request);
    } else if (request.op === 'pid') {
      out.result = process.pid;
    } else {
      throw planError('OP_UNKNOWN', String(request.op), 500);
    }
  } catch (error) {
    out.error = errorValue(error);
  }
  out.trace = log;
  return out;
};

const lines = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
let queue = Promise.resolve();
lines.on('line', (line) => {
  if (!line.trim()) return;
  queue = queue.then(async () => { process.stdout.write(`${JSON.stringify(await answer(JSON.parse(line)))}\n`); });
});
