// A crowd of sessions for measure.mjs: the events other clients cause, and a
// stand-in for a server on another machine with more projects than the real one
// starts OpenCode for.
import http from 'node:http';

/** Publishes `perSecond` events a second for `seconds`; the last one gives the last session `title`. */
export function sendEvents({ sessions, perSecond, seconds, title }, publish) {
  const [began, all] = [Date.now(), perSecond * seconds];
  let sent = 0;
  return new Promise((resolve) => {
    const send = setInterval(() => {
      const due = Math.min(all, Math.floor((Date.now() - began) / 1000 * perSecond));
      for (; sent < due; sent += 1) {
        const [info, last] = [sessions[sent % sessions.length], sent === all - 1];
        // Half of them are work beginning and ending, half new titles.
        const payload = sent % 2 && !last
          ? { type: 'session.status', properties: { sessionID: info.id, status: { type: Math.floor(sent / sessions.length) % 2 ? 'busy' : 'idle' } } }
          : { type: 'session.updated', properties: { info: { ...info, title: last ? title : `${info.title} ${sent}`, time: { ...info.time, updated: Date.now() } } } };
        publish({ directory: info.directory, payload });
      }
      if (sent < all) return;
      clearInterval(send);
      resolve({ sent, ms: Date.now() - began });
    }, 5);
  });
}

/** Answers what the app asks for its list, from memory and in pages, to anyone. */
export async function crowdServer(count, projectCount) {
  const projects = Array.from({ length: projectCount }, (_, index) => ({ id: `crowd-${index}`, path: `/crowd/project-${index}` }));
  const sessions = Array.from({ length: count }, (_, index) => ({ id: `ses_${String(index).padStart(5, '0')}`, slug: `crowd-${index}`, projectID: 'global', version: '2.6.6', directory: projects[index % projectCount].path,
    title: `Session ${index} about ${['parsers', 'the build', 'a flaky test', 'colours'][index % 4]}`, time: { created: 1.7e12 - index * 60_000, updated: 1.7e12 - index * 60_000 } }));
  const streams = new Set();
  // `signedIn`: when the app was first told that it is let in.
  const remote = { sessions };
  const server = http.createServer((request, response) => {
    const { pathname, searchParams } = new URL(request.url, 'http://crowd');
    const answer = (value, headers = {}) => { response.writeHead(200, { 'Content-Type': 'application/json', ...headers }); response.end(JSON.stringify(value)); };
    if (pathname === '/api/global/event') {
      response.writeHead(200, { 'Content-Type': 'text/event-stream' });
      response.write('event: devryan.subscription-ready\ndata: {}\n\n');
      streams.add(response);
      response.once('close', () => streams.delete(response));
    } else if (pathname === '/health') answer({ status: 'ok', openchamberVersion: '2.0.16' });
    else if (pathname === '/auth/session') { remote.signedIn ??= Date.now(); answer({ authenticated: true, disabled: true }); }
    else if (pathname === '/api/config/settings') answer({ projects, activeProjectId: projects[0].id });
    else if (pathname === '/api/experimental/session') {
      const [from, limit] = [Number(searchParams.get('cursor') ?? 0), Number(searchParams.get('limit'))];
      answer(sessions.slice(from, from + limit), from + limit < count ? { 'X-Next-Cursor': String(from + limit) } : {});
    } else answer(pathname === '/api/session-activity' ? {} : []);
  });
  await new Promise((resolve) => { server.listen(0, '127.0.0.1', resolve); });
  let id = 0;
  return Object.assign(remote, {
    url: `http://127.0.0.1:${server.address().port}`,
    publish: (event) => { id += 1; for (const stream of streams) stream.write(`id: ${id}\ndata: ${JSON.stringify(event)}\n\n`); },
    end: () => new Promise((resolve) => { server.close(resolve); server.closeAllConnections(); }),
  });
}
