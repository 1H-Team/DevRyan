// The server half of live-session.mjs (forked by it with the private profile's
// environment): starts the server's own composition, runs the session over its
// HTTP API as the local owner (a session the server issues to its own loopback
// caller, no password), answers the parent over IPC and stops the server.
import { createV2MessageId } from '../../packages/web/server/lib/opencode/v2/admission.js';

const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
async function waitFor(read, accept, what, timeout = 120_000) {
  const deadline = Date.now() + timeout;
  for (;;) {
    const value = await read();
    if (accept(value)) return value;
    if (Date.now() > deadline) throw new Error(`${what} within ${timeout} ms`);
    await pause(250);
  }
}

const input = await new Promise((resolve) => process.once('message', resolve));
const { startServer } = await import('../../packages/web/server/lib/edge/start-server.js');
let server = null;
let answer;
try {
  server = await startServer({ host: '127.0.0.1', port: 0, attachSignals: false });
  const origin = `http://127.0.0.1:${server.getPort()}`;
  await waitFor(() => server.isReady(), Boolean, 'the server was not ready');
  const owner = await server.issueLocalOwnerSession();
  const query = `directory=${encodeURIComponent(input.workspace)}`;
  const api = async (route, body) => {
    const response = await fetch(origin + route, { method: body === undefined ? 'GET' : 'POST',
      headers: { origin, cookie: `${owner.name}=${owner.value}`, 'content-type': 'application/json', 'x-devryan-csrf': '1', 'x-opencode-directory': encodeURIComponent(input.workspace) },
      ...(body === undefined ? {} : { body: JSON.stringify(body) }), signal: AbortSignal.timeout(30_000) });
    if (!response.ok) throw new Error(`${route.split('?')[0]} answered HTTP ${response.status}`);
    return response.status === 204 ? null : response.json();
  };
  const model = { providerID: 'devryan-smoke', modelID: 'smoke-write' };
  const session = await api(`/api/session?${query}`, { title: 'Host channel recording', model: { ...model, variant: 'high' }, agent: 'builder' });
  const settle = async (text) => {
    const messageID = createV2MessageId();
    await api(`/api/session/${session.id}/prompt_async?${query}`, { messageID, agent: 'builder', variant: 'high', model, parts: [{ type: 'text', text }] });
    await waitFor(() => api(`/api/session/${session.id}/message?${query}`),
      (list) => list.some((row) => row.info.role === 'assistant' && row.info.parentID === messageID && row.info.time?.completed), 'the prompt did not settle');
    await waitFor(() => api(`/api/session/status?${query}`), (status) => !status[session.id] || status[session.id].type === 'idle', 'the session stayed busy');
    // Read again once idle: the first completed assistant may be only the turn's first step (a tool call).
    const rows = await api(`/api/session/${session.id}/message?${query}`);
    const reply = rows.filter((row) => row.info.role === 'assistant' && row.info.parentID === messageID);
    return { messageID, assistants: reply.length, errors: reply.filter((row) => row.info.error).map((row) => row.info.error?.name ?? 'error'),
      text: reply.flatMap((row) => row.parts).filter((part) => part.type === 'text').map((part) => part.text).join(''),
      tools: reply.flatMap((row) => row.parts).filter((part) => part.type === 'tool').map((part) => `${part.tool}:${part.state?.status}`) };
  };
  const toolTurn = await settle(input.toolPrompt);
  const replyTurn = await settle('Reply exactly: DevRyan live QA ready.');
  const passed = toolTurn.errors.length === 0 && replyTurn.errors.length === 0 && toolTurn.tools.length >= 2 && toolTurn.tools.every((tool) => tool.endsWith(':completed'))
    && replyTurn.text.includes('DevRyan live QA ready.');
  answer = { status: passed ? 'passed' : 'failed', sessionID: session.id, toolTurn, replyTurn };
} catch (error) {
  answer = { status: 'failed', error: String(error?.stack ?? error).slice(0, 4000) };
} finally {
  try { await server?.stop?.({ exitProcess: false }); } catch (error) { answer = { ...answer, status: 'failed', stopError: String(error?.message ?? error) }; }
}
// Tagged: the server itself sends its startup `devryan:ready` over the same IPC channel.
process.stderr.write(`[live-server] ${JSON.stringify(answer).slice(0, 4000)}\n`);
process.send({ type: 'live-session-answer', answer }, () => process.exit(answer.status === 'passed' ? 0 : 1));
