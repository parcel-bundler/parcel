// The Cloudflare Workers adapter. A framework's entry resolver calls `cloudflareEntries` for its
// worker entry, and its linker calls `generateCloudflareEntry` for the entries that returns.
//
// The app's wrangler config (`wrangler.jsonc` or `wrangler.json`) only holds what the app owns:
// its name, compatibility date, bindings and so on. The adapter generates the config wrangler
// deploys and runs, `dist/wrangler.json`, from it and the bundle graph: the worker's bundle, the
// modules it loads, the browser's files as its assets, and `nodejs_compat`, since workerd targets
// import Node's built-ins. It also writes `.wrangler/deploy/config.json`, which points wrangler's
// commands in the app at the generated config, as Cloudflare's Vite plugin does.
import {code, join, bundleName} from '@parcel/plugin';
import path from 'node:path';

const GENERATED = 'adapters-lite-cloudflare';

/**
 * The entries of a worker: `entry` (its `filePath`, and `code` if generated), as `dist/worker.js`,
 * with `target`'s options, and the generated wrangler config and its redirect. The browser's files
 * go in `dist/client`, which Cloudflare serves from the site's root.
 */
export function cloudflareEntries({dir, dist, fs, entry, target = {}}) {
  let config = readWranglerConfig(dir, fs);
  let clientDist = path.join(dist, 'client');
  let workerTarget = {
    ...target,
    // Resolves packages' `workerd` exports, imports built-ins with `node:`, outputs ES modules,
    // and `parcel run` runs it with wrangler.
    environment: 'workerd',
    distDir: dist,
    environments: {
      ...target.environments,
      browser: {distDir: clientDist, publicUrl: '/', ...target.environments?.browser},
    },
  };
  let wranglerJson = path.join(dist, 'wrangler.json');
  return [
    {...entry, distEntry: path.join(dist, 'worker.js'), target: workerTarget},
    {
      filePath: path.join(dir, GENERATED, 'wrangler.json'),
      // The generator's input.
      code: JSON.stringify({config, worker: entry.filePath, dist, clientDist}),
      distEntry: wranglerJson,
      generated: true,
      target: {environment: 'workerd', distDir: dist},
    },
    {
      filePath: path.join(dir, GENERATED, 'redirect.json'),
      code: JSON.stringify({
        configPath: path.relative(path.join(dir, '.wrangler/deploy'), wranglerJson),
      }),
      distEntry: path.join(dir, '.wrangler/deploy/config.json'),
      target: {environment: 'workerd', distDir: dist},
    },
  ];
}

/**
 * Generates `asset`, if it's an entry `cloudflareEntries` returned for a linker to generate, or
 * returns null. Call it from a linker's `generateEntry`.
 */
export function generateCloudflareEntry({asset, bundleGraph}) {
  if (path.basename(path.dirname(asset.filePath)) !== GENERATED) {
    return null;
  }
  let {config, worker, dist, clientDist} = JSON.parse(asset.getCode());
  // The worker's bundles: its entry, and the modules it imports. Their names are relative to the
  // worker's dist directory, where the config is, so they're the config's paths too.
  let bundles = bundleGraph
    .getBundles()
    .filter(bundle => bundle.type === 'js' && bundle.target.environment === 'workerd');
  let main = bundles.find(bundle => bundle.getMainEntry()?.filePath === worker);
  if (!main) {
    throw new Error(`No bundle for the worker ${worker}`);
  }
  let modules = bundles.filter(bundle => bundle !== main);
  let flags = config.compatibility_flags ?? [];
  let generated = {
    ...config,
    compatibility_flags: flags.includes('nodejs_compat') ? flags : [...flags, 'nodejs_compat'],
    assets: {...config.assets, directory: path.relative(dist, clientDist)},
    // Parcel already bundled it: wrangler uploads the bundles as they are.
    no_bundle: true,
    base_dir: '.',
    find_additional_modules: true,
  };
  delete generated.main;
  delete generated.rules;
  delete generated.$schema;
  // The bundle names are only known when Parcel writes the config, so they're spliced into it.
  let json = JSON.stringify(generated, null, 2);
  let fields = json.slice(1, -2);
  return {
    code: code`{
  "main": ${bundleName(main)},
  "rules": [{"type": "ESModule", "globs": [${join(modules.map(bundleName), ', ')}]}],${fields}
}
`,
  };
}

/** The app's wrangler config, without the comments and trailing commas JSONC allows. */
function readWranglerConfig(dir, fs) {
  for (let name of ['wrangler.jsonc', 'wrangler.json']) {
    let file = path.join(dir, name);
    if (fs.existsSync(file)) {
      return JSON.parse(stripJsonc(fs.readFileSync(file, 'utf8')));
    }
  }
  if (fs.existsSync(path.join(dir, 'wrangler.toml'))) {
    throw new Error('wrangler.toml is not supported: use wrangler.jsonc');
  }
  return {name: path.basename(dir)};
}

function stripJsonc(text) {
  let out = '';
  for (let i = 0; i < text.length; i++) {
    let c = text[i];
    if (c === '"') {
      let end = i + 1;
      while (end < text.length && text[end] !== '"') {
        end += text[end] === '\\' ? 2 : 1;
      }
      out += text.slice(i, end + 1);
      i = end;
    } else if (c === '/' && text[i + 1] === '/') {
      while (i < text.length && text[i] !== '\n') i++;
      out += '\n';
    } else if (c === '/' && text[i + 1] === '*') {
      i = text.indexOf('*/', i + 2) + 1;
    } else {
      out += c;
    }
  }
  return out.replace(/,(\s*[}\]])/g, '$1');
}
