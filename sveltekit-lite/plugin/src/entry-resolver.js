// Resolves the app's directory, which `parcel build` builds by default, to the server entry for the
// platform it's deployed to: its preset, `SVELTEKIT_LITE_PRESET` (`node` by default, or
// `cloudflare`). The entry serves the browser's files and passes other requests to SvelteKit's
// `Server`, through `runtime/server.js`.
import {EntryResolver} from '@parcel/plugin';
import path from 'path';
import {readRuntime} from './shared.js';

export default new EntryResolver({
  resolve({path: dir, options, fs}) {
    if (dir !== options.projectRoot) {
      return null;
    }
    let dist = options.defaultTargetOptions.distDir ?? path.join(dir, 'dist');
    let preset = options.env.SVELTEKIT_LITE_PRESET ?? 'node';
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
              environments: {browser: {distDir: path.join(dist, 'client'), publicUrl: '/client/'}},
            },
          },
        ];
      // `dist/worker.js`, with the browser's files in `dist/client`, which Cloudflare serves from
      // the site's root (see `wrangler.jsonc`).
      case 'cloudflare':
        return [
          {
            filePath: path.join(dir, 'sveltekit-lite-cloudflare.js'),
            code: readRuntime(fs, 'cloudflare.js'),
            distEntry: path.join(dist, 'worker.js'),
            target: {
              environment: 'node',
              outputFormat: 'esmodule',
              includeNodeModules: true,
              environments: {browser: {distDir: path.join(dist, 'client'), publicUrl: '/'}},
            },
          },
        ];
      default:
        throw new Error(
          `Unknown SVELTEKIT_LITE_PRESET ${JSON.stringify(preset)}: expected "node" or "cloudflare"`,
        );
    }
  },
});
