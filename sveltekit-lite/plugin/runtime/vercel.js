// The server entry for Vercel (the `vercel` preset): a Node.js function's web handler. Vercel serves
// the browser's files itself, from the Build Output API's static directory. Every other request
// comes here, and goes to the app's handler (`sveltekit-lite:server`).
import handle from 'sveltekit-lite:server';

export default {
  fetch(request) {
    return handle(request, {
      // The client's address, then those of any proxies in front of Vercel's.
      clientAddress: request.headers.get('x-forwarded-for')?.split(',')[0].trim(),
    });
  },
};
