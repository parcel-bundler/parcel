// Resolves the app's directory, which `parcel build` builds by default, to the server entry for the
// platform it's deployed to: its preset, `SVELTEKIT_LITE_PRESET` (`node` by default, or
// `cloudflare`). The entry serves the browser's files and passes other requests to SvelteKit's
// `Server`, through `runtime/server.js`.
import {EntryResolver} from '@parcel/plugin';
import path from 'path';
import {cloudflareEntries, cloudflareOutputs} from 'adapters-lite/cloudflare';
import {vercelEntries, vercelOutputs} from 'adapters-lite/vercel';
import {kit, loadProject, readRuntime} from './shared.js';

export default new EntryResolver({
  async resolve({path: dir, options, fs}) {
    if (dir !== options.projectRoot) {
      return null;
    }
    let dist = options.defaultTargetOptions.distDir ?? path.join(dir, 'dist');
    let preset = options.env.SVELTEKIT_LITE_PRESET ?? 'node';
    let project = await loadProject(options, fs);
    let defines = constants(project, false);
    let browserDefines = constants(project, true);
    switch (preset) {
      // `dist/server.js`, with the browser's files in `dist/client`, served at `/client/`.
      case 'node':
        return [
          {
            filePath: path.join(dir, 'sveltekit-lite-node.js'),
            code: readRuntime(fs, 'node.js'),
            distEntry: path.join(dist, 'server.js'),
            target: {
              environment: 'node',
              outputFormat: 'esmodule',
              includeNodeModules: true,
              defines,
              environments: {
                browser: {distDir: path.join(dist, 'client'), publicUrl: '/client/', defines: browserDefines},
              },
            },
          },
        ];
      // `dist/worker.js`, with the browser's files in `dist/client`, which Cloudflare serves from
      // the site's root, and the wrangler config generated from the app's.
      case 'cloudflare':
        return cloudflareEntries({
          dist,
          entry: {
            filePath: cloudflareWorker(dir),
            code: readRuntime(fs, 'cloudflare.js'),
          },
          target: {
            includeNodeModules: true,
            defines,
            environments: {browser: {defines: browserDefines}},
          },
        });
      // A Vercel function, in `.vercel/output`, with the browser's files as its static files.
      case 'vercel':
        return vercelEntries({
          dir,
          entry: {filePath: vercelServer(dir), code: readRuntime(fs, 'vercel.js')},
          target: {
            includeNodeModules: true,
            defines,
            environments: {browser: {defines: browserDefines}},
          },
        });
      default:
        throw new Error(
          `Unknown SVELTEKIT_LITE_PRESET ${JSON.stringify(preset)}: expected "node", "cloudflare" or "vercel"`,
        );
    }
  },

  // The platform's config, naming the server's bundles.
  generateOutputs({path: dir, options, bundleGraph, fs}) {
    switch (options.env.SVELTEKIT_LITE_PRESET) {
      case 'cloudflare':
        return cloudflareOutputs({dir, worker: cloudflareWorker(dir), bundleGraph, fs});
      case 'vercel':
        return vercelOutputs({dir, server: vercelServer(dir), bundleGraph, fs});
    }
    return null;
  },
});

function cloudflareWorker(dir) {
  return path.join(dir, 'sveltekit-lite-cloudflare.js');
}

function vercelServer(dir) {
  return path.join(dir, 'sveltekit-lite-vercel.js');
}

/**
 * The build-time constants of SvelteKit's runtime, as its Vite plugin defines them (see `define` in
 * `src/exports/vite/index.js`), for the server's code or the browser's. The bundle strategy is
 * always `single`: Parcel splits the browser's code by route itself.
 */
function constants(project, browser) {
  let {config, dev, globalName} = project;
  let s = kit.s;
  return {
    __SVELTEKIT_APP_DIR__: s(config.appDir),
    __SVELTEKIT_APP_VERSION__: s(config.version.name),
    // Version checks fetch `_app/version.json`, which isn't written.
    __SVELTEKIT_APP_VERSION_CHECKS_ENABLED__: 'false',
    __SVELTEKIT_APP_VERSION_FILE__: s(`${config.appDir}/version.json`),
    __SVELTEKIT_APP_VERSION_POLL_INTERVAL__: '0',
    __SVELTEKIT_EMBEDDED__: s(config.embedded),
    __SVELTEKIT_FORK_PRELOADS__: s(config.experimental.forkPreloads),
    __SVELTEKIT_PATHS_ASSETS__: s(config.paths.assets),
    __SVELTEKIT_PATHS_BASE__: s(config.paths.base),
    __SVELTEKIT_PATHS_RELATIVE__: s(config.paths.relative),
    __SVELTEKIT_PATHS_ORIGIN__: s(config.paths.origin) ?? 'undefined',
    __SVELTEKIT_CLIENT_ROUTING__: s(config.router.resolution === 'client'),
    __SVELTEKIT_HASH_ROUTING__: s(config.router.type === 'hash'),
    __SVELTEKIT_SERVER_TRACING_ENABLED__: 'false',
    __SVELTEKIT_SUPPORTS_ASYNC__: s(config.compilerOptions?.experimental?.async ?? false),
    __SVELTEKIT_DEV__: s(dev),
    __SVELTEKIT_GLOBAL_NAME__: s(globalName),
    __SVELTEKIT_CSRF_CHECK_ORIGIN__: s(!config.csrf.trustedOrigins.includes('*')),
    __SVELTEKIT_LINK_HEADER_PRELOAD__: s(config.output.linkHeaderPreload),
    __SVELTEKIT_SERVICE_WORKER__: 'false',
    __SVELTEKIT_ADAPTER_NAME__: s('sveltekit-lite'),
    __SVELTEKIT_HAS_SERVER_LOAD__: 'true',
    __SVELTEKIT_HAS_UNIVERSAL_LOAD__: 'true',
    __SVELTEKIT_HAS_REROUTE__: 'true',
    __SVELTEKIT_PAYLOAD__: browser ? `globalThis.${globalName}` : '{}',
    // Kit's build records which features each chunk uses, for adapters. Nothing reads it here.
    __SVELTEKIT_TRACK__: '(() => {})',
  };
}
