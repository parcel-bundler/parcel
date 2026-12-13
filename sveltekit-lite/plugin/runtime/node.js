// The server entry for Node (the `node` preset, the default): an HTTP server that serves the
// browser's files, and passes every other request to the app's handler (`sveltekit-lite:server`).
import {createReadStream, existsSync, statSync} from 'node:fs';
import {createServer} from 'node:http';
import {dirname, extname, join, normalize} from 'node:path';
import {Readable} from 'node:stream';
import handle from 'sveltekit-lite:server';

// With `parcel run`, Parcel updates the modules this process runs when they change. Each request
// goes to the handler afresh, so updates to it are accepted rather than restarting the server.
if (module.hot) {
  module.hot.accept('sveltekit-lite:server');
}

const port = Number(process.env.PORT ?? 3000);
// The dist directory, where this file is: Parcel writes the browser's files to `client/` in it.
const distDir = dirname(process.argv[1]);

const types = {
  '.js': 'text/javascript',
  '.css': 'text/css',
  '.map': 'application/json',
  '.woff2': 'font/woff2',
  '.png': 'image/png',
  '.svg': 'image/svg+xml',
};

/** `req`, from Node's HTTP server, as a web request. */
function toRequest(req) {
  const url = new URL(`http://${req.headers.host ?? 'localhost'}${req.url ?? '/'}`);
  const headers = new Headers();
  for (const [name, value] of Object.entries(req.headers)) {
    for (const v of Array.isArray(value) ? value : value == null ? [] : [value]) {
      headers.append(name, v);
    }
  }
  const hasBody = req.method !== 'GET' && req.method !== 'HEAD';
  return new Request(url, {
    method: req.method,
    headers,
    body: hasBody ? Readable.toWeb(req) : undefined,
    // Node needs this to send a streamed body.
    duplex: hasBody ? 'half' : undefined,
  });
}

/** Sends a web response with Node's HTTP server. */
async function send(response, res) {
  const headers = [];
  for (const [name, value] of response.headers) {
    if (name === 'set-cookie') {
      continue;
    }
    headers.push(name, value);
  }
  for (const cookie of response.headers.getSetCookie()) {
    headers.push('set-cookie', cookie);
  }
  res.writeHead(response.status, headers);
  if (response.body) {
    Readable.fromWeb(response.body).pipe(res);
  } else {
    res.end();
  }
}

createServer(async (req, res) => {
  const pathname = decodeURIComponent(new URL(`http://localhost${req.url ?? '/'}`).pathname);
  const file = join(distDir, normalize(pathname));
  // Only the browser's files are public.
  if (file.startsWith(join(distDir, 'client/')) && existsSync(file) && statSync(file).isFile()) {
    res.writeHead(200, {'content-type': types[extname(file)] ?? 'application/octet-stream'});
    createReadStream(file).pipe(res);
    return;
  }
  try {
    await send(await handle(toRequest(req), {clientAddress: req.socket.remoteAddress}), res);
  } catch (error) {
    console.error(error);
    res.writeHead(500, {'content-type': 'text/plain'}).end('Internal server error');
  }
}).listen(port, () => {
  console.log(`sveltekit-lite listening on http://localhost:${port}`);
});
