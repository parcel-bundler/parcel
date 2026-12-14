// TanStack Start's compilers, as a Parcel transformer. Each is TanStack's own, from the packages its
// Vite and Rsbuild plugins use, run in Parcel's QuickJS plugin runtime:
//
// - Route code splitting: in browsers, each route module's components are split into modules of
//   their own, the same file with a `?tsr-split=...` query, which the router loads when the route
//   is first shown (see `splitRoute`).
// - Server functions, `createIsomorphicFn`, `createServerOnlyFn` and `createClientOnlyFn`: Start's
//   compiler replaces each server function's handler with an RPC stub, and extracts the handlers
//   into the same file with a `?tss-serverfn-split` query, built for the server (see
//   `compileStart`).
//
// Each runs on the last one's output, and their source maps are composed, so the asset's map
// still points to the code as written. The output still contains TypeScript and JSX, so Parcel's
// JS transformer runs next.
import {Transformer} from '@parcel/plugin';
import path from 'node:path';
import remapping from '@jridgewell/remapping';
import {defaultCodeSplitGroupings, splitRouteIdentNodes} from '@tanstack/router-plugin';
import {decodeIdentifier} from '@tanstack/router-utils';
// TanStack's compilers aren't exported from their packages, only the bundler plugins built on them.
import {
  compileCodeSplitReferenceRoute,
  compileCodeSplitSharedRoute,
  compileCodeSplitVirtualRoute,
  computeSharedBindings,
  detectCodeSplitGroupingsFromRoute,
} from '../node_modules/@tanstack/router-plugin/dist/esm/core/code-splitter/compilers.js';
import {getFrameworkHmrCompilerPlugins} from '../node_modules/@tanstack/router-plugin/dist/esm/core/code-splitter/plugins/framework-plugins.js';
import {routeFactoryCallCodeFilter} from '../node_modules/@tanstack/router-plugin/dist/esm/core/utils.js';
import {createStartCompiler} from '../node_modules/@tanstack/start-plugin-core/dist/esm/start-compiler/host.js';
import {getTransformCodeFilterForEnv} from '../node_modules/@tanstack/start-plugin-core/dist/esm/start-compiler/config.js';
import {detectKindsInCode} from '../node_modules/@tanstack/start-plugin-core/dist/esm/start-compiler/compiler.js';
import {
  ROUTE_SHARED,
  ROUTE_SPLIT,
  SERVER_FN_SPLIT,
  TAGS,
  routeTreePath,
  routesDir,
  serverFnId,
  time,
} from './shared.mjs';

/** The values Start's Vite plugin defines, which its packages read from `process.env`. */
function defines(dev) {
  return {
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
}

export default new Transformer({
  async transform({asset, options, resolve, fs: assetFs}) {
    return time(options, asset, 'total', () => transform(asset, options, resolve, assetFs));
  },
});

/** Runs each of TanStack's compilers that applies to the asset (see the top of this file). */
async function transform(asset, options, resolve, assetFs) {
  const isServer = asset.target.isServer();
  const dev = options.mode !== 'production';
  const query = new URLSearchParams(asset.url.split('?')[1] ?? '');
  const passes = new Passes(asset);

  // The resolver generates the route tree (see `route-tree.mjs`), which none of these apply to.
  if (asset.filePath === routeTreePath(options)) {
    return;
  }

  if (passes.code.includes('TSS_')) {
    replaceDefines(passes, defines(dev));
  }
  if (!/\.[cm]?[jt]sx?$/.test(asset.filePath)) {
    return passes.finish();
  }

  // Route modules are split in browsers. The server renders every route, so it gets them whole.
  if (asset.isSource && !isServer && isRouteFile(asset.filePath, passes.code, options)) {
    await time(options, asset, 'splitRoute', () => splitRoute(asset, passes, query, options));
  }

  // Start's own packages use its compile-time APIs too, e.g. `createServerOnlyFn` to keep
  // `AsyncLocalStorage` out of browsers.
  if (asset.isSource || /['"]@tanstack\/(start-fn-stubs|react-start)['"]/.test(passes.code)) {
    await time(options, asset, 'compileStart', () => compileStart(asset, passes, query, options, resolve, assetFs));
  }

  // The code splitter writes webpack's HMR API, which Parcel's is like.
  if (passes.code.includes('import.meta.webpackHot')) {
    passes.update({code: passes.code.replaceAll('import.meta.webpackHot', 'module.hot'), map: null, sameLines: true});
  }
  return time(options, asset, 'sourceMaps', () => passes.finish());
}

/**
 * The code of a module through a series of passes, each of which returns new code and a map from it
 * to the last pass's code. The maps are composed when the passes are done.
 */
class Passes {
  constructor(asset) {
    this.asset = asset;
    this.code = asset.getCode();
    this.maps = [];
    this.changed = false;
  }

  /**
   * Replaces the code with a pass's output. A pass without a map keeps the earlier maps only if it
   * kept every line where it was (`sameLines`).
   */
  update({code, map, sameLines = false}) {
    if (code === this.code) {
      return;
    }
    this.code = code;
    this.changed = true;
    if (map) {
      this.maps?.push(map);
    } else if (!sameLines) {
      this.maps = null;
    }
  }

  finish() {
    if (!this.changed) {
      return;
    }
    let map = null;
    if (this.maps && this.maps.length > 0) {
      const input = this.asset.getMap();
      const maps = [...this.maps].reverse();
      if (input) {
        maps.push(input);
      }
      // The compilers name the module by its path, with any query; the composed map names the file.
      map = remapping(maps, () => null);
      map.sources = map.sources.map(source => source && source.split('?')[0]);
    }
    this.asset.setCode(this.code, map && JSON.parse(map.toString()));
  }
}

/** Replaces `process.env.NAME` and `import.meta.env.NAME` with the values Start defines. */
function replaceDefines(passes, values) {
  const code = passes.code.replace(
    /\b(?:process\.env|import\.meta\.env)\.(TSS_[A-Z_]+)\b/g,
    (match, name) => (name in values ? JSON.stringify(values[name]) : match),
  );
  passes.update({code, map: null, sameLines: true});
}

// --- The route tree ---

// --- Route code splitting ---

/** Whether `filePath` is a route module: a file in the routes directory that creates a route. */
function isRouteFile(filePath, code, options) {
  const dir = routesDir(options);
  if (!filePath.startsWith(dir + path.sep)) {
    return false;
  }
  // The generator ignores files and directories whose names start with `-`.
  if (path.relative(dir, filePath).split(path.sep).some(part => part.startsWith('-'))) {
    return false;
  }
  return routeFactoryCallCodeFilter.some(pattern => pattern.test(code));
}

/** A route's id: the path it creates its route with, as the generator keeps it. */
function routeId(code) {
  if (/\bcreateRootRoute(?:WithContext)?\b/.test(code)) {
    return '__root__';
  }
  return /\bcreate(?:Lazy)?FileRoute\(\s*['"`]([^'"`]+)['"`]/.exec(code)?.[1];
}

/**
 * Splits a route module as TanStack Router's code splitter does in Start's browser build. The
 * module itself keeps the route's options, minus those only the server uses, with each component
 * replaced by a lazy import of the same file with a `?tsr-split=` query, which compiles to just
 * that component. Bindings both use go to a `?tsr-shared=1` module.
 *
 * The modules import each other relative to the file, as `./name.tsx?query`, so Parcel resolves
 * them as different assets of the same file.
 */
function splitRoute(asset, passes, query, options) {
  const filename = './' + path.basename(asset.filePath);
  const dev = options.mode !== 'production';
  const addHmr = dev && !!options.hmrOptions;
  const compilerPlugins = addHmr
    ? getFrameworkHmrCompilerPlugins({targetFramework: 'react', hmrStyle: 'webpack'})
    : [];

  const split = query.get(ROUTE_SPLIT);
  if (split) {
    const grouping = [...new Set(decodeIdentifier(split))].filter(node =>
      splitRouteIdentNodes.includes(node),
    );
    passes.update(
      compileCodeSplitVirtualRoute({
        code: passes.code,
        filename: `${filename}?${query}`,
        splitTargets: grouping,
        sharedBindings: sharedBindings(passes.code, filename),
        compilerPlugins: compilerPlugins.filter(plugin => plugin.onVirtualRouteSplitNode),
      }),
    );
    return;
  }

  if (query.has(ROUTE_SHARED)) {
    const bindings = sharedBindings(passes.code, filename);
    if (bindings.size > 0) {
      passes.update(
        compileCodeSplitSharedRoute({code: passes.code, sharedBindings: bindings, filename}),
      );
    }
    return;
  }

  if (query.size > 0) {
    return;
  }
  const bindings = sharedBindings(passes.code, filename);
  const result = compileCodeSplitReferenceRoute({
    code: passes.code,
    codeSplitGroupings: groupings(passes.code, filename),
    targetFramework: 'react',
    filename,
    id: filename,
    isProduction: !dev,
    // Route options only the server uses, as Start leaves them out of the browser build.
    deleteNodes: new Set(['ssr', 'server', 'headers']),
    addHmr,
    hmrStyle: 'webpack',
    hmrRouteId: routeId(passes.code),
    sharedBindings: bindings.size > 0 ? bindings : undefined,
    compilerPlugins,
  });
  if (result) {
    passes.update(result);
  }
  // For the start manifest, which preloads the route's split pieces (see the linker).
  asset.addTag(TAGS.route);
}

/** The groupings a route is split by: its own `codeSplitGroupings`, or the router's default. */
function groupings(code, filename) {
  return detectCodeSplitGroupingsFromRoute({code, filename}).groupings ?? defaultCodeSplitGroupings;
}

/** The bindings a route's split pieces share with the route's options. */
function sharedBindings(code, filename) {
  return computeSharedBindings({code, filename, codeSplitGroupings: groupings(code, filename)});
}

// --- Server functions and the other compile-time APIs ---

/**
 * Compiles TanStack Start's compile-time APIs with Start's own compiler, for the environment the
 * asset is built for: server functions, `createIsomorphicFn`, `createServerOnlyFn`,
 * `createClientOnlyFn`, middleware and `<ClientOnly>`.
 *
 * A module that creates server functions gets a dependency on its handlers: the same file with a
 * `?tss-serverfn-split` query, which the compiler compiles to them, but never loaded by the importer
 * (import type `none`). Only the server's copy of the module adds it: the server renders every route,
 * so it imports every module that creates server functions browsers can call. The linker registers
 * the handlers (see `#tanstack-start-server-fn-resolver`).
 */
async function compileStart(asset, passes, query, options, resolve, assetFs) {
  const env = asset.target.isServer() ? 'server' : 'client';
  const isProvider = query.has(SERVER_FN_SPLIT);
  const filters = getTransformCodeFilterForEnv(env);
  if (!filters.some(pattern => pattern.test(passes.code))) {
    return;
  }
  const detectedKinds = detectKindsInCode(passes.code, env);
  if (detectedKinds.size === 0) {
    return;
  }

  const id = isProvider ? `${asset.filePath}?${SERVER_FN_SPLIT}` : asset.filePath;
  let foundServerFns = false;
  const compiler = createStartCompiler({
    env,
    envName: env === 'server' ? 'ssr' : 'client',
    root: options.projectRoot,
    framework: 'react',
    providerEnvName: 'ssr',
    // Production ids (hashes of the file and function name) in development too, so the linker can
    // derive them (see `serverFnId`).
    mode: 'build',
    generateFunctionId: ({filename, functionName}) => serverFnId(filename, functionName),
    getKnownServerFns: () => ({}),
    onServerFnsById: () => {
      foundServerFns = true;
    },
    // The compiler looks into the modules a module imports its compile-time APIs from, when they
    // aren't Start's own packages, e.g. a module re-exporting `createServerFn`.
    loadModule: async moduleId => {
      const file = moduleId.split('?')[0];
      compiler.ingestModule({code: assetFs.readFileSync(file, 'utf8'), id: moduleId});
    },
    resolveId: async (specifier, importer) => {
      const resolved = await resolve((importer ?? id).split('?')[0], specifier);
      return resolved?.filePath ?? null;
    },
  });
  const result = await compiler.compile({id, code: passes.code, detectedKinds});
  if (result) {
    passes.update(result);
  }

  if (isProvider) {
    asset.addTag(TAGS.serverFnProvider);
  } else if (foundServerFns && env === 'server') {
    asset.addDependency({
      specifier: `./${path.basename(asset.filePath)}?${SERVER_FN_SPLIT}`,
      importType: 'none',
    });
  }
}
