// The app's request handler: SvelteKit's own `Server`, created with the manifest the plugin
// generates. It speaks web requests and responses, so the same handler runs on every platform: the
// entry for the platform (`node.js`, `cloudflare.js`) serves the browser's files and passes it
// everything else.
import {Server} from 'sveltekit-lite:kit-server';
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

const server = new Server(manifest);
const ready = server.init({env: globalThis.process?.env ?? {}});

/** Responds to `request`, with SvelteKit. */
export default async function handle(request, {platform, clientAddress} = {}) {
  await ready;
  return server.respond(request, {
    platform,
    getClientAddress: () => clientAddress ?? '127.0.0.1',
  });
}
