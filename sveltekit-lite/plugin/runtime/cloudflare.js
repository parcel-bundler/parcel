// The server entry for Cloudflare Workers (the `cloudflare` preset). Cloudflare serves the browser's
// files itself, from the directory `wrangler.jsonc` names as the worker's assets, before the worker
// runs. Every other request comes here, and goes to the app's handler (`sveltekit-lite:server`).
import handle from 'sveltekit-lite:server';

export default {
  fetch(request, env, context) {
    return handle(request, {
      platform: {env, context},
      clientAddress: request.headers.get('cf-connecting-ip') ?? undefined,
    });
  },
};
