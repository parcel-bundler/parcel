// Resolves the app's directory, which `parcel build` builds by default, to the server entry for the
// platform it's deployed to: its preset, `TANSTACK_START_LITE_PRESET` (`node` by default).
import {EntryResolver} from '@parcel/plugin';
import path from 'node:path';
import {runtime} from './shared.mjs';

export default new EntryResolver({
  resolve({path: dir, options, fs}) {
    if (dir !== options.projectRoot) {
      return null;
    }
    const dist = options.defaultTargetOptions.distDir ?? path.join(dir, 'dist');
    const preset = options.env.TANSTACK_START_LITE_PRESET ?? 'node';
    const defines = startDefines(options.mode !== 'production');
    switch (preset) {
      // `dist/server.js`, an HTTP server, with the browser's files in `dist/client`.
      case 'node':
        return [
          {
            filePath: path.join(dir, 'tanstack-start-lite-node.ts'),
            code: runtime(fs, 'node.ts'),
            distEntry: path.join(dist, 'server.js'),
            target: {environment: 'node', includeNodeModules: true, defines},
          },
        ];
      // `dist/worker.js`, a Cloudflare Worker, with the browser's files in `dist/client`, which
      // Cloudflare serves from the site's root (see the app's `wrangler.jsonc`).
      case 'cloudflare':
        return [
          {
            filePath: path.join(dir, 'tanstack-start-lite-cloudflare.ts'),
            code: runtime(fs, 'cloudflare.ts'),
            distEntry: path.join(dist, 'worker.js'),
            target: {
              // Resolves packages' `workerd` exports, imports built-ins with `node:`, outputs ES
              // modules, and `parcel run` runs it with wrangler.
              environment: 'workerd',
              includeNodeModules: true,
              defines,
              environments: {browser: {distDir: path.join(dist, 'client'), publicUrl: '/'}},
            },
          },
        ];
      default:
        throw new Error(
          `Unknown TANSTACK_START_LITE_PRESET ${JSON.stringify(preset)}: expected "node" or "cloudflare"`,
        );
    }
  },
});

/**
 * The constants Start's Vite plugin defines, which its packages read from `process.env` and
 * `import.meta.env`, as the defines of the server's target and the browser's, which inherits them.
 */
function startDefines(dev) {
  const values = {
    TSS_SERVER_FN_BASE: '/_serverFn/',
    TSS_ROUTER_BASEPATH: '/',
    TSS_SHELL: 'false',
    TSS_DEV_SERVER: dev ? 'true' : 'false',
    // Start's dev server serves route styles itself; Parcel's bundles have them.
    TSS_DEV_SSR_STYLES_ENABLED: 'false',
    TSS_DEV_SSR_STYLES_BASEPATH: '/',
    TSS_INLINE_CSS_ENABLED: 'false',
    TSS_DISABLE_CSRF_MIDDLEWARE_WARNING: 'false',
  };
  const defines = {};
  for (const [name, value] of Object.entries(values)) {
    defines[`process.env.${name}`] = JSON.stringify(value);
    defines[`import.meta.env.${name}`] = JSON.stringify(value);
  }
  return defines;
}
