// The server entry for Cloudflare Workers (the `cloudflare` preset). Cloudflare serves the browser's
// files itself, from the directory `wrangler.jsonc` names as the worker's assets, before the worker
// runs. Every other request comes here, and goes to the app's handler (`framework:server`).
import handle from 'framework:server';

export default {
  fetch(request: Request): Promise<Response> {
    return handle(request);
  },
};
