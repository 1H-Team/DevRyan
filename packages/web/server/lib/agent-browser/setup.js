// The agents' browser tool for a server whose app is another process: checks
// the managed install before each native launch, keeps the agents' skill in
// step with it and hands the launch its environment, as Electron's main
// process does for its own server. The app brings the browser itself and the
// leases. Nothing is installed or downloaded here: what is not on disk is
// logged as missing, and the launch goes on without the tool.
import os from 'node:os';
import path from 'node:path';
import { createAgentBrowserInstaller, provisionAgentBrowserSkill, withdrawAgentBrowserSkill } from './install.js';

/** A launch waits this long for the app's answer and the check; the check itself goes on for the next one. */
const WAIT_MS = 10_000;
const NO_BROWSER = Symbol('no browser');

/**
 * `hasBrowser()` tells whether the app has a browser for the agents; without
 * one nothing is touched. `dataRoot` is the user's data root, not the selected
 * runtime bundle's: the install is shared by all of them. Logs codes, never messages.
 */
export function createAgentBrowserSetup({ dataRoot, port, discoveryToken, hasBrowser, homeDir = os.homedir(), env = process.env, log = console,
  waitMs = WAIT_MS, installer = createAgentBrowserInstaller({ dataRoot, homeDir, env, log: {} }) }) {
  const skill = { dataRoot, homeDir, managedElectron: true };
  let checking = null;

  const check = async () => {
    try {
      const status = await installer.status();
      const kept = await (status.ok ? provisionAgentBrowserSkill(skill) : withdrawAgentBrowserSkill(skill));
      const codes = [status, status.recording, kept].flatMap((part) => [...(part?.issues ?? []), ...(part?.conflicts ?? [])]).map(({ code }) => code);
      if (codes.length) log.warn?.('[agent-browser] not ready on this computer', { codes });
      return status.ok ? status.binaryPath : null;
    } catch {
      log.warn?.('[agent-browser] the browser tool could not be checked');
      return null;
    }
  };

  return {
    /** What `startWebUiServer`'s `getManagedBrowserEnvironment` returns; undefined without a browser, `{}` when the tool is not ready. */
    getManagedEnvironment: async () => {
      let timer;
      const late = new Promise((resolve) => { timer = setTimeout(resolve, waitMs, undefined); });
      const ask = async () => {
        if (!await hasBrowser()) return NO_BROWSER;
        checking ??= check().finally(() => { checking = null; });
        return await checking;
      };
      const binary = await Promise.race([ask(), late]).finally(() => clearTimeout(timer));
      if (binary === NO_BROWSER) return undefined;
      if (binary === undefined) log.warn?.('[agent-browser] the check is still running; starting without the browser tool');
      if (!binary || !path.isAbsolute(binary) || !discoveryToken) return {};
      return {
        DEVRYAN_BROWSER_CDP_DISCOVERY_URL: `http://127.0.0.1:${port}/api/desktop/browser-cdp`,
        DEVRYAN_BROWSER_CDP_TOKEN: discoveryToken,
        DEVRYAN_AGENT_BROWSER_BIN: binary,
      };
    },
  };
}
