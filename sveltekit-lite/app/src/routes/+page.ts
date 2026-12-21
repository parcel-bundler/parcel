import type { PageLoad } from './$types';

// Rendered once, by `npm run prerender` after a production build.
export const prerender = true;

// A universal load: runs on the server for the first page, and in the browser after navigating.
export const load: PageLoad = () => {
	return {
		greeting: 'Welcome to SvelteKit on Parcel'
	};
};
