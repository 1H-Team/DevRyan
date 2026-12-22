import { execFile, spawn } from 'node:child_process';
import fs from 'node:fs/promises';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import tls from 'node:tls';
import { promisify } from 'node:util';

// Test-only. Serves `https://<host>` from a local request handler per host, so
// Git in a test talks to the real host name (and formats its credential
// prompts for it) while nothing leaves the machine. Git reaches the hosts
// through a CONNECT proxy on 127.0.0.1 that terminates TLS with a throwaway
// self-signed certificate made by the openssl command-line tool.

const execFileAsync = promisify(execFile);
let secureContext = null;

const testSecureContext = () => {
  secureContext ||= (async () => {
    const directory = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-test-certificate-'));
    try {
      const keyFile = path.join(directory, 'key.pem');
      const certificateFile = path.join(directory, 'certificate.pem');
      await execFileAsync('openssl', [
        'req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '1', '-subj', '/CN=devryan-test',
        '-keyout', keyFile, '-out', certificateFile,
      ]);
      return tls.createSecureContext({ key: await fs.readFile(keyFile), cert: await fs.readFile(certificateFile) });
    } finally {
      await fs.rm(directory, { recursive: true, force: true });
    }
  })();
  return secureContext;
};

// `handlers` maps a host name to an HTTP request handler. Returns the global Git
// configuration lines that send those hosts, and only those, through the
// proxy without verifying the certificate, and `close`, which ends every
// connection.
export const startHttpsHosts = async (handlers) => {
  const context = await testSecureContext();
  const servers = new Map(Object.entries(handlers).map(([host, handler]) => [host, http.createServer(handler)]));
  const sockets = new Set();
  const proxy = http.createServer((_request, response) => response.writeHead(405).end());
  proxy.on('connection', (socket) => {
    sockets.add(socket);
    socket.on('error', () => {});
    socket.on('close', () => sockets.delete(socket));
  });
  proxy.on('connect', (request, socket, head) => {
    const target = /^([^:]+):443$/.exec(request.url || '');
    const server = target ? servers.get(target[1].toLowerCase()) : undefined;
    if (!server) {
      socket.end('HTTP/1.1 403 Forbidden\r\n\r\n');
      return;
    }
    socket.write('HTTP/1.1 200 Connection Established\r\n\r\n');
    if (head.length > 0) socket.unshift(head);
    const secure = new tls.TLSSocket(socket, { isServer: true, secureContext: context });
    secure.on('error', () => {});
    server.emit('connection', secure);
  });
  await new Promise((resolve) => proxy.listen(0, '127.0.0.1', resolve));
  const proxyUrl = `http://127.0.0.1:${proxy.address().port}`;
  return {
    gitConfig: [...servers.keys()].flatMap((host) => [
      `[http "https://${host}"]`,
      `\tproxy = ${proxyUrl}`,
      '\tsslVerify = false',
    ]),
    close: async () => {
      const closed = new Promise((resolve) => proxy.close(resolve));
      for (const socket of sockets) socket.destroy();
      await closed;
    },
  };
};

// Serves the repositories under `projectRoot` through `git http-backend` to
// requests that carry `x-access-token` and `token`; any other gets a 401.
export const gitHttpHandler = ({ gitBinary, projectRoot, token }) => (request, response) => {
  const expected = `Basic ${Buffer.from(`x-access-token:${token}`).toString('base64')}`;
  if (request.headers.authorization !== expected) {
    response.writeHead(401, { 'WWW-Authenticate': 'Basic realm="devryan-test"' }).end();
    return;
  }
  const url = new URL(request.url, 'http://127.0.0.1');
  const backend = spawn(gitBinary, ['http-backend'], {
    env: {
      PATH: process.env.PATH,
      HOME: path.join(projectRoot, 'no-home'),
      GIT_CONFIG_NOSYSTEM: '1',
      GIT_PROJECT_ROOT: projectRoot,
      GIT_HTTP_EXPORT_ALL: '1',
      PATH_INFO: url.pathname,
      QUERY_STRING: url.search.slice(1),
      REQUEST_METHOD: request.method,
      CONTENT_TYPE: request.headers['content-type'] || '',
      REMOTE_USER: 'principal',
      REMOTE_ADDR: '127.0.0.1',
      ...(request.headers['content-encoding'] ? { HTTP_CONTENT_ENCODING: request.headers['content-encoding'] } : {}),
      ...(request.headers['git-protocol'] ? { GIT_PROTOCOL: request.headers['git-protocol'] } : {}),
    },
  });
  request.pipe(backend.stdin);
  backend.stderr.resume();
  const chunks = [];
  backend.stdout.on('data', (chunk) => chunks.push(chunk));
  backend.stdout.on('end', () => {
    const output = Buffer.concat(chunks);
    const end = output.indexOf('\r\n\r\n');
    let status = 200;
    const headers = {};
    for (const line of output.subarray(0, Math.max(end, 0)).toString('latin1').split('\r\n').filter(Boolean)) {
      const separator = line.indexOf(':');
      const name = line.slice(0, separator).trim();
      const value = line.slice(separator + 1).trim();
      if (name.toLowerCase() === 'status') status = Number.parseInt(value, 10);
      else headers[name] = value;
    }
    response.writeHead(end < 0 ? 500 : status, headers).end(output.subarray(end + 4));
  });
};
