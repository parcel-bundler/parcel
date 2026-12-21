// The server entry for Node (the `node` preset, the default): an HTTP server that serves the
// browser's files and pre-rendered pages, and passes every other request to the app's handler
// (`framework:server`). It also exports the handler, which `prerender-crawler` imports after
// `npm run build`, and only starts the server when it's run (`import.meta.main`).
import {createReadStream, existsSync, statSync} from 'node:fs';
import {createServer, type IncomingMessage, type ServerResponse} from 'node:http';
import {dirname, extname, join, normalize} from 'node:path';
import {Readable} from 'node:stream';
import handle from 'framework:server';

declare global {
  interface ImportMeta {
    /** Whether this module is the one Node ran, rather than imported. Node 24.2+. */
    main: boolean;
  }
}

// With `parcel run`, Parcel updates the modules this process runs when they change. Each request
// goes to the handler afresh, so updates to it are accepted rather than restarting the server.
if (module.hot) {
  module.hot.accept('framework:server');
}

const port = Number(process.env.PORT ?? 3000);
// The dist directory, where this file is: Parcel writes the browser's files to `client/` in it, and
// the server's other bundles to `server/`. Parcel replaces `import.meta.url` with the source file's
// URL, so it's found from the script Node runs instead. Imported, it only handles requests.
const distDir = import.meta.main ? dirname(process.argv[1]) : '';

const types: Record<string, string> = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript',
  '.css': 'text/css',
  '.map': 'application/json',
  '.woff2': 'font/woff2',
  '.png': 'image/png',
  '.svg': 'image/svg+xml',
};

/** `req`, from Node's HTTP server, as a web request. */
function toRequest(req: IncomingMessage): Request {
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
    body: hasBody ? (Readable.toWeb(req) as ReadableStream) : undefined,
    // @ts-expect-error Node needs this to send a streamed body.
    duplex: hasBody ? 'half' : undefined,
  });
}

/** Sends a web response with Node's HTTP server. */
function send(response: Response, res: ServerResponse) {
  res.writeHead(response.status, [...response.headers].flat());
  if (response.body) {
    Readable.fromWeb(response.body as any).pipe(res);
  } else {
    res.end();
  }
}

/** A file in `dir`, if `pathname` names one in it. */
function fileIn(dir: string, pathname: string): string | undefined {
  const file = join(dir, normalize(pathname));
  if (file.startsWith(dir + '/') && existsSync(file) && statSync(file).isFile()) {
    return file;
  }
}

/** The page pre-rendered for `pathname` by a production build, if any. */
function prerendered(pathname: string): string | undefined {
  // A development build's server renders every page, ignoring an earlier build's. The entry
  // resolver defines `__SOLID_START_LITE_DEV__`. (Declaring it here with `declare const` would stop
  // Parcel replacing it, as a declared variable.)
  // @ts-expect-error
  if (__SOLID_START_LITE_DEV__) {
    return undefined;
  }
  return fileIn(join(distDir, 'prerendered'), pathname === '/' ? '/index.html' : `${pathname}.html`);
}

export default {
  fetch(request: Request): Promise<Response> {
    return handle(request);
  },
};

// Only when it's run, not when `prerender-crawler` imports it for its handler.
if (import.meta.main) {
  createServer(async (req, res) => {
    const pathname = new URL(`http://localhost${req.url ?? '/'}`).pathname;
    // Only the browser's files, and pre-rendered pages, are public.
    const file = pathname.startsWith('/client/')
      ? fileIn(join(distDir, 'client'), pathname.slice('/client'.length))
      : req.method === 'GET' || req.method === 'HEAD'
        ? prerendered(pathname)
        : undefined;
    if (file) {
      res.writeHead(200, {'content-type': types[extname(file)] ?? 'application/octet-stream'});
      createReadStream(file).pipe(res);
      return;
    }
    try {
      send(await handle(toRequest(req)), res);
    } catch (error) {
      console.error(error);
      res.writeHead(500, {'content-type': 'text/plain'}).end('Internal server error');
    }
  }).listen(port, () => {
    console.log(`solid-start-lite listening on http://localhost:${port}`);
  });
}
