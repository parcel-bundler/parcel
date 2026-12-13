// The framework's server module, which the platform's entry (`node.ts`, `cloudflare.ts`) imports:
// the app's request handler, built with the browser entry it hydrates pages with.
// Imported as assets, the browser entry is built for browsers, and its files are known to the
// linker, which lists them in the start manifest the handler renders pages with.
import client from 'tanstack-start-lite:client-entry' with {type: 'assets', env: 'browser'};
import server from 'tanstack-start-lite:app-server-entry';

export const clientAssets = client;
export default server;
