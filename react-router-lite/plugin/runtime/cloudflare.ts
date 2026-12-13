// The server entry for Cloudflare Workers (the `cloudflare` preset). Cloudflare serves the browser's
// files itself, from the directory `wrangler.jsonc` names as the worker's assets, before the worker
// runs. Every other request comes here, and goes to React Router's request handler, with the
// server build the plugin generates (`framework:server-build`).
import {createRequestHandler, type ServerBuild} from 'react-router';
import * as build from 'framework:server-build';

const handler = createRequestHandler(build as unknown as ServerBuild, 'production');

export default {
  fetch(request: Request): Promise<Response> {
    return handler(request);
  },
};
