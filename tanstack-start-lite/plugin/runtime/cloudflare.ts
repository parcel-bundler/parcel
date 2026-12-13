// The server entry for Cloudflare Workers (the `cloudflare` preset). Cloudflare serves the browser's
// files itself, from the directory `wrangler.jsonc` names as the worker's assets, before the worker
// runs. Every other request comes here, and goes to the app's handler.
import server from 'tanstack-start-lite:server-entry';

export default {
  fetch(request: Request): Promise<Response> {
    return server.fetch(request);
  },
};
