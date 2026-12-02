// Harness-owned port module of the replayer's load-call toy (client conformance
// harness, package CH1): a flag and a storage the toy family takes while its
// module loads. Product code never imports it.
const flags = { fast: true };

export function readFlag(name) {
  return flags[name] === true;
}

/** A storage with behaviour (a port object when a port answers it): what it holds lives here, not in the family. */
export function openStore(name) {
  const items = new Map();
  return {
    name,
    getItem(key) { return items.has(key) ? items.get(key) : null; },
    setItem(key, value) { items.set(key, String(value)); },
  };
}

/** A client object with two members (package C16c): the toy family's port lists only `open` (`members`). */
export const client = {
  open(name) { return `open:${name}`; },
  other() { return 'other'; },
};
