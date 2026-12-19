// The server entry for Vercel (the `vercel` preset): a Node.js function's web handler. Vercel serves
// the browser's files itself, from the Build Output API's static directory. Every other request
// comes here, and goes to the app's handler.
import server from 'tanstack-start-lite:server-entry';

export default {
  fetch(request: Request): Promise<Response> {
    return server.fetch(request);
  },
};
