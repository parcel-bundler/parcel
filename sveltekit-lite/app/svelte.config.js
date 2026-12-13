// SvelteKit's configuration. SvelteKit 3 reads it from the options of its Vite plugin
// (`sveltekit({...})` in `vite.config.js`); without Vite, sveltekit-lite reads the same object from
// here.
/** @type {import('@sveltejs/kit').Config} */
export default {
	compilerOptions: {
		runes: true
	}
};
