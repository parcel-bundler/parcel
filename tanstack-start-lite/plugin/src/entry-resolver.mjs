// Resolves the app's directory, which `parcel build` builds by default, to the server entry for the
// platform it's deployed to: its preset, `TANSTACK_START_LITE_PRESET` (`node` by default).
import {EntryResolver} from '@parcel/plugin';
import fs from 'node:fs';
import path from 'node:path';
import {fileURLToPath} from 'node:url';

const runtime = name => fs.readFileSync(fileURLToPath(new URL(`../runtime/${name}`, import.meta.url)), 'utf8');

export default new EntryResolver({
  resolve({path: dir, options}) {
    if (dir !== options.projectRoot) {
      return null;
    }
    const dist = options.defaultTargetOptions.distDir ?? path.join(dir, 'dist');
    const preset = options.env.TANSTACK_START_LITE_PRESET ?? 'node';
    switch (preset) {
      // `dist/server.js`, an HTTP server, with the browser's files in `dist/client`.
      case 'node':
        return [
          {
            filePath: path.join(dir, 'tanstack-start-lite-node.ts'),
            code: runtime('node.ts'),
            distEntry: path.join(dist, 'server.js'),
            target: {environment: 'node', includeNodeModules: true},
          },
        ];
      // `dist/worker.js`, a Cloudflare Worker, with the browser's files in `dist/client`, which
      // Cloudflare serves from the site's root (see the app's `wrangler.jsonc`).
      case 'cloudflare':
        return [
          {
            filePath: path.join(dir, 'tanstack-start-lite-cloudflare.ts'),
            code: runtime('cloudflare.ts'),
            distEntry: path.join(dist, 'worker.js'),
            target: {
              environment: 'node',
              includeNodeModules: true,
              outputFormat: 'esmodule',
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
