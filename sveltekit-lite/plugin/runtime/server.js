// The app's request handler: SvelteKit's own `Server`, created with the manifest the plugin
// generates. It speaks web requests and responses, so the same handler runs on every platform: the
// entry for the platform (`node.js`, `cloudflare.js`) serves the browser's files and passes it
// everything else.
import {configure} from 'sveltekit-lite:kit-server';
import {manifest} from 'sveltekit-lite:manifest';
// The browser entry, built for browsers: this import gives the files that load it in a page.
import client from 'sveltekit-lite:client' with {type: 'assets', env: 'browser'};

manifest.client = {
  // SvelteKit's page boots the browser's runtime with `import(start).then(app => app.start(...))`, a
  // native import of a module exporting `start`. That's the browser entry's bundle, which exports
  // its exports, and imports the other bundles it needs.
  start: client.scripts[0].url,
  // Preloaded with `modulepreload`, and the browser entry's styles linked in every page.
  imports: [
    ...client.scripts.map(script => script.url),
    ...client.preloads.filter(preload => preload.as === 'script').map(preload => preload.url),
  ],
  stylesheets: client.styles.map(style => style.url),
  fonts: [],
  uses_env_dynamic_public: false,
};

const env = globalThis.process?.env ?? {};
// Set by the app's build script for the pre-renderer (`prerender-crawler`), which imports the server
// in Node: SvelteKit renders as it does in `vite build`, with `building` true, and pages without
// `export const prerender = true` aren't pre-rendered.
const prerendering = Boolean(env.SVELTEKIT_LITE_PRERENDER);
const ready = configure({manifest, env, building: prerendering, prerendering}).then(async server => {
  await server.init();
  return server;
});

/** Responds to `request`, with SvelteKit. */
export default async function handle(request, {platform, clientAddress} = {}) {
  const server = await ready;
  const response = await server.respond(request, {
    platform,
    getClientAddress: () => clientAddress ?? '127.0.0.1',
    prerendering: prerendering
      ? {dependencies: new Map(), remote_responses: new Map(), resolved_route_ids: new Set()}
      : undefined,
  });
  // SvelteKit answers 204 for a page that isn't pre-rendered, which the crawler would write as an
  // empty page. A 404 makes it skip the page instead (with `--continue`).
  return prerendering && response.status === 204 ? new Response(null, {status: 404}) : response;
}
