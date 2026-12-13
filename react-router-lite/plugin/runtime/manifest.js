// `framework:manifest`: builds React Router's asset manifest (`ServerBuild['assets']`) for the
// server build. Each route module, and the browser entry, is imported by the server build twice:
// as a module, to run on the server, and `with {type: 'assets', env: 'browser'}`, which Parcel
// resolves to the files that load its browser build in a page. So what the manifest says about a
// route (its exports, its files) comes from the complete bundle graph, with no manifest file to
// write or read.

/** The parts of a route module's exports the manifest says it has. */
function routeExports(module) {
  return {
    hasAction: typeof module.action === 'function',
    hasLoader: typeof module.loader === 'function',
    hasClientAction: typeof module.clientAction === 'function',
    hasClientLoader: typeof module.clientLoader === 'function',
    hasClientMiddleware: Array.isArray(module.clientMiddleware),
    hasDefaultExport: module.default != null,
    hasErrorBoundary: module.ErrorBoundary != null,
  };
}

/**
 * What React Router's manifest needs of the files that load a module in a page: the module's
 * script, the scripts it imports, to preload, and its stylesheets.
 */
function moduleAssets(assets) {
  return {
    module: assets.scripts[0].url,
    imports: assets.preloads.filter(preload => preload.as === 'script').map(preload => preload.url),
    css: assets.styles.map(style => style.url),
  };
}

/** A short hash of `text`, which only needs to change when the manifest does. */
function hash(text) {
  let h = 0x811c9dc5;
  for (let i = 0; i < text.length; i++) {
    h ^= text.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return (h >>> 0).toString(16).padStart(8, '0');
}

/**
 * The asset manifest for `entry`, the browser entry's assets, and `routes`, each with its
 * `module` (its server copy's exports) and `assets`.
 */
export function createAssetsManifest(entry, routes) {
  const manifest = {
    entry: moduleAssets(entry),
    routes: {},
  };
  for (const route of routes) {
    manifest.routes[route.id] = {
      id: route.id,
      parentId: route.parentId,
      path: route.path,
      index: route.index,
      caseSensitive: route.caseSensitive,
      ...routeExports(route.module),
      ...moduleAssets(route.assets),
      clientActionModule: undefined,
      clientLoaderModule: undefined,
      clientMiddlewareModule: undefined,
      hydrateFallbackModule: undefined,
    };
  }
  manifest.version = hash(JSON.stringify(manifest));
  // Only loaded by pages when route discovery is `initial`, which isn't supported (see the README).
  manifest.url = undefined;
  manifest.sri = undefined;
  return manifest;
}
