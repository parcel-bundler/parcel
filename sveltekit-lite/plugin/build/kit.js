// SvelteKit's own build-time code that the plugin reuses: config validation, the route manifest it
// derives from `src/routes`, and the generators for the modules it writes to
// `.svelte-kit/generated`. Kit doesn't export these, and two of their imports don't load in
// Parcel's QuickJS plugin runtime (`vite`, and `styleText` from `node:util`), so `npm run build`
// bundles them with Parcel into `lib/kit.js`, with those two replaced (see `resolver.js`).
export {
  split_config,
  validate_config,
  process_config,
  load_template,
  load_error_page,
} from '../node_modules/@sveltejs/kit/src/core/config/index.js';
export {default as create_manifest_data} from '../node_modules/@sveltejs/kit/src/core/sync/create_manifest_data/index.js';
export {write_client_manifest} from '../node_modules/@sveltejs/kit/src/core/sync/write_client_manifest.js';
export {write_server} from '../node_modules/@sveltejs/kit/src/core/sync/write_server.js';
export {write_app_manifest} from '../node_modules/@sveltejs/kit/src/core/sync/write_app_manifest.js';
export {create_env_modules} from '../node_modules/@sveltejs/kit/src/core/env.js';
export {get_global_name, get_mime_lookup} from '../node_modules/@sveltejs/kit/src/core/utils.js';
export {s} from '../node_modules/@sveltejs/kit/src/utils/misc.js';
// The modules kit "wrote", by path, and the file system it reads (see `resolver.js`).
export {files, setGeneratedDir, setFs} from 'node:fs';
