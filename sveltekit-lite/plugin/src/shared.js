// What sveltekit-lite's plugins share: the app's SvelteKit project, the framework's specifiers, and
// its runtime files.
//
// Functions that read files take the `fs` to read them with: the `fs` Parcel gives each plugin
// call, so a change to the file only invalidates that call's result, or the `fs` module, whose
// reads rebuild everything, for what's kept between calls.
import path from 'path';
import * as kit from '../lib/kit.js';

export {kit};

/** How SvelteKit's runtime imports the modules it generates: `<sveltekit:generated>/server.js`. */
export const RUNTIME_SPECIFIER = '<sveltekit:generated>';
/** The browser's assets for each route node, which the linker generates. */
export const CLIENT_MANIFEST = 'sveltekit-lite:client-manifest';

/** The framework's runtime file `name` (see `runtime/`). */
export function readRuntime(fs, name) {
  return fs.readFileSync(path.join(import.meta.dirname, '..', 'runtime', name), 'utf8');
}

/** Finds the directory of the package `name` from `dir`, as Node would. */
export function findPackage(fs, dir, name) {
  for (let d = dir; ; d = path.dirname(d)) {
    let candidate = path.join(d, 'node_modules', name);
    if (fs.existsSync(path.join(candidate, 'package.json'))) {
      return fs.realpathSync(candidate);
    }
    if (path.dirname(d) === d) {
      throw new Error(`sveltekit-lite: could not find ${name} from ${dir}`);
    }
  }
}

/**
 * The app's SvelteKit config, validated and resolved by SvelteKit, and what the plugins derive
 * from it. SvelteKit 3 reads its config from the options of its Vite plugin; without Vite, it's the
 * default export of `svelte.config.js`. That's loaded with `import()`, whose module Parcel's
 * runtime keeps, so an edit to it rebuilds everything, as it does under Vite.
 */
export async function loadProject(options, fs) {
  let root = options.projectRoot;
  let dev = options.mode !== 'production';
  let file = path.join(root, 'svelte.config.js');
  let raw = fs.existsSync(file) ? ((await import(file)).default ?? {}) : {};
  let {svelte_config} = kit.split_config(raw);
  // Kit's default version is the time the config was loaded, which would differ between Parcel's
  // workers, and between the server and browser builds, which must agree on the global it names.
  svelte_config.version = {name: 'sveltekit-lite', ...svelte_config.version};
  let config = kit.process_config(kit.validate_config(svelte_config), root);
  let kitDir = findPackage(fs, root, '@sveltejs/kit');
  if (!fs.existsSync(config.files.errorTemplate)) {
    // Kit finds its default next to its own config code, which the plugin bundles (see
    // `build/kit.js`), so it's given explicitly.
    config.files.errorTemplate = path.join(kitDir, 'src/core/config/default-error.html');
  }
  return {
    root,
    dev,
    config,
    kitDir,
    runtime: path.join(kitDir, 'src/runtime'),
    generated: path.join(config.outDir, 'generated', dev ? 'dev' : 'build'),
    globalName: kit.get_global_name(config.version.name, dev),
    // Logs how long compiling and generating take, with `SVELTEKIT_LITE_TIMINGS` set.
    timings: Boolean(options.env.SVELTEKIT_LITE_TIMINGS),
  };
}

/** Whether code in `target` runs on a server. */
export function isServer(target) {
  return target.environment !== 'browser' && target.isServer();
}
