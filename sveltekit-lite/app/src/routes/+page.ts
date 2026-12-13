import type { PageLoad } from './$types';

// A universal load: runs on the server for the first page, and in the browser after navigating.
export const load: PageLoad = () => {
	return {
		greeting: 'Welcome to SvelteKit on Parcel'
	};
};
