// What Electron's main process prepared for the agents' browser, prepared by
// the server itself: from what is on disk, without installing anything.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { readNativeBrowserAssets } from '../opencode/runtime-host/native-browser-assets.js';
import { AGENT_BROWSER_MANAGED_CONFIG_FILE, AGENT_BROWSER_VERSION, resolveAgentBrowserBinaryName } from './install.js';
import { createAgentBrowserSetup } from './setup.js';

const roots = [];
afterEach(() => { for (const root of roots.splice(0)) fs.rmSync(root, { recursive: true, force: true }); });

const user = () => {
  const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'devryan-browser-setup-')));
  roots.push(root);
  const at = { dataRoot: path.join(root, 'data'), homeDir: path.join(root, 'home') };
  const tools = path.join(at.dataRoot, 'tools', 'agent-browser');
  return { ...at, tools, skill: path.join(at.homeDir, '.agents', 'skills', 'agent-browser', 'SKILL.md') };
};
const install = ({ tools }, version = AGENT_BROWSER_VERSION) => {
  const root = path.join(tools, 'node_modules', 'agent-browser');
  const binary = path.join(root, 'bin', resolveAgentBrowserBinaryName());
  fs.mkdirSync(path.dirname(binary), { recursive: true });
  fs.writeFileSync(path.join(tools, 'package.json'), JSON.stringify({ dependencies: { 'agent-browser': version } }));
  fs.writeFileSync(path.join(tools, AGENT_BROWSER_MANAGED_CONFIG_FILE), '{}\n');
  fs.writeFileSync(path.join(root, 'package.json'), JSON.stringify({ name: 'agent-browser', version }));
  fs.writeFileSync(binary, `#!/bin/sh\necho "agent-browser ${version}"\n`, { mode: 0o755 });
  return binary;
};
const setup = (at, options = {}) => {
  const lines = [];
  const log = { warn: (...line) => lines.push(JSON.stringify(line)), info: () => {} };
  return { lines, ...createAgentBrowserSetup({ dataRoot: at.dataRoot, homeDir: at.homeDir, env: { HOME: at.homeDir, PATH: '/usr/bin:/bin' },
    port: 4321, discoveryToken: 'the-token', hasBrowser: async () => true, log, ...options }) };
};
const files = (dir) => (fs.existsSync(dir) ? fs.readdirSync(dir, { recursive: true }) : []);

describe('the agents\' browser, prepared by the server', () => {
  it('hands the native launch an installed browser tool, and gives the agents its skill', async () => {
    const at = user();
    const binary = install(at);
    const environment = await setup(at).getManagedEnvironment();
    expect(environment).toEqual({ DEVRYAN_BROWSER_CDP_DISCOVERY_URL: 'http://127.0.0.1:4321/api/desktop/browser-cdp',
      DEVRYAN_BROWSER_CDP_TOKEN: 'the-token', DEVRYAN_AGENT_BROWSER_BIN: binary });
    // What the launch does with it.
    expect(await readNativeBrowserAssets(environment)).toMatchObject({ binaryPath: binary });
    expect(fs.readFileSync(at.skill, 'utf8')).toContain('agent-browser');
  });

  it('names what is missing, installs nothing and takes its skill back', async () => {
    const at = user();
    install(at);
    await setup(at).getManagedEnvironment();
    expect(fs.existsSync(at.skill)).toBe(true);
    fs.rmSync(path.join(at.tools, 'node_modules'), { recursive: true });
    // A Bun that would install it, and tells when it is asked to.
    const bun = path.join(at.homeDir, 'bun');
    fs.writeFileSync(bun, `#!/bin/sh\n[ "$1" = --version ] && { echo 1.4.4; exit 0; }\necho "$@" > ${at.homeDir}/asked\n`, { mode: 0o755 });
    const run = setup(at, { env: { HOME: at.homeDir, PATH: '/usr/bin:/bin', BUN_EXECUTABLE: bun } });
    expect(await run.getManagedEnvironment()).toEqual({});
    expect(run.lines.join()).toContain('missing-package');
    expect(run.lines.join()).not.toContain('the-token');
    expect(fs.existsSync(path.join(at.homeDir, 'asked'))).toBe(false);
    expect(fs.existsSync(path.join(at.tools, 'node_modules'))).toBe(false);
    expect(fs.existsSync(path.join(at.tools, 'ffmpeg'))).toBe(false);
    expect(fs.existsSync(at.skill)).toBe(false);
  });

  it('refuses another version', async () => {
    const at = user();
    install(at, '0.1.0');
    const run = setup(at);
    expect(await run.getManagedEnvironment()).toEqual({});
    expect(run.lines.join()).toContain('version-mismatch');
  });

  it('touches nothing for an app that has no browser', async () => {
    const at = user();
    install(at);
    const before = files(at.dataRoot);
    expect(await setup(at, { hasBrowser: async () => false }).getManagedEnvironment()).toBeUndefined();
    expect(files(at.dataRoot)).toEqual(before);
    expect(files(at.homeDir)).toEqual([]);
  });

  it('does not hold up a launch: a slow or failing check means no browser for it', async () => {
    const at = user();
    let finish;
    const status = vi.fn(() => new Promise((resolve) => { finish = resolve; }));
    const run = setup(at, { installer: { status }, waitMs: 20 });
    expect(await run.getManagedEnvironment()).toEqual({});
    // The next launch waits for the same check.
    const next = run.getManagedEnvironment();
    await vi.waitFor(() => expect(status).toHaveBeenCalledTimes(1));
    finish({ ok: true, binaryPath: '/opt/agent-browser', issues: [] });
    expect(await next).toMatchObject({ DEVRYAN_AGENT_BROWSER_BIN: '/opt/agent-browser' });
    // An app that does not answer holds up nothing either.
    expect(await setup(at, { hasBrowser: () => new Promise(() => {}), waitMs: 20 }).getManagedEnvironment()).toEqual({});
    const failing = setup(at, { installer: { status: async () => { throw new Error('the-token'); } } });
    expect(await failing.getManagedEnvironment()).toEqual({});
    expect(failing.lines.join()).not.toContain('the-token');
  });
});
