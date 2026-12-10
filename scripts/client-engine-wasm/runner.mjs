#!/usr/bin/env node
// The client conformance harness's Rust engine as WebAssembly (docs/TESTING.md, "The client engine as WebAssembly"):
// the same engine protocol 5 as packages/native/target/release/client-engine-runner, answered by
// devryan-client-engine-runner compiled for wasm32-unknown-unknown (`build.mjs --conformance`) and run by this
// JavaScript engine. With it the harness judges the engine as the browser would run it:
//
//   node scripts/client-engine-wasm/build.mjs --conformance
//   node scripts/client-conformance/rust-runner.mjs --runner=scripts/client-engine-wasm/runner.mjs
//
// Options: `--plant=<id>` turns on one planted difference. `DEVRYAN_CLIENT_ENGINE_WASM` names another module. Exit
// codes as the native runner's: 0 after `stop` or the end of input, 64 usage, 70 the module trapped, 74 stdin or
// stdout failed.
import { readFileSync } from 'node:fs';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
export const CONFORMANCE_MODULE = path.join(here, '..', '..', 'packages', 'native', 'target', 'wasm-conformance', 'wasm32-unknown-unknown', 'release', 'devryan_client_engine_wasm.wasm');

async function main(argv) {
  const plants = [];
  for (const arg of argv) {
    if (arg.startsWith('--plant=')) plants.push(arg.slice('--plant='.length));
    else {
      process.stderr.write(`client-engine-wasm runner: unknown argument ${arg}\nusage: runner.mjs [--plant=<id>]\n`);
      return 64;
    }
  }
  const { instance } = await WebAssembly.instantiate(readFileSync(process.env.DEVRYAN_CLIENT_ENGINE_WASM || CONFORMANCE_MODULE), {});
  const api = instance.exports;
  const put = (bytes) => {
    const at = api.dr_input(bytes.length) >>> 0;
    new Uint8Array(api.memory.buffer, at, bytes.length).set(bytes);
    return bytes.length;
  };
  const taken = (pointer, length) => Buffer.from(new Uint8Array(api.memory.buffer, pointer, length));
  for (const id of plants) {
    if (api.dr_conformance_plant(put(Buffer.from(id))) !== 0) {
      process.stderr.write(`client-engine-wasm runner: ${taken((api.dr_error_ptr() >>> 0), (api.dr_error_len() >>> 0)).toString()}\n`);
      return 64;
    }
  }
  let pending = Buffer.alloc(0);
  let stopped = false;
  const answer = (line) => {
    if (line.every((byte) => byte === 0x20 || byte === 0x09 || byte === 0x0d)) return;
    let stop;
    try {
      stop = api.dr_conformance(put(line));
    } catch (error) {
      const length = api.dr_panic_len() >>> 0;
      const why = length > 0 ? taken((api.dr_panic_ptr() >>> 0), length).toString() : error.message;
      process.stderr.write(`client-engine-wasm runner: the module trapped: ${why}\n`);
      process.exit(70);
    }
    process.stdout.write(taken((api.dr_output_ptr() >>> 0), (api.dr_output_len() >>> 0)));
    if (stop === 1) stopped = true;
  };
  for await (const chunk of process.stdin) {
    pending = pending.length === 0 ? chunk : Buffer.concat([pending, chunk]);
    let start = 0;
    let newline;
    while (!stopped && (newline = pending.indexOf(0x0a, start)) !== -1) {
      answer(pending.subarray(start, newline));
      start = newline + 1;
    }
    pending = pending.subarray(start);
    if (stopped) break;
  }
  if (!stopped && pending.length > 0) answer(pending);
  // The module's memory never shrinks: its high-water mark, for the record (DEVRYAN_CLIENT_ENGINE_WASM_MEMORY=1).
  if (process.env.DEVRYAN_CLIENT_ENGINE_WASM_MEMORY === '1') process.stderr.write(`client-engine-wasm runner: memory ${api.memory.buffer.byteLength} bytes\n`);
  return 0;
}

process.stdout.on('error', () => process.exit(74));
main(process.argv.slice(2)).then((code) => { process.exitCode = code; }, (error) => {
  process.stderr.write(`client-engine-wasm runner: ${error.message}\n`);
  process.exitCode = 74;
});
