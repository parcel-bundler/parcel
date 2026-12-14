// react-router-lite's JS resolver. It evaluates the app's route config, `app/routes.ts`, and its
// `react-router.config.ts` if it has one, in Parcel's JS plugin runtime (QuickJS), and generates
// `framework:server-build` from them: the `ServerBuild` React Router's request handler takes.
// It's a JS plugin because the route config is the app's own TypeScript, which can do anything
// (`@react-router/fs-routes` reads the file system, say), so it has to run, not be read.
//
// The server build is a virtual module: the resolver resolves it to a path in the app directory,
// and `load` generates it when it's transformed, once, however many modules import it.
//
// The config files are evaluated with `import()`, whose modules Parcel's runtime keeps, so it tracks
// the files they read like configuration: editing the route config, or a file it imports or reads
// itself (a route file `@react-router/fs-routes` globs, say), rebuilds from scratch. What the
// resolver itself reads, such as which config files and root route exist, goes through the `fs`
// Parcel gives each call, so a change to it only loads the server build again.
import {Resolver} from '@parcel/plugin';
import path from 'path';

const SERVER_BUILD = 'framework:server-build';
/** The server build's file name, in the app directory. */
const SERVER_BUILD_FILE = 'react-router-server-build.js';
/** Route modules, which the server build imports by this prefix, so they're tagged `route`. */
const ROUTE_PREFIX = 'framework:route:';
const CONFIG_EXTENSIONS = ['.ts', '.tsx', '.mts', '.js', '.jsx', '.mjs'];

/** `dir`'s `name` file, with one of `CONFIG_EXTENSIONS`, as React Router finds them. */
function findEntry(fs, dir, name) {
  for (const extension of CONFIG_EXTENSIONS) {
    const file = path.join(dir, name + extension);
    if (fs.existsSync(file)) return file;
  }
  return undefined;
}

/** The default export of the module at `file`, awaited, as React Router evaluates config files. */
async function evaluate(file) {
  const module = await import(file);
  let value = await module.default;
  // A TypeScript module's default export may come through CommonJS interop.
  if (value && typeof value === 'object' && !Array.isArray(value) && 'default' in value) {
    value = await value.default;
  }
  return value;
}

/** React Router's config for the app at `root`, with its defaults. */
async function loadConfig(fs, root) {
  const file = findEntry(fs, root, 'react-router.config');
  const config = (file && (await evaluate(file))) || {};
  if (config.ssr === false || config.prerender) {
    throw new Error('react-router-lite only supports server rendering: `ssr: false` and `prerender` are not supported.');
  }
  const routeDiscovery = config.routeDiscovery ?? {mode: 'lazy', manifestPath: '/__manifest'};
  if (routeDiscovery.mode !== 'lazy') {
    throw new Error('react-router-lite only supports lazy route discovery (`routeDiscovery: {mode: "lazy"}`).');
  }
  return {
    appDirectory: path.resolve(root, config.appDirectory ?? 'app'),
    basename: config.basename ?? '/',
    routeDiscovery,
    allowedActionOrigins: config.allowedActionOrigins ?? false,
    future: {
      unstable_customRouteDiscovery: config.future?.unstable_customRouteDiscovery ?? false,
      unstable_enableNodeReadableStream: config.future?.unstable_enableNodeReadableStream ?? false,
      unstable_optimizeDeps: false,
    },
  };
}

/** A route's id, from its file, as React Router's `createRouteId` makes it. */
function createRouteId(file) {
  return path.normalize(file.replace(/\.[a-z0-9]+$/i, '')).split(path.sep).join('/');
}

/**
 * The routes of `routeConfig`, under the root route, flattened with their parents' ids, as React
 * Router's `configRoutesToRouteManifest` does.
 */
function flattenRoutes(fs, appDirectory, routeConfig) {
  const rootFile = findEntry(fs, appDirectory, 'root');
  if (!rootFile) {
    throw new Error(`Could not find a root route module in the app directory as "${path.join(appDirectory, 'root.tsx')}"`);
  }
  if (!Array.isArray(routeConfig)) {
    throw new Error('The route config must be the default export of `routes.ts`, as an array.');
  }
  const routes = [];
  const ids = new Set();
  const walk = (route, parentId) => {
    if (typeof route?.file !== 'string') {
      throw new Error(`Invalid route in the route config: ${JSON.stringify(route)}`);
    }
    const file = path.isAbsolute(route.file) ? path.relative(appDirectory, route.file) : route.file;
    const id = route.id ?? createRouteId(file);
    if (ids.has(id)) {
      throw new Error(`Unable to define routes with duplicate route id: "${id}"`);
    }
    ids.add(id);
    routes.push({id, parentId, file, path: route.path, index: route.index, caseSensitive: route.caseSensitive});
    for (const child of route.children ?? []) walk(child, id);
  };
  walk({id: 'root', path: '', file: path.relative(appDirectory, rootFile), children: routeConfig}, undefined);
  return routes;
}

/** The server build module, for the app at `root`. */
async function serverBuild(fs, root, preset) {
  const config = await loadConfig(fs, root);
  // For `getAppDirectory()`, which `@react-router/dev/routes` reads.
  globalThis.__reactRouterAppDirectory = config.appDirectory;
  const routesFile = findEntry(fs, config.appDirectory, 'routes');
  if (!routesFile) {
    throw new Error(`Route config file not found at "${path.join(config.appDirectory, 'routes.ts')}".`);
  }
  const routes = flattenRoutes(fs, config.appDirectory, await evaluate(routesFile));
  const json = JSON.stringify;
  const lines = [
    `import * as entryServer from "framework:entry-server";`,
    `import entryClient from "framework:entry-client" with {type: "assets", env: "browser"};`,
    `import {createAssetsManifest} from "framework:manifest";`,
  ];
  routes.forEach((route, index) => {
    const specifier = json(ROUTE_PREFIX + route.file);
    lines.push(`import * as route${index} from ${specifier};`);
    lines.push(`import route${index}Assets from ${specifier} with {type: "assets", env: "browser"};`);
  });
  lines.push(
    `const routeList = [`,
    ...routes.map(
      (route, index) =>
        `  {id: ${json(route.id)}, parentId: ${json(route.parentId)}, path: ${json(route.path)}, index: ${json(route.index)}, caseSensitive: ${json(route.caseSensitive)}, module: route${index}, assets: route${index}Assets},`,
    ),
    `];`,
    `export const entry = {module: entryServer};`,
    `export const routes = {};`,
    `for (const {assets, ...route} of routeList) routes[route.id] = route;`,
    `export const assets = createAssetsManifest(entryClient, routeList);`,
    `export const publicPath = ${json(preset === 'cloudflare' ? '/' : '/client/')};`,
    `export const assetsBuildDirectory = "dist/client";`,
    `export const basename = ${json(config.basename)};`,
    `export const future = ${json(config.future)};`,
    `export const ssr = true;`,
    `export const isSpaMode = false;`,
    `export const unstable_apiOnly = false;`,
    `export const prerender = [];`,
    `export const routeDiscovery = ${json(config.routeDiscovery)};`,
    `export const allowedActionOrigins = ${json(config.allowedActionOrigins)};`,
  );
  return {appDirectory: config.appDirectory, code: lines.join('\n') + '\n'};
}

export default new Resolver({
  async resolve({dependency, specifier, options, fs}) {
    if (specifier === SERVER_BUILD) {
      const {appDirectory} = await loadConfig(fs, options.projectRoot);
      // In the app directory, where the route modules' paths are relative to. `load` generates it,
      // so the file need not exist.
      return {filePath: path.join(appDirectory, SERVER_BUILD_FILE), load: true};
    }
    if (specifier.startsWith(ROUTE_PREFIX)) {
      const from = path.dirname(dependency.resolveFrom);
      return {filePath: path.resolve(from, specifier.slice(ROUTE_PREFIX.length)), tags: ['route']};
    }
    return null;
  },

  /** The server build, the only module this resolves with `load: true`. */
  async load({options, fs}) {
    const {code} = await serverBuild(fs, options.projectRoot, options.env.REACT_ROUTER_LITE_PRESET ?? 'node');
    return code;
  },
});
