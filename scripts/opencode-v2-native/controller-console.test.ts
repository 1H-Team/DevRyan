import { expect, test } from 'bun:test';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const entry = fileURLToPath(new URL('../../packages/web/server/lib/opencode/runtime-host/controller-entry.ts', import.meta.url));

// The host ends the controller at the first stdout line that is not its JSON protocol.
test('whatever the controller process logs, its stdout carries only the JSON-lines protocol', async () => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-controller-console-'));
  try {
    // Logs inside the real entry's process, once the entry has loaded and waits for its boot line.
    // `Effect.runPromise` without a logger is how the server package runs its request fibers.
    const preload = path.join(directory, 'late-logs.ts');
    await fs.writeFile(preload, `import { Effect } from ${JSON.stringify(fileURLToPath(import.meta.resolve('effect')))};
      const log = async () => {
        await Effect.runPromise(Effect.logError('request failed', new Error('native_configuration_location_unreviewed')));
        for (const method of ['log', 'info', 'debug', 'warn', 'error']) console[method]('dependency-' + method);
        console.dir({ dependency: 'by-dir' }); console.table([{ dependency: 'by-table' }]);
        process.stderr.write('late-logs-done\\n');
      };
      const wait = () => process.stdin.listenerCount('readable') ? void log() : setTimeout(wait, 10);
      setTimeout(wait, 10);`);
    const child = Bun.spawn([process.execPath, '--define', 'DEVRYAN_NATIVE_BUILD_ID="fixture-build"', '--preload', preload, entry,
      'serve', '--native-instance', '0'.repeat(32)], { stdin: 'pipe', stdout: 'pipe', stderr: 'pipe' });
    const stdout = new Response(child.stdout).text();
    let stderr = '';
    const decoder = new TextDecoder();
    for await (const chunk of child.stderr) {
      const waiting = !stderr.includes('late-logs-done');
      stderr += decoder.decode(chunk, { stream: true });
      if (waiting && stderr.includes('late-logs-done')) { child.stdin.write('{}\n'); child.stdin.end(); }
    }
    expect(await child.exited).toBe(1);
    // The refused boot is the only reply of this run.
    const code = 'native_process_protocol_invalid';
    expect(await stdout).toBe(`${JSON.stringify({ protocol: 1, id: 'boot', ok: false, error: { code, status: 503, message: code } })}\n`);
    for (const text of ['native_configuration_location_unreviewed', 'dependency-log', 'dependency-info', 'dependency-debug',
      'dependency-warn', 'dependency-error', 'by-dir', 'by-table']) expect(stderr).toContain(text);
  } finally { await fs.rm(directory, { recursive: true, force: true }); }
}, 20_000);
