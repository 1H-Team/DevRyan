// What a server started for an app (`devryan-edge serve --spawn --shell`) says
// on its ready descriptor before it is ready: which phase of the start it is in
// (fixed labels) and, when it cannot start, the error's code and message. The
// edge passes both to the app, which shows them; the ready line itself is
// child.js's. A start without an app reports nothing.
import fs from 'node:fs';
import { artifactDiagnostic, describeArtifactFailure, describeReferenceFailure } from '@devryan/shared-runtime/startup-diagnostics.js';
import { hasShell } from './previous-server.js';

const READY_FD = 4;
const MESSAGE_LIMIT = 2_000;
let descriptor = null;

const send = (line) => {
  if (descriptor === null) return;
  // The edge reads until the ready line; one that is gone ends this process soon enough.
  try { fs.writeSync(descriptor, `${JSON.stringify(line)}\n`); } catch { descriptor = null; }
};

/** Starts reporting when an app is behind the edge. Call it before anything that can fail. */
export function openStartReport({ env = process.env, fd = READY_FD, events = process } = {}) {
  if (!hasShell(env)) return false;
  descriptor = fd;
  // Seen just before Node prints an uncaught error and exits, a rejected top-level await included.
  events.on('uncaughtExceptionMonitor', reportStartFailure);
  return true;
}

export const reportStartPhase = (phase) => send({ event: 'phase', phase });

/** What the user reads: a runtime that does not verify and a record without its session have words of their own. */
const describe = (error, code) => {
  if (code === 'native_runtime_artifacts_unverified') return describeArtifactFailure(artifactDiagnostic(error));
  if (code === 'bundle_message_reference_lost' || code === 'bundle_session_reference_lost') return describeReferenceFailure(error);
  return String(error?.message ?? error ?? '');
};

export function reportStartFailure(error) {
  const code = typeof error?.code === 'string' && error.code ? error.code : 'server_start_failed';
  send({ event: 'failed', code, message: describe(error, code).slice(0, MESSAGE_LIMIT) });
  descriptor = null;
}

/** The descriptor moved (child.js reopens it close-on-exec), or, with null, the ready line was the last. */
export function moveStartReport(fd) {
  if (descriptor !== null) descriptor = fd;
}
