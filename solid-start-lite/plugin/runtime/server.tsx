// The framework's default server entry, built for Node, which the plugin's entry resolver generates
// in the app's directory when it doesn't have its own `server.tsx`. It renders the route matching
// each request.
import {createReadStream, existsSync} from 'node:fs';
import {createServer, type IncomingMessage, type ServerResponse} from 'node:http';
import {dirname, extname, join, normalize} from 'node:path';
import {Readable} from 'node:stream';
import {generateHydrationScript, renderToStream} from '@solidjs/web';
import {
  configureServerFunctionsServer,
  handleServerFunctionRequest,
} from '@solidjs/web/server-functions/server';
import {provideRequestEvent} from '@solidjs/web/storage';
import App, {Router} from 'framework:app';
// The browser's scripts and stylesheets for each route, which Solid needs to render lazy routes.
import {assets} from 'framework:client-manifest';
// Registers every server function in the app, so requests can call them before their routes load.
import 'framework:server-functions';
// The browser entry that hydrates the page: the app's `entry-client.tsx`, or the framework's default.
// It's built for browsers, and this import resolves to the files that load it in a page.
import client from 'framework:entry-client' with {type: 'assets', env: 'browser'};

// Server functions run with their request visible to `getRequestEvent()`.
configureServerFunctionsServer({provideEvent: provideRequestEvent});

const port = Number(process.env.PORT ?? 3000);
// The dist directory, where this file is: Parcel writes the server's other bundles to `server/` in
// it, and the browser's to `client/`. Parcel replaces `import.meta.url` with the source file's URL,
// so it's found from the script Node runs instead.
const distDir = dirname(process.argv[1]);

/** Renders the page at `url`, or returns `undefined` when no route matches it. */
export async function render(url: string): Promise<string | undefined> {
  if (Router.match(url).length === 0) {
    return undefined;
  }
  // Waits for the route's module, which the router loads lazily, and anything else it suspends on.
  const html = await renderToStream(() => <App url={url} />, {manifest: key => assets[key]});
  const styles = client.styles.map(style => `<link rel="stylesheet" href="${style.url}">`).join('');
  const preloads = client.preloads
    .map(preload =>
      preload.type === 'module'
        ? `<link rel="modulepreload" href="${preload.url}">`
        : `<link rel="preload" href="${preload.url}" as="${preload.as}"${preload.as === 'font' ? ' crossorigin' : ''}>`,
    )
    .join('');
  const scripts = client.scripts
    .map(script => `<script${script.type ? ` type="${script.type}"` : ''} src="${script.url}"></script>`)
    .join('');
  return `<!doctype html>
<html>
  <head><meta charset="utf-8"><title>solid-start-lite</title>${styles}${preloads}${generateHydrationScript()}</head>
  <body><div id="app">${html}</div>${scripts}</body>
</html>`;
}

const types: Record<string, string> = {
  '.js': 'text/javascript',
  '.css': 'text/css',
  '.map': 'application/json',
};

/** Calls a server function with a request from Node's HTTP server, which speaks web requests. */
async function callServerFunction(req: IncomingMessage, res: ServerResponse, url: URL) {
  const headers = new Headers();
  for (const [name, value] of Object.entries(req.headers)) {
    for (const v of Array.isArray(value) ? value : value == null ? [] : [value]) {
      headers.append(name, v);
    }
  }
  const hasBody = req.method !== 'GET' && req.method !== 'HEAD';
  const response = await handleServerFunctionRequest(
    new Request(url, {
      method: req.method,
      headers,
      body: hasBody ? (Readable.toWeb(req) as ReadableStream) : undefined,
      // @ts-expect-error Node needs this to send a streamed body.
      duplex: hasBody ? 'half' : undefined,
    }),
  );
  res.writeHead(response.status, [...response.headers].flat());
  if (response.body) {
    Readable.fromWeb(response.body as any).pipe(res);
  } else {
    res.end();
  }
}

if (process.env.SOLID_START_LITE_NO_LISTEN == null) {
  createServer(async (req, res) => {
    const url = new URL(req.url ?? '/', `http://${req.headers.host ?? 'localhost'}`);
    if (url.pathname === '/_server' || url.pathname.startsWith('/_server/')) {
      await callServerFunction(req, res, url);
      return;
    }
    const file = join(distDir, normalize(url.pathname));
    // Only browser bundles are public: the dist directory also holds the server's.
    if (url.pathname.startsWith('/client/') && file.startsWith(distDir) && existsSync(file)) {
      res.writeHead(200, {'content-type': types[extname(file)] ?? 'application/octet-stream'});
      createReadStream(file).pipe(res);
      return;
    }
    const html = await render(url.pathname);
    res.writeHead(html == null ? 404 : 200, {'content-type': 'text/html; charset=utf-8'});
    res.end(html ?? 'Not found');
  }).listen(port, () => {
    console.log(`solid-start-lite listening on http://localhost:${port}`);
  });
}
