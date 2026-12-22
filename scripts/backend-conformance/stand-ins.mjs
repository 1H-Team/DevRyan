// Stand-ins for native functions (BH10, plans-composition.mjs): a function the server gets from its
// native runtime, replaced by one whose every answer is a scripted stub's (scripted-stub.mjs) and
// whose every call is a request to that stub, recorded and compared. A stand-in holds no state and
// reads nothing of the machine. Node built-ins only (the plants' self-test runs a copy of it alone).

const json = async (response) => { const text = await response.text(); try { return JSON.parse(text); } catch { return { unparsed: text.slice(0, 400) }; } };

/** A scripted stand-in for native function `name`: its answer is the script's, its call a request to the native stub. */
export function standIn(nativeUrl, name) {
  return async (...args) => {
    const response = await fetch(`${nativeUrl}/${name}`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(args) });
    const body = await json(response);
    if (response.status === 200 && body && typeof body === 'object' && !Array.isArray(body)) return body.value;
    const error = body?.error && typeof body.error === 'object' ? body.error : {};
    throw Object.assign(new Error(typeof error.message === 'string' ? error.message : `harness: the native stand-in ${name} answered ${response.status}`), error.fields && typeof error.fields === 'object' ? error.fields : {});
  };
}
/** A function the plans path never calls: a call asks the native stub at /off-path/<name> (no script answers it) and returns nothing. */
export function offPath(nativeUrl, name) {
  return () => { void fetch(`${nativeUrl}/off-path/${name}`, { method: 'POST', body: '[]' }).then((response) => response.arrayBuffer()).catch(() => {}); return undefined; };
}
