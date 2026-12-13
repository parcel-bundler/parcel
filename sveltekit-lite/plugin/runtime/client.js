// The browser entry: SvelteKit's browser runtime with the app (`client/bundle.js`), whose `start`
// SvelteKit's page calls through the server's start module (see `server.js`).
import {start} from 'sveltekit-lite:kit-client';
import {invalidateAll} from '$app/navigation';

globalThis.__sveltekit_lite_start = start;

if (module.hot) {
  // Code only the server runs changed, such as a `load` function in `+page.server.ts`. Rather than
  // reloading, the page keeps its state, and SvelteKit reruns its `load` functions, which reach
  // the new code.
  window.addEventListener('parcelhmrreload', event => {
    event.preventDefault();
    invalidateAll();
  });
}
