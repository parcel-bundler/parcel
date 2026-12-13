// The browser entry: SvelteKit's browser runtime with the app (`client/bundle.js`). SvelteKit's page
// boots it with `import(start).then(app => app.start(...))`, a native import of this module's
// bundle, which exports this module's exports, as no page Parcel built loads it (see `server.js`).
import {invalidateAll} from '$app/navigation';

export {start, app} from 'sveltekit-lite:kit-client';

if (module.hot) {
  // Code only the server runs changed, such as a `load` function in `+page.server.ts`. Rather than
  // reloading, the page keeps its state, and SvelteKit reruns its `load` functions, which reach
  // the new code.
  window.addEventListener('parcelhmrreload', event => {
    event.preventDefault();
    invalidateAll();
  });
}
