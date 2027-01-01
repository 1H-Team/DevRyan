import fs from 'node:fs/promises';
import { constants } from 'node:fs';
import path from 'node:path';
import { readBootSessionId } from '../../edge/data-root-owner.js';

// One folder per launch of a native controller, outside everything the
// controller may write: its sandbox profile, the boot it was started in and the
// receipt its supervisor writes once the whole confined group has ended.
export const BOOT_FILE = 'boot.json', RECEIPT_FILE = 'termination.json';
export const controllersDirectory = launch => path.join(path.dirname(path.dirname(launch.opencodeDatabasePath)), '.native-controller');

/** Beside the receipt, before the controller starts: the boot it belongs to. */
export async function recordControllerBoot(directory, { observed = false, id } = {}) {
  const boot = id ?? await readBootSessionId();
  if (boot) await fs.writeFile(path.join(directory, BOOT_FILE), `${JSON.stringify({ boot, ...observed ? { observed } : {} })}\n`, { mode: 0o600 });
}

async function readSmallFile(file) {
  const handle = await fs.open(file, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
  try {
    const stat = await handle.stat();
    if (!stat.isFile() || stat.size > 1024) return '';
    const bytes = Buffer.alloc(1025), { bytesRead } = await handle.read(bytes, 0, bytes.length, 0);
    return bytes.subarray(0, bytesRead).toString('utf8');
  } finally { await handle.close(); }
}
const parsed = text => { try { return JSON.parse(text); } catch { return undefined; } };

/** The supervisor's acknowledgement that the whole confined controller group has ended. */
export async function controllerEnded(directory) {
  const receipt = parsed(await readSmallFile(path.join(directory, RECEIPT_FILE)).catch(() => ''));
  return receipt?.terminated === true && receipt.confined === true && typeof receipt.cancelled === 'boolean'
    && Number.isSafeInteger(receipt.exitCode) && receipt.exitCode >= 0 && receipt.exitCode <= 255;
}

/** The boot session a controller folder names, or undefined. */
export async function controllerBoot(directory) {
  const boot = parsed(await readSmallFile(path.join(directory, BOOT_FILE)).catch(() => ''))?.boot;
  return typeof boot === 'string' ? boot : undefined;
}
