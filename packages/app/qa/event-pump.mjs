// Loaded into a measured server (`node --import event-pump.mjs?<directory>`): publishes events of its own
// through the server's real event hub when a file asks for them, so a rate can
// be held that no real work would. `<directory>/pump.json` is
// { sessions: [record], perSecond, seconds, title }; `<directory>/pump.done` says when it is over.
// While `<directory>/cut` exists the app's event stream is cut and every new one refused.
import { subscribe } from 'node:diagnostics_channel';
import fs from 'node:fs';
import { registerHooks } from 'node:module';
import path from 'node:path';
import { sendEvents } from './crowd.mjs';

const hub = new URL('../../web/server/lib/event-stream/global-hub.js', import.meta.url).href;
registerHooks({
  resolve(specifier, context, next) {
    const resolved = next(specifier, context);
    return resolved.url === hub && !context.parentURL?.startsWith(hub) ? { ...resolved, url: `${hub}?pumped` } : resolved;
  },
  load: (url, context, next) => (url === `${hub}?pumped` ? { format: 'module', shortCircuit: true, source: `
    import * as real from ${JSON.stringify(hub)};
    export * from ${JSON.stringify(hub)};
    export const createGlobalMessageStreamHub = (options) => (globalThis.__pumpedHub = real.createGlobalMessageStreamHub(options));` }
    : next(url, context)),
});

const directory = decodeURIComponent(new URL(import.meta.url).search.slice(1));
const order = path.join(directory, 'pump.json');
const [cut, streams] = [path.join(directory, 'cut'), new Set()];
subscribe('http.server.request.start', ({ request, socket }) => {
  if (!request.url.startsWith('/api/global/event')) return;
  if (fs.existsSync(cut)) socket.destroy();
  streams.add(socket);
  socket.once('close', () => streams.delete(socket));
});
const look = () => {
  if (fs.existsSync(cut)) for (const socket of streams) socket.destroy();
  if (!globalThis.__pumpedHub || !fs.existsSync(order)) return;
  const wanted = JSON.parse(fs.readFileSync(order, 'utf8'));
  fs.rmSync(order);
  void sendEvents(wanted, (event) => globalThis.__pumpedHub.publishSyntheticEvent(event))
    .then((sent) => fs.writeFileSync(path.join(directory, 'pump.done'), JSON.stringify(sent)));
};
setInterval(look, 50).unref();
