// The framework's default request handler, which `framework:server` resolves to when the app doesn't
// have its own `server.tsx`. It speaks web requests and responses, so the same handler runs on every
// platform: the entry for the platform (`node.ts`, `cloudflare.ts`) serves the browser's files and
// passes it everything else.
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

/** Responds to `request`: calls a server function, or renders the page it's for. */
export default async function handle(request: Request): Promise<Response> {
  const url = new URL(request.url);
  if (url.pathname === '/_server' || url.pathname.startsWith('/_server/')) {
    return handleServerFunctionRequest(request);
  }
  const html = await render(url.pathname);
  return new Response(html ?? 'Not found', {
    status: html == null ? 404 : 200,
    headers: {'content-type': 'text/html; charset=utf-8'},
  });
}
