/** The configuration of every project, with equal parts stored once.
 *
 * Projects differ in little more than their directory: the person's own skills,
 * agents and settings are the same in each. A value of `SHARED_BYTES` or more goes
 * into `shared` once, and `{"$shared": index}` stands for it; an object that itself
 * has only a `$shared` key is written as `{"$shared": [value]}`. An entry refers to
 * earlier entries only. Reading gives back one object for each entry, so the memory
 * of the reader does not grow with the number of projects either. */
export const NATIVE_SHARED_CONFIGURATION_CONTRACT = 'devryan.shared-configuration/1';
const SHARED_BYTES = 256;
const KEY = '$shared';
const invalid = () => Object.assign(new Error('native_shared_configuration_invalid'), { code: 'native_shared_configuration_invalid' });

/** Only a verified selected artifact may supply this declaration. */
export const hasNativeSharedConfiguration = manifest => Array.isArray(manifest?.compiledContracts)
  && manifest.compiledContracts.includes(NATIVE_SHARED_CONFIGURATION_CONTRACT);

const expand = (value, entries) => {
  if (value === null || typeof value !== 'object') return value;
  if (Array.isArray(value)) return value.map(item => expand(item, entries));
  const keys = Object.keys(value);
  if (keys.length === 1 && keys[0] === KEY) {
    const target = value[KEY];
    if (Array.isArray(target) && target.length === 1) return { [KEY]: expand(target[0], entries) };
    if (!Number.isSafeInteger(target) || target < 0 || target >= entries.length) throw invalid();
    return entries[target];
  }
  // fromEntries defines own keys, so a `__proto__` key stays data.
  return Object.fromEntries(keys.map(key => [key, expand(value[key], entries)]));
};

/** Restores the values that `createSharedConfiguration` wrote. */
export function readSharedConfiguration(shared, values) {
  if (!Array.isArray(shared) || !Array.isArray(values)) throw invalid();
  const entries = [];
  for (const entry of shared) entries.push(expand(entry, entries));
  return values.map(value => expand(value, entries));
}

export function createSharedConfiguration() {
  const shared = [], entries = [], known = new Map();
  let bytes = 0;
  const share = written => {
    const text = JSON.stringify(written);
    if (text.length < SHARED_BYTES) return written;
    let index = known.get(text);
    if (index === undefined) {
      index = shared.length;
      known.set(text, index); shared.push(written); entries.push(expand(written, entries));
      bytes += Buffer.byteLength(text) + 1;
    }
    return { [KEY]: index };
  };
  const write = value => {
    if (typeof value === 'string') return value.length < SHARED_BYTES ? value : share(value);
    if (value === null || typeof value !== 'object') return value;
    if (Array.isArray(value)) return share(value.map(item => item === undefined ? null : write(item)));
    const rows = Object.entries(value).filter(([, item]) => item !== undefined);
    if (rows.length === 1 && rows[0][0] === KEY) return share({ [KEY]: [write(rows[0][1])] });
    return share(Object.fromEntries(rows.map(([key, item]) => [key, write(item)])));
  };
  return {
    shared,
    bytes: () => bytes,
    /** Adds one value; `undo` takes it back while nothing was added after it. */
    add(value) {
      const [length, before] = [shared.length, bytes];
      const written = write(value);
      bytes += Buffer.byteLength(JSON.stringify(written)) + 1;
      return { written, value: expand(written, entries), undo() {
        for (const entry of shared.splice(length)) known.delete(JSON.stringify(entry));
        entries.length = length; bytes = before;
      } };
    },
  };
}
