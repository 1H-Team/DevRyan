// Drives a real window of the app (built with `--features driver`) without a
// person: Rune's inspector socket reads the accessibility tree, presses and
// takes pictures of the app's own window, which opens behind the user's and
// never takes the focus. Each app has a home of its own, which its server
// shares, and is gone with everything it started.
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const repository = path.resolve(here, '../../..');
export const EDGE = path.join(repository, 'packages/web/server/lib/edge/native/devryan-edge');
// Under the test guard name another build with CARGO_TARGET_DIR: it takes every DEVRYAN_* location out.
export const APP = process.env.DEVRYAN_APP_BINARY || path.join(process.env.CARGO_TARGET_DIR || path.join(here, '../target'), 'debug/devryan-app');
const FIXTURE = path.join(here, 'server.fixture.mjs');
const WAIT_MS = 90_000;
/** An answer of the inspector, which itself waits 5 s at most. */
const CALL_MS = 30_000;
const sleep = (ms) => new Promise((resolve) => { setTimeout(resolve, ms); });

export async function until(what, check, ms = WAIT_MS) {
  const end = Date.now() + ms;
  for (;;) {
    const found = await check();
    if (found) return found;
    if (Date.now() > end) throw new Error(`waited too long for ${what}`);
    await sleep(50);
  }
}

/** What `promise` gives, or an error that names `what` after `ms`: no wait here is without an end. */
export function within(promise, what, ms = WAIT_MS) {
  let timer;
  const late = new Promise((_resolve, reject) => { timer = setTimeout(() => reject(new Error(`waited too long for ${what}`)), ms); });
  return Promise.race([promise, late]).finally(() => clearTimeout(timer));
}

/** The end of `child` as `{ code, signal }`, with `error` when it could not be started. Without a listener for
    that error Node throws it before it says `close`, and the end never comes. */
export function endOf(child) {
  let error;
  child.once('error', (cause) => { error = cause; });
  return new Promise((resolve) => { child.once('close', (code, signal) => resolve(error ? { code, signal, error } : { code, signal })); });
}

/** Every process of `root`: its command line names it. */
export function processesOf(root) {
  return spawnSync('/bin/ps', ['-ww', '-axo', 'pid=,ppid=,rss=,command='], { encoding: 'utf8' }).stdout.split('\n')
    .filter((line) => line.includes(root))
    .map((line) => /^\s*(\d+)\s+(\d+)\s+(\d+)\s+(.*)$/.exec(line))
    .map(([, pid, ppid, rss, command]) => ({ pid: Number(pid), ppid: Number(ppid), rssKiB: Number(rss), command }));
}

/** The process whose window is in front; the app under test must never be it. */
export function frontPid() {
  const ask = (...args) => spawnSync('/usr/bin/lsappinfo', args, { encoding: 'utf8' }).stdout;
  const answer = ask('info', '-only', 'pid', ask('front').trim());
  const pid = /\bpid"?\s*=\s*(\d+)/.exec(answer)?.[1];
  if (!pid) throw new Error('cannot tell which app is in front');
  return Number(pid);
}

class Inspector {
  #socket; #next = 1; #open = new Map(); #rest = '';
  constructor(socket) {
    this.#socket = socket;
    socket.setEncoding('utf8');
    socket.on('data', (text) => {
      const lines = (this.#rest + text).split('\n');
      this.#rest = lines.pop();
      for (const line of lines.filter(Boolean)) {
        const answer = JSON.parse(line);
        const call = this.#open.get(answer.id);
        this.#open.delete(answer.id);
        if (answer.error) call?.reject(new Error(answer.error.message));
        else call?.resolve(answer.result);
      }
    });
    const end = () => { for (const call of this.#open.values()) call.reject(new Error('the app is gone')); this.#open.clear(); };
    socket.on('close', end);
    socket.on('error', end);
  }
  call(method, params = {}) {
    return within(new Promise((resolve, reject) => {
      if (this.#socket.destroyed) { reject(new Error('the app is gone')); return; }
      const id = this.#next++;
      this.#open.set(id, { resolve, reject });
      this.#socket.write(`${JSON.stringify({ jsonrpc: '2.0', id, method, params })}\n`);
    }), `the app's answer to ${method}`, CALL_MS);
  }
  close() { this.#socket.destroy(); }
}

const nodesOf = (value) => (Array.isArray(value) ? value.flatMap(nodesOf)
  : value && typeof value === 'object' ? [...(typeof value.role === 'string' ? [value] : []), ...Object.values(value).flatMap(nodesOf)] : []);

export class App {
  /** `server`: the arguments after `<root>` of server.fixture.mjs, or a whole `{ program, args, env }`, or null for none. */
  static async open(server, { root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'dra-qa-'))), keep = false } = {}) {
    if (!fs.existsSync(APP)) fs.rmSync(root, { recursive: true, force: true });
    if (!fs.existsSync(APP)) throw new Error(`there is no app at ${APP}: build it with \`cargo build -p devryan-app --features driver\``);
    const app = new App();
    app.root = root;
    app.keep = keep;
    app.milestones = {};
    app.log = '';
    const socket = path.join(root, `inspect-${Date.now() % 100_000}`);
    const { program, args, env } = Array.isArray(server) ? { program: 'node', args: [FIXTURE, root, ...server], env: {} } : server ?? {};
    // The inspector writes only below the app's own temporary directory.
    app.temporary = env?.TMPDIR ?? root;
    app.started = Date.now();
    app.process = spawn(APP, ['--inspect-socket', socket, ...(program ? ['--edge', EDGE, '--server-directory', root, '--', program, ...args] : [])], {
      env: { PATH: process.env.PATH, TMPDIR: os.tmpdir(), LANG: 'en_US.UTF-8', HOME: root, RUNE_OPEN_INACTIVE: '1', ...env }, stdio: ['ignore', 'pipe', 'pipe'],
    });
    let early;
    app.ended = endOf(app.process).then((end) => { early = end; return end; });
    app.process.stderr.on('data', (text) => { app.log += text; });
    let rest = '';
    app.process.stdout.on('data', (text) => {
      const lines = (rest + text).split('\n');
      rest = lines.pop();
      for (const line of lines.filter((candidate) => candidate.startsWith('{"'))) {
        const { milestone, at } = JSON.parse(line);
        if (milestone) (app.milestones[milestone] ??= []).push(at);
      }
    });
    try {
      await until('the inspector', () => {
        if (early) throw new Error(`the app ended before it had a window: ${early.error?.message ?? `code ${early.code}, signal ${early.signal}`}`);
        return fs.existsSync(socket);
      }, 30_000);
      app.inspector = new Inspector(await new Promise((resolve, reject) => {
        const connection = net.connect(socket, () => resolve(connection));
        connection.once('error', reject);
      }));
      return app;
    } catch (error) {
      // Nobody gets this app, so nobody else removes its home.
      app.keep = false;
      await app.end().catch((left) => { app.log += `\n${left.message}`; });
      throw new Error(`${error.message}\n${app.log}`, { cause: error });
    }
  }
  /** The app's own end, as `{ code, signal }`. */
  exit() { return within(this.ended, `the app's end\n${this.log}`); }
  /** Starts the app once more, as a second click on it does, and waits for that process's end. */
  again(...links) {
    const env = { PATH: process.env.PATH, TMPDIR: os.tmpdir(), LANG: 'en_US.UTF-8', HOME: this.root, RUNE_OPEN_INACTIVE: '1' };
    return spawnSync(APP, ['--inspect-socket', path.join(this.root, 'second'), ...links], { env, encoding: 'utf8', timeout: 30_000 });
  }
  /** The keys of the open windows. */
  async keys() { return (await this.inspector.call('windows')).windows.map(({ key }) => key); }
  async size() { return (await this.inspector.call('tree')).tree.accessibility.bounds.slice(2); }
  /** What Quit in the menu does. */
  async quit() { await this.menu('Request Quit'); }
  async menu(id, window) { await this.inspector.call('input', { menu: id, ...(window ? { window } : {}) }); }
  /** What the window shows now. One that is covered, or on a display that sleeps, draws nothing until it is
      seen again: a picture makes it. */
  async nodes(window = 'main') {
    const { windows } = await this.inspector.call('windows');
    if (windows.find(({ key }) => key === window)?.occluded) {
      const frame = path.join(this.temporary, 'frame.png');
      fs.rmSync(frame, { force: true });
      await this.inspector.call('snap', { path: frame, window });
    }
    return nodesOf(await this.inspector.call('tree', { window }));
  }
  /** The words and names in the window, in order. */
  async words(window) { return (await this.nodes(window)).flatMap((node) => [node.name, node.label, node.text].filter(Boolean)); }
  async sees(words, ms, window) {
    let last = [];
    try {
      return await until(words, async () => { last = await this.words(window); return last.some((text) => text.includes(words)); }, ms);
    } catch (error) { throw new Error(`${error.message}; the window has ${JSON.stringify(last)}\n${this.log}`, { cause: error }); }
  }
  async press(key, window) { await this.inspector.call('input', { type: 'click', key, ...(window ? { window } : {}) }); }
  async key(name) { await this.inspector.call('input', { type: 'key', name }); }
  /** The window as `<file>-light.png` and `<file>-dark.png`, chosen as a user does. */
  async picture(file, window) {
    for (const [title, name] of [['Light Theme', 'light'], ['Dark Theme', 'dark']]) {
      await this.menu(title);
      // The colours fade over.
      await new Promise((done) => setTimeout(done, 500));
      await this.inspector.call('wait', { idle: true, timeout: 5, window }).catch(() => {});
      fs.rmSync(`${file}-${name}.png`, { force: true });
      await this.inspector.call('snap', { path: `${file}-${name}.png`, window });
    }
    await this.menu('System Theme');
  }
  processes() { return processesOf(this.root); }
  /** The server's own process, and the edge's. */
  server() { return this.processes().find(({ command }) => command.startsWith('node ')); }
  edge() { return this.processes().find(({ command }) => command.startsWith(`${EDGE} serve`)); }
  nothingLeft() { return until(`no process of the app: ${JSON.stringify(this.processes())}`, () => this.processes().length === 0); }
  /** Ends whatever is left: this app's own processes only. */
  async end() {
    this.inspector?.close();
    if (this.process.exitCode === null && this.process.signalCode === null) this.process.kill('SIGKILL');
    await within(this.ended, 'the end of the killed app', 10_000);
    await this.nothingLeft().catch(() => { for (const { pid } of this.processes()) try { process.kill(pid, 'SIGKILL'); } catch { /* it has ended */ } });
    // Rune's one-instance socket, named by this home (`window.rs`, `instance`).
    const instance = `/tmp/rune-${process.getuid()}/rune-instance-dev.devryan.desktop.${path.basename(this.root)}`;
    for (const suffix of ['sock', 'lock']) fs.rmSync(`${instance}.${suffix}`, { force: true });
    if (!this.keep) fs.rmSync(this.root, { recursive: true, force: true });
  }
}
