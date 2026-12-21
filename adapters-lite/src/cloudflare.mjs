// The Cloudflare Workers adapter. A framework's entry resolver calls `cloudflareEntries` from
// `resolve` for its worker entry, and `cloudflareOutputs` from `generateOutputs` for the files
// wrangler needs.
//
// The app's wrangler config (`wrangler.jsonc` or `wrangler.json`) only holds what the app owns:
// its name, compatibility date, bindings and so on. The adapter generates the config wrangler
// deploys and runs, `dist/wrangler.json`, from it and the finished build: the worker's bundle, the
// modules it loads, the browser's files as its assets, and `nodejs_compat`, since workerd targets
// import Node's built-ins. It also writes `.wrangler/deploy/config.json`, which points wrangler's
// commands in the app at the generated config, as Cloudflare's Vite plugin does.
import path from 'node:path';

/**
 * The worker's entry: `entry` (its `filePath`, and `code` if generated), as `dist/worker.js`, with
 * `target`'s options. The browser's files go in `dist/client`, which Cloudflare serves from the
 * site's root.
 */
export function cloudflareEntries({dist, entry, target = {}}) {
  return [
    {
      ...entry,
      distEntry: path.join(dist, 'worker.js'),
      target: {
        ...target,
        // Resolves packages' `workerd` exports, imports built-ins with `node:`, outputs ES
        // modules, and `parcel run` runs it with wrangler.
        environment: 'workerd',
        distDir: dist,
        environments: {
          ...target.environments,
          browser: {
            distDir: path.join(dist, 'client'),
            publicUrl: '/',
            ...target.environments?.browser,
          },
        },
      },
    },
  ];
}

/**
 * The generated wrangler config, next to the worker's bundle, and the redirect to it in the app at
 * `dir`, for the worker whose entry is `worker` (the `filePath` given to `cloudflareEntries`).
 * Reads the app's wrangler config through `fs`, so a change to it generates them again.
 */
export function cloudflareOutputs({dir, worker, bundleGraph, fs}) {
  let config = readWranglerConfig(dir, fs);
  let bundles = bundleGraph.getBundles();
  // The worker's bundles: its entry, and the modules it imports. Their names are relative to the
  // worker's dist directory, where the config is, so they're the config's paths too.
  let modules = bundles.filter(
    bundle => bundle.type === 'js' && bundle.target.environment === 'workerd',
  );
  let main = modules.find(bundle => bundle.getMainEntry()?.filePath === worker);
  if (!main) {
    throw new Error(`No bundle for the worker ${worker}`);
  }
  let dist = main.target.distDir;
  let client = bundles.find(bundle => bundle.target.environment === 'browser');
  let clientDist = client?.target.distDir ?? path.join(dist, 'client');

  let flags = config.compatibility_flags ?? [];
  let {$schema, main: _main, rules: _rules, ...owned} = config;
  let generated = {
    main: main.name,
    rules: [
      {type: 'ESModule', globs: modules.filter(bundle => bundle !== main).map(bundle => bundle.name)},
      // Replace wrangler's default rules, which would attach the assets' HTML (pre-rendered pages),
      // text, data and WebAssembly files to the worker as modules too.
      ...['Text', 'Data', 'CompiledWasm'].map(type => ({type, globs: []})),
    ],
    ...owned,
    compatibility_flags: flags.includes('nodejs_compat') ? flags : [...flags, 'nodejs_compat'],
    assets: {...config.assets, directory: path.relative(dist, clientDist)},
    // Parcel already bundled it: wrangler uploads the bundles as they are.
    no_bundle: true,
    base_dir: '.',
    find_additional_modules: true,
  };
  let wranglerJson = path.join(dist, 'wrangler.json');
  let redirect = path.join(dir, '.wrangler', 'deploy', 'config.json');
  return [
    {filePath: wranglerJson, contents: JSON.stringify(generated, null, 2) + '\n'},
    {
      filePath: redirect,
      contents: JSON.stringify({configPath: path.relative(path.dirname(redirect), wranglerJson)}) + '\n',
    },
  ];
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
