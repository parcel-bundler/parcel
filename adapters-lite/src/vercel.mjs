// The Vercel adapter. A framework's entry resolver calls `vercelEntries` from `resolve` for its
// server entry, and `vercelOutputs` from `generateOutputs` for the rest of the Build Output API's
// files (https://vercel.com/docs/build-output-api/v3), which `vercel deploy --prebuilt` uploads.
//
// The server is one Node.js function, `.vercel/output/functions/index.func`, which every request
// the browser's files (`.vercel/output/static`) don't match goes to. Its entry exports a web
// handler, `export default {fetch(request)}`, which Vercel's Node.js runtime calls for every
// method.
import path from 'node:path';

const FUNCTION = 'index';

/** The Build Output API's directory, in the app at `dir`. */
function outputDir(dir) {
  return path.join(dir, '.vercel', 'output');
}

function functionDir(dir) {
  return path.join(outputDir(dir), 'functions', `${FUNCTION}.func`);
}

/**
 * The server's entry: `entry` (its `filePath`, and `code` if generated), exporting a web handler,
 * as the function's `index.js`, with `target`'s options. The browser's files go in the static
 * directory, which Vercel serves from the site's root.
 */
export function vercelEntries({dir, entry, target = {}}) {
  let fn = functionDir(dir);
  return [
    {
      ...entry,
      distEntry: path.join(fn, 'index.js'),
      target: {
        ...target,
        environment: 'node',
        // ES modules, which the function's generated package.json says its `.js` files are.
        outputFormat: 'esmodule',
        distDir: fn,
        environments: {
          ...target.environments,
          browser: {
            distDir: path.join(outputDir(dir), 'static'),
            publicUrl: '/',
            ...target.environments?.browser,
          },
        },
      },
    },
  ];
}

/**
 * The Build Output API's configuration for the server whose entry is `server` (the `filePath`
 * given to `vercelEntries`), in the app at `dir`: the routes, and the function's config. The app's
 * `vercel.json`, read through `fs`, can set the function's `regions`, and `memory` and
 * `maxDuration` in `functions["index"]`.
 */
export function vercelOutputs({dir, server, bundleGraph, fs, runtime = 'nodejs22.x'}) {
  let main = bundleGraph
    .getBundles()
    .find(bundle => bundle.type === 'js' && bundle.getMainEntry()?.filePath === server);
  if (!main) {
    throw new Error(`No bundle for the server ${server}`);
  }
  let fn = main.target.distDir;
  let project = readVercelConfig(dir, fs);
  let config = {
    version: 3,
    routes: [
      // The browser's files, then the server for everything else.
      {handle: 'filesystem'},
      {src: '/(.*)', dest: `/${FUNCTION}`},
    ],
  };
  let functionConfig = {
    runtime,
    handler: main.name,
    launcherType: 'Nodejs',
    supportsResponseStreaming: true,
    ...pick(project.functions?.[FUNCTION] ?? {}, ['memory', 'maxDuration']),
    ...(project.regions ? {regions: project.regions} : {}),
  };
  return [
    {filePath: path.join(outputDir(dir), 'config.json'), contents: json(config)},
    {filePath: path.join(fn, '.vc-config.json'), contents: json(functionConfig)},
    // The bundles are ES modules with `.js` names.
    {filePath: path.join(fn, 'package.json'), contents: json({type: 'module'})},
  ];
}

function readVercelConfig(dir, fs) {
  let file = path.join(dir, 'vercel.json');
  return fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, 'utf8')) : {};
}

function pick(object, keys) {
  return Object.fromEntries(keys.filter(key => key in object).map(key => [key, object[key]]));
}

function json(value) {
  return JSON.stringify(value, null, 2) + '\n';
}
