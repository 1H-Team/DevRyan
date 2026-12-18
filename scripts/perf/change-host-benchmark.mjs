#!/usr/bin/env node
// Speed and memory of the session change runtime through the product host
// (createSessionChangeHost), plan packages X2d-4 and X2d-4b: the host of a
// reference commit (`--parent`, its harness-runtime and shared-runtime
// exported with `git archive` into the run root: the JavaScript change
// runtime in the host's process) against the host of this checkout
// (devryan-ledger's change service, the binary from the packaged location,
// `node scripts/build-ledger-native.mjs --package`). Arms alternate (the
// order flips every round), each run is a fresh process on Electron's Node
// (the product's runtime) with fresh storage, HOME and Git configuration,
// and the load average is recorded before and after every run. Run it alone
// on the machine (`HEAVY_EXCLUSIVE=1` through the heavy-slot queue).
//
// Per run:
// - summary: a 2,000-operation session (1,999 exact receipts, 5 edits of each
//   of 400 files in publication order, and one large file) recorded in
//   batches of 100; the summary route (`GET /changes`: the host's history
//   reads against a fixture OpenCode, `summarize`, `previewRestore`) first
//   and `--route-warm` times warm; every 64 KiB page of the large file's diff
//   through the diff route, three passes;
// - capture: `begin`/`finish` (the plugin's before/after of a shell call) on
//   each of `--checkouts` checkouts of `--paths` committed paths, the first
//   capture of each (cold: every file hashed) and `--capture-warm` warm
//   captures of one edited file. The checkouts are made once per bench and
//   shared by the runs; each run's storage is new, so every first capture is
//   cold. The size is chosen to finish well inside the 30 s capture deadline
//   on both arms (a judged capture sample of 29 s or more fails the verdict:
//   it would time the deadline). A shell capture's summary is `partial` by
//   design (`unverified_tool_changes`), so coverage is not a failure here;
// - information (not judged): the same on one checkout of `--info-paths`
//   paths, which reaches the capture deadline on both arms (coverage partial),
//   so its rows time the deadline more than the work.
// Memory is sampled from outside (ps, every 100 ms): the run's process plus
// its devryan-ledger children, peak.
//
// The verdict judges every time row except the information rows: native
// median and p90 at or below the JavaScript arm's, and peak RSS not heavier.
// Exit 0 when the run completed (whatever the verdict), 1 on a failure. The
// run root lives under the OS temp dir and is removed on pass, failure and
// interrupt.
//
//   node scripts/perf/change-host-benchmark.mjs --parent <commit> [--rounds 4] [--route-warm 3]
//     [--checkouts 4] [--paths 5000] [--capture-warm 3] [--info-paths 50000] [--info-warm 1]
//     [--phases summary,capture,info] [--out <report.json>]
//     [--arms js,native] [--marks]   (one arm, phase marks on stderr: for a profiler attached from outside)
//     [--dry-run]   (print the parsed options and exit 0 before any work)
import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const quantile = (values, q) => {
  const sorted = [...values].sort((a, b) => a - b);
  if (!sorted.length) return NaN;
  const at = (sorted.length - 1) * q, low = Math.floor(at), high = Math.ceil(at);
  return sorted[low] + (sorted[high] - sorted[low]) * (at - low);
};
const makeCheckout = (directory, paths) => {
  fs.mkdirSync(directory, { recursive: true });
  execFileSync('git', ['init', '-q', directory]);
  const folders = Math.max(1, Math.round(paths / 100));
  for (let index = 0; index < paths; index += 1) {
    const dir = path.join(directory, `d${index % folders}`);
    if (index < folders) fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(path.join(dir, `f${Math.floor(index / folders)}.txt`), `checkout file ${index}\n`);
  }
  execFileSync('git', ['-C', directory, 'add', '-A']);
  execFileSync('git', ['-C', directory, '-c', 'user.name=bench', '-c', 'user.email=bench@example.invalid', 'commit', '-qm', 'checkout']);
  execFileSync('git', ['-C', directory, 'status', '--porcelain']);
};

if (process.env.CHANGE_BENCH_CHILD) {
  // ---------------------------------------------------------------- one run
  const config = JSON.parse(process.env.CHANGE_BENCH_CHILD);
  const lib = path.join(config.armRepo, 'packages/harness-runtime/lib');
  const alive = setInterval(() => {}, 1000);
  const { createSessionChangeHost } = await import(pathToFileURL(path.join(lib, 'session-changes-host.js')).href);
  const { createNativeConsumerFixture } = await import(pathToFileURL(path.join(repo, 'packages/web/server/lib/opencode/test-native-consumer-client.js')).href);
  const time = async (action) => { const started = performance.now(); const value = await action(); return { ms: performance.now() - started, value }; };
  const user = { info: { id: 'user_1', role: 'user', time: { created: 1 } }, parts: [] };
  const assistant = (callID, tool, input) => ({ info: { id: `msg_${callID}`, parentID: 'user_1', role: 'assistant', time: { created: 2 } },
    parts: [{ id: `part_${callID}`, type: 'tool', callID, tool, state: { status: 'completed', input } }] });
  const histories = new Map(), sessions = new Map();
  const host = createSessionChangeHost({ dataDirectory: path.join(config.root, 'data'),
    openCodeClient: createNativeConsumerFixture({ readFixture: async (raw) => {
      const url = new URL(raw);
      if (url.pathname === '/session/status') return new Response('{}');
      const id = url.pathname.split('/')[2];
      if (url.pathname.endsWith('/message')) return new Response(JSON.stringify(histories.get(id)));
      if (url.pathname.endsWith('/children')) return new Response('[]');
      return new Response(JSON.stringify({ id, directory: sessions.get(id) }));
    } }) });
  const endpoint = (sessionID, action = '') => `/api/devryan/session/${sessionID}/changes${action}?directory=${encodeURIComponent(sessions.get(sessionID))}`;
  const result = {};
  // Phase marks on stderr, for a profiler attached from outside.
  const mark = (name) => { if (config.marks) process.stderr.write(`[change-bench] ${name} pid ${process.pid}\n`); };
  if (config.phases.includes('summary')) {
    const project = path.join(config.root, 'project');
    fs.mkdirSync(project, { recursive: true });
    execFileSync('git', ['init', '-q', project]);
    histories.set('ses_sum', [user]); sessions.set('ses_sum', project);
    const FILES = 400;
    const text = (file, version) => `file ${file} version ${version}\n${'line\n'.repeat(file % 7)}`;
    const bigAfter = Array.from({ length: 20_000 }, (_, line) => `big line ${line} ${'z'.repeat(48)}\n`).join('');
    const receipts = [];
    for (let index = 0; index < 1_999; index += 1) {
      const file = index % FILES, edit = Math.floor(index / FILES);
      receipts.push({ path: `src/f${file}.txt`, before: edit === 0 ? null : text(file, edit - 1), after: text(file, edit) });
    }
    receipts.push({ path: 'big.txt', before: null, after: bigAfter });
    const finalVersion = new Map();
    for (const file of receipts) finalVersion.set(file.path, file.after);
    fs.mkdirSync(path.join(project, 'src'), { recursive: true });
    for (const [file, content] of finalVersion) fs.writeFileSync(path.join(project, file), content);
    await host.plugin({ action: 'message', sessionID: 'ses_sum', directory: project, userMessageID: 'user_1' });
    result.record = [];
    for (let at = 0; at < receipts.length; at += 100) {
      const batch = receipts.slice(at, at + 100).map((file, offset) => {
        const callID = `call_${at + offset}`;
        histories.get('ses_sum').push(assistant(callID, 'write', { filePath: file.path }));
        return { directory: project, sessionID: 'ses_sum', userMessageID: 'user_1', messageID: `msg_${callID}`, callID,
          source: 'opencode', tool: 'write', files: [file] };
      });
      result.record.push((await time(() => host.recordReceipts(batch))).ms);
    }
    result.routeRows = [];
    let revision = null;
    mark('route');
    for (let round = 0; round <= config.routeWarm; round += 1) {
      if (round === 1) mark('route-warm');
      const route = await time(() => host.handleRequest('GET', endpoint('ses_sum')));
      if (route.value.status !== 200) throw new Error(`summary route ${route.value.status} ${JSON.stringify(route.value.body)}`);
      revision = route.value.body.revision;
      result.routeRows.push({ ms: route.ms, files: route.value.body.fileCount, coverage: route.value.body.coverage });
    }
    mark('diff');
    result.pages = [];
    for (let pass = 0; pass < 3; pass += 1) {
      let cursor = null, bytes = 0;
      do {
        const url = `${endpoint('ses_sum', '/diff')}&revision=${revision}&file=big.txt${cursor ? `&cursor=${encodeURIComponent(cursor)}` : ''}`;
        const page = await time(() => host.handleRequest('GET', url));
        if (page.value.status !== 200) throw new Error(`diff route ${page.value.status} ${JSON.stringify(page.value.body)}`);
        bytes += Buffer.byteLength(page.value.body.patch ?? '');
        result.pages.push({ pass, ms: page.ms });
        cursor = page.value.body.nextCursor ?? null;
      } while (cursor);
      if (bytes < bigAfter.length) throw new Error(`diff read ${bytes} bytes`);
    }
  }
  // begin/finish (the plugin's before/after) of a shell call on a checkout:
  // the first capture (cold) and `warm` captures of one edited file.
  const captureCheckout = async (sessionID, checkout, warm) => {
    histories.set(sessionID, [user]); sessions.set(sessionID, checkout);
    const target = path.join(checkout, 'd0', 'f0.txt'), original = fs.readFileSync(target);
    await host.plugin({ action: 'message', sessionID, directory: checkout, userMessageID: 'user_1' });
    const captures = [];
    try {
      for (let call = 0; call <= warm; call += 1) {
        const callID = `${sessionID}_${call}`;
        histories.get(sessionID).push(assistant(callID, 'bash', { command: 'edit' }));
        const scope = { sessionID, directory: checkout, callID };
        const begin = await time(() => host.plugin({ ...scope, action: 'before' }));
        fs.writeFileSync(target, `edited ${call}\n`);
        const finish = await time(() => host.plugin({ ...scope, action: 'after' }));
        captures.push({ call, beginMs: begin.ms, finishMs: finish.ms });
      }
    } finally { fs.writeFileSync(target, original); }
    const summary = await host.handleRequest('GET', endpoint(sessionID));
    return { captures, status: summary.status, files: summary.body.fileCount, coverage: summary.body.coverage };
  };
  if (config.phases.includes('capture')) {
    mark('capture');
    result.checkouts = [];
    for (const [index, checkout] of config.checkouts.entries()) result.checkouts.push(await captureCheckout(`ses_cap${index}`, checkout, config.captureWarm));
  }
  mark('info');
  if (config.phases.includes('info')) result.info = await captureCheckout('ses_info', config.infoCheckout, config.infoWarm);
  mark('done');
  await host.drain();
  process.stdout.write(`${JSON.stringify(result)}\n`);
  clearInterval(alive);
  process.exit(0);
}

// ---------------------------------------------------------------- orchestrator
const option = (name, fallback) => {
  const at = process.argv.indexOf(`--${name}`);
  return at === -1 ? fallback : process.argv[at + 1];
};
const parentRef = option('parent');
if (!parentRef) { console.error('usage: change-host-benchmark.mjs --parent <commit> [options]'); process.exit(2); }
const rounds = Number(option('rounds', '4')), routeWarm = Number(option('route-warm', '3'));
const checkoutCount = Number(option('checkouts', '4')), paths = Number(option('paths', '5000')), captureWarm = Number(option('capture-warm', '3'));
const infoPaths = Number(option('info-paths', '50000')), infoWarm = Number(option('info-warm', '1'));
const phases = option('phases', 'summary,capture,info').split(',');
const arms = option('arms', 'js,native').split(',');
const out = option('out');
const { electronNodeRuntime } = await import(pathToFileURL(path.join(repo, 'scripts/ledger-native/reference-runtime.mjs')).href);
const { createRunRoot, scratchParent } = await import(pathToFileURL(path.join(repo, 'scripts/qa/run-root.mjs')).href);
// A function this bench takes from another module and that is gone is
// undefined here, not an import error; name it before any work.
const missing = Object.entries({ electronNodeRuntime, createRunRoot, scratchParent }).filter(([, value]) => typeof value !== 'function').map(([name]) => name);
if (missing.length) { console.error(`change-host-benchmark: missing import ${missing.join(', ')}`); process.exit(2); }
// `--dry-run`: the parsed options and the checked imports, then exit before
// any run root, checkout or process (the bench's load test).
if (process.argv.includes('--dry-run')) {
  process.stdout.write(`${JSON.stringify({ parent: parentRef, rounds, routeWarm, checkouts: checkoutCount, paths, captureWarm, infoPaths, infoWarm, phases, arms, out: out ?? null })}\n`);
  process.exit(0);
}
const reference = electronNodeRuntime();
let current = null;
const run = createRunRoot({ parent: scratchParent('perf'), prefix: 'change-host-', owner: 'change-host-benchmark', onInterrupt: () => current?.kill('SIGKILL') });
const scratch = run.dir;
const rss = (pid) => {
  const rows = execFileSync('ps', ['-A', '-o', 'pid=,ppid=,rss=,command='], { encoding: 'utf8' }).split('\n')
    .map((line) => line.trim().match(/^(\d+)\s+(\d+)\s+(\d+)\s+(.*)$/)).filter(Boolean);
  let host = 0, ledger = 0;
  for (const [, p, pp, kib, command] of rows) {
    if (Number(p) === pid) host = Number(kib);
    else if (Number(pp) === pid && command.includes('devryan-ledger')) ledger += Number(kib);
  }
  return { host, ledger, total: host + ledger };
};

try {
  const parent = path.join(scratch, 'parent');
  fs.mkdirSync(parent);
  execFileSync('sh', ['-c', 'git -C "$1" archive "$2" packages/harness-runtime packages/shared-runtime | tar -x -C "$3"', 'sh', repo, parentRef, parent]);
  fs.symlinkSync(path.join(repo, 'node_modules'), path.join(parent, 'node_modules'));
  const checkouts = phases.includes('capture') ? Array.from({ length: checkoutCount }, (_, index) => path.join(scratch, `checkout-${index}`)) : [];
  for (const checkout of checkouts) makeCheckout(checkout, paths);
  const infoCheckout = path.join(scratch, 'checkout-info');
  if (phases.includes('info')) makeCheckout(infoCheckout, infoPaths);

  const runArm = (arm, index) => new Promise((resolve, reject) => {
    const root = fs.mkdtempSync(path.join(scratch, `${arm}-${index}-`));
    const home = path.join(root, 'home');
    fs.mkdirSync(home, { recursive: true });
    fs.writeFileSync(path.join(home, '.gitconfig'), '[user]\n\tname = bench\n\temail = bench@example.invalid\n[commit]\n\tgpgsign = false\n');
    const config = { armRepo: arm === 'native' ? repo : parent, root, phases, routeWarm, captureWarm, infoWarm, checkouts, infoCheckout,
      marks: process.argv.includes('--marks') };
    const env = { ...process.env, ...reference.env, HOME: home, XDG_CONFIG_HOME: path.join(home, '.config'), XDG_DATA_HOME: path.join(home, '.local/share'),
      XDG_STATE_HOME: path.join(home, '.local/state'), XDG_CACHE_HOME: path.join(home, '.cache'), GIT_CONFIG_GLOBAL: path.join(home, '.gitconfig'), GIT_CONFIG_NOSYSTEM: '1',
      TMPDIR: root, CHANGE_BENCH_CHILD: JSON.stringify(config) };
    delete env.DEVRYAN_LEDGER_NATIVE_PATH;
    const load = os.loadavg()[0];
    const child = spawn(reference.command, [fileURLToPath(import.meta.url)], { env, stdio: ['ignore', 'pipe', 'inherit'] });
    current = child;
    let output = '', peak = { host: 0, ledger: 0, total: 0 };
    const sampler = setInterval(() => { try { const now = rss(child.pid); if (now.host && now.total > peak.total) peak = now; } catch { /* exiting */ } }, 100);
    child.stdout.on('data', (chunk) => { output += chunk; });
    child.on('exit', (code) => {
      clearInterval(sampler);
      current = null;
      fs.rmSync(root, { recursive: true, force: true });
      if (code !== 0) { reject(new Error(`${arm} run exited ${code}`)); return; }
      resolve({ arm, load, loadAfter: os.loadavg()[0], peakKiB: peak, ...JSON.parse(output.trim().split('\n').at(-1)) });
    });
  });

  console.log(`runtime: ${reference.description}; parent ${parentRef}; ${rounds} rounds per arm, alternated; phases ${phases.join(',')}; route warm ${routeWarm}; `
    + `${checkoutCount} checkouts of ${paths} paths, warm ${captureWarm}; information checkout ${infoPaths} paths, warm ${infoWarm}`);
  const runs = [];
  const median = (values) => quantile(values, 0.5).toFixed(1);
  for (let round = 0; round < rounds; round += 1) {
    for (const arm of (round % 2 ? ['native', 'js'] : ['js', 'native']).filter((name) => arms.includes(name))) {
      const result = await runArm(arm, round);
      runs.push(result);
      const parts = [`${arm} round ${round}: load ${result.load.toFixed(2)}→${result.loadAfter.toFixed(2)}`];
      if (result.routeRows) parts.push(`route first ${result.routeRows[0].ms.toFixed(0)} ms (${result.routeRows[0].files} files, ${result.routeRows[0].coverage}), warm median ${median(result.routeRows.slice(1).map((row) => row.ms))} ms`,
        `diff page median ${quantile(result.pages.map((row) => row.ms), 0.5).toFixed(2)} ms`);
      if (result.checkouts) parts.push(`capture first begin median ${median(result.checkouts.map((entry) => entry.captures[0].beginMs))} ms, finish ${median(result.checkouts.map((entry) => entry.captures[0].finishMs))} ms; `
        + `warm begin ${median(result.checkouts.flatMap((entry) => entry.captures.slice(1).map((row) => row.beginMs)))} ms, finish ${median(result.checkouts.flatMap((entry) => entry.captures.slice(1).map((row) => row.finishMs)))} ms; `
        + `coverage ${[...new Set(result.checkouts.map((entry) => `${entry.status}/${entry.files}/${entry.coverage}`))].join(' ')}`);
      if (result.info) parts.push(`information first ${(result.info.captures[0].beginMs + result.info.captures[0].finishMs).toFixed(0)} ms (${result.info.status}/${result.info.files}/${result.info.coverage})`);
      parts.push(`peak RSS ${(result.peakKiB.total / 1024).toFixed(0)} MB (host ${(result.peakKiB.host / 1024).toFixed(0)}, ledger ${(result.peakKiB.ledger / 1024).toFixed(0)})`);
      console.log(parts.join('; '));
    }
  }
  const judged = {
    'record 100 receipts (batch)': (r) => r.record,
    'summary route GET /changes, first': (r) => r.routeRows ? [r.routeRows[0].ms] : undefined,
    'summary route GET /changes, warm': (r) => r.routeRows?.slice(1).map((row) => row.ms),
    'diff page read (route)': (r) => r.pages?.map((row) => row.ms),
    'diff page read, first pass': (r) => r.pages?.filter((row) => row.pass === 0).map((row) => row.ms),
    [`begin, first (cold, ${paths} paths)`]: (r) => r.checkouts?.map((entry) => entry.captures[0].beginMs),
    [`finish, first (${paths} paths)`]: (r) => r.checkouts?.map((entry) => entry.captures[0].finishMs),
    [`begin, warm (${paths} paths)`]: (r) => r.checkouts?.flatMap((entry) => entry.captures.slice(1).map((row) => row.beginMs)),
    [`finish, warm (${paths} paths)`]: (r) => r.checkouts?.flatMap((entry) => entry.captures.slice(1).map((row) => row.finishMs)),
    'peak RSS server+child (KiB)': (r) => [r.peakKiB.total],
  };
  const information = {
    [`information: begin, first (${infoPaths} paths)`]: (r) => r.info && [r.info.captures[0].beginMs],
    [`information: finish, first (${infoPaths} paths)`]: (r) => r.info && [r.info.captures[0].finishMs],
    [`information: begin, warm (${infoPaths} paths)`]: (r) => r.info?.captures.slice(1).map((row) => row.beginMs),
    [`information: finish, warm (${infoPaths} paths)`]: (r) => r.info?.captures.slice(1).map((row) => row.finishMs),
    'peak RSS server process alone (KiB)': (r) => [r.peakKiB.host],
  };
  const table = (rows) => Object.fromEntries(Object.entries(rows).map(([name, pick]) => {
    const values = (arm) => runs.filter((entry) => entry.arm === arm).flatMap((entry) => pick(entry) ?? []);
    const stats = (arm) => ({ median: Math.round(quantile(values(arm), 0.5) * 100) / 100, p90: Math.round(quantile(values(arm), 0.9) * 100) / 100, n: values(arm).length });
    const js = stats('js'), native = stats('native');
    return [name, { js, native, medianRatio: Math.round((native.median / js.median) * 1000) / 1000, p90Ratio: Math.round((native.p90 / js.p90) * 1000) / 1000 }];
  }).filter(([, row]) => row.js.n && row.native.n));
  const judgedTable = table(judged), informationTable = table(information);
  const misses = Object.entries(judgedTable).filter(([, row]) => !(row.medianRatio <= 1) || !(row.p90Ratio <= 1)).map(([name]) => name);
  const deadlineHits = runs.flatMap((entry) => (entry.checkouts ?? []).flatMap((checkout) => checkout.captures)
    .filter((capture) => capture.beginMs >= 29_000 || capture.finishMs >= 29_000).map(() => entry.arm));
  if (deadlineHits.length) misses.push(`capture deadline reached by ${deadlineHits.length} judged samples (${[...new Set(deadlineHits)].join(', ')})`);
  const loads = runs.flatMap((entry) => [entry.load, entry.loadAfter]);
  const report = { runtime: reference.description, parent: parentRef, rounds, phases, paths, infoPaths,
    load: { min: Math.min(...loads), max: Math.max(...loads), runs: runs.map((entry) => [entry.arm, entry.load, entry.loadAfter]) },
    judged: judgedTable, information: informationTable, verdict: misses.length ? { met: false, misses } : { met: true } };
  console.log(JSON.stringify(report, null, 2));
  if (out) fs.writeFileSync(out, `${JSON.stringify({ ...report, runs }, null, 2)}\n`);
  run.finish('passed');
} catch (cause) {
  console.error(cause);
  run.finish('failed');
  process.exitCode = 1;
}
