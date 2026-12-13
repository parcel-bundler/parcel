// The app's request handler: SvelteKit's own `Server`, created with the manifest the plugin
// generates. It speaks web requests and responses, so the same handler runs on every platform: the
// entry for the platform (`node.js`, `cloudflare.js`) serves the browser's files and passes it
// everything else.
import {Server} from 'sveltekit-lite:kit-server';
import {manifest} from 'sveltekit-lite:manifest';
// The browser entry, built for browsers: this import gives the files that load it in a page.
import client from 'sveltekit-lite:client' with {type: 'assets', env: 'browser'};

// SvelteKit's page boots the browser's runtime with `import(start).then(app => app.start(...))`, a
// native import of a module exporting `start`, as Vite's chunks do. Parcel's bundles don't export
// their modules, so `start` is this small module, served here: it loads the browser's bundles, and
// calls the `start` the browser entry leaves on `globalThis`.
const START = `/${manifest.app_dir}/sveltekit-lite-start.js`;
const startModule =
  client.scripts.map(script => `import ${JSON.stringify(script.url)};\n`).join('') +
  'export const start = (...args) => globalThis.__sveltekit_lite_start(...args);\n';

manifest.client = {
  start: START,
  // Preloaded with `modulepreload`, and the browser entry's styles linked in every page.
  imports: [
    ...client.scripts.map(script => script.url),
    ...client.preloads.filter(preload => preload.as === 'script').map(preload => preload.url),
  ],
  stylesheets: client.styles.map(style => style.url),
  fonts: [],
  uses_env_dynamic_public: false,
};

const server = new Server(manifest);
const ready = server.init({env: globalThis.process?.env ?? {}});

/** Responds to `request`, with SvelteKit. */
export default async function handle(request, {platform, clientAddress} = {}) {
  if (new URL(request.url).pathname === START) {
    return new Response(startModule, {
      headers: {'content-type': 'text/javascript', 'cache-control': 'no-cache'},
    });
  }
  await ready;
  return server.respond(request, {
    platform,
    getClientAddress: () => clientAddress ?? '127.0.0.1',
  });
}
