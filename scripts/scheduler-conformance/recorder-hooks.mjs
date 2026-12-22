// The recorder's module load hook under Node (recorder.mjs registers it; on
// Bun the recorder's Bun.plugin does the same): the target module is loaded
// as a wrapper that re-exports the real module (the same file under a query)
// with the target's export wrapped by the recorder's API. A default export of
// the target is not re-exported (`export *` leaves it out): importing one
// fails loudly.
let target = null;

export function initialize(data) {
  target = data;
}

export async function load(url, context, next) {
  if (!target) return next(url, context);
  const [base, query] = url.split('?');
  if (base !== target.module) return next(url, context);
  if (query === target.query) return next(url, context);
  const real = JSON.stringify(`${base}?${target.query}`);
  const name = target.exportName;
  const source = [
    `import * as __real from ${real};`,
    `export * from ${real};`,
    `const __api = globalThis[Symbol.for('devryan.scheduler-conformance')];`,
    `export const ${name} = __api.wrap(__real.${name});`,
  ].join('\n');
  return { format: 'module', source, shortCircuit: true };
}
