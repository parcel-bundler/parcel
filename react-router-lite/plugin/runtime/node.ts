// The server entry for Node (the `node` preset, the default): an HTTP server that serves the
// browser's files, and passes every other request to React Router's request handler, with the
// server build the plugin generates (`framework:server-build`).
import {createReadStream, existsSync, statSync} from 'node:fs';
import {createServer, type IncomingMessage, type ServerResponse} from 'node:http';
import {dirname, extname, join, normalize} from 'node:path';
import {Readable} from 'node:stream';
import {createRequestHandler, type ServerBuild} from 'react-router';
import * as serverBuild from 'framework:server-build';

// With `parcel run`, Parcel updates the modules this process runs when they change. The server
// build is accepted rather than restarting the server, and each request gets the latest one.
let build = serverBuild as unknown as ServerBuild;
if (module.hot) {
  module.hot.accept('framework:server-build', () => {
    build = require('framework:server-build');
  });
}

const mode = process.env.NODE_ENV === 'production' ? 'production' : 'development';
const handler = createRequestHandler(() => build, mode);

const port = Number(process.env.PORT ?? 3000);
// The dist directory, where this file is: Parcel writes the browser's files to `client/` in it.
const distDir = dirname(process.argv[1]);
const clientDir = join(distDir, 'client/');

const types: Record<string, string> = {
  '.js': 'text/javascript',
  '.css': 'text/css',
  '.map': 'application/json',
  '.woff2': 'font/woff2',
  '.png': 'image/png',
  '.svg': 'image/svg+xml',
};

/** `req`, from Node's HTTP server, as a web request. */
function toRequest(req: IncomingMessage, res: ServerResponse): Request {
  const url = new URL(`http://${req.headers.host ?? 'localhost'}${req.url ?? '/'}`);
  const headers = new Headers();
  for (const [name, value] of Object.entries(req.headers)) {
    for (const v of Array.isArray(value) ? value : value == null ? [] : [value]) {
      headers.append(name, v);
    }
  }
  const controller = new AbortController();
  res.on('close', () => controller.abort());
  const hasBody = req.method !== 'GET' && req.method !== 'HEAD';
  return new Request(url, {
    method: req.method,
    headers,
    signal: controller.signal,
    body: hasBody ? (Readable.toWeb(req) as ReadableStream) : undefined,
    // @ts-expect-error Node needs this to send a streamed body.
    duplex: hasBody ? 'half' : undefined,
  });
}

/** Sends a web response with Node's HTTP server. */
function send(response: Response, res: ServerResponse) {
  const headers: [string, string][] = [];
  for (const [name, value] of response.headers) {
    if (name !== 'set-cookie') headers.push([name, value]);
  }
  for (const cookie of response.headers.getSetCookie()) {
    headers.push(['set-cookie', cookie]);
  }
  res.writeHead(response.status, headers.flat());
  if (response.body) {
    Readable.fromWeb(response.body as any).pipe(res);
  } else {
    res.end();
  }
}

createServer(async (req, res) => {
  const pathname = new URL(`http://localhost${req.url ?? '/'}`).pathname;
  const file = join(distDir, normalize(decodeURIComponent(pathname)));
  // Only the browser's files are public.
  if (file.startsWith(clientDir) && existsSync(file) && statSync(file).isFile()) {
    res.writeHead(200, {
      'content-type': types[extname(file)] ?? 'application/octet-stream',
      // Content hashed names never change, so they're cached for good.
      'cache-control': /-[a-z0-9]{8}\.\w+$/.test(file) && mode === 'production'
        ? 'public, max-age=31536000, immutable'
        : 'no-cache',
    });
    createReadStream(file).pipe(res);
    return;
  }
  try {
    send(await handler(toRequest(req, res)), res);
  } catch (error) {
    console.error(error);
    res.writeHead(500, {'content-type': 'text/plain'}).end('Internal server error');
  }
}).listen(port, () => {
  console.log(`react-router-lite listening on http://localhost:${port}`);
});
