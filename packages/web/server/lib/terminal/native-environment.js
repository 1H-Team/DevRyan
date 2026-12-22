// bun-pty starts a shell with the C environment of the server's process and
// lays the environment it is given over it, so a variable left out of the
// latter still arrives. While its (synchronous) spawn runs, the process's
// `environ` points at an empty list instead: the shell gets what it is given
// and nothing else. No variable is changed or freed, and `process.env`, which
// Bun keeps apart, does not take part.
const POINTER_BYTES = 8;
const RTLD_DEFAULT = process.platform === 'darwin' ? -2n : 0n;
const LIBC = process.platform === 'darwin' ? ['libSystem.B.dylib'] : ['libc.so.6', 'libc.so'];

/** The address of the C variable `environ`, and libc's getenv. */
function openLibc({ dlopen, FFIType }) {
  let failure;
  for (const name of LIBC) {
    try {
      const { symbols } = dlopen(name, {
        dlsym: { args: [FFIType.i64, FFIType.cstring], returns: FFIType.ptr },
        getenv: { args: [FFIType.cstring], returns: FFIType.ptr },
      });
      return { getenv: symbols.getenv, environ: symbols.dlsym(RTLD_DEFAULT, Buffer.from('environ\0')) };
    } catch (error) { failure = error; }
  }
  throw failure;
}

/**
 * Bun only. Returns `run(spawn)`, which calls `spawn` with an empty C
 * environment, or null when this process's cannot be emptied: tried once here
 * against getenv, so a platform where it does not work is known before a
 * terminal is opened.
 */
export function createNativeEnvironmentIsolation() {
  try {
    const ffi = import.meta.require('bun:ffi');
    const { environ, getenv } = openLibc(ffi);
    if (!environ) return null;
    const slot = new BigUint64Array(ffi.toArrayBuffer(environ, 0, POINTER_BYTES));
    const empty = new BigUint64Array(1);
    const emptyAddress = BigInt(ffi.ptr(empty));
    const run = (spawn) => {
      const own = slot[0];
      slot[0] = emptyAddress;
      // `empty` is named here so that it lives as long as `run` does.
      try { return spawn(); } finally { slot[0] = own; empty[0] = 0n; }
    };
    const first = ffi.read.ptr(Number(slot[0]), 0);
    if (!first) return null;
    const name = Buffer.from(`${new ffi.CString(first).toString().split('=')[0]}\0`);
    return getenv(name) && !run(() => getenv(name)) && getenv(name) ? run : null;
  } catch (error) {
    console.warn(`[terminal] the native environment cannot be emptied (${error?.code ?? error?.name ?? 'failed'})`);
    return null;
  }
}
