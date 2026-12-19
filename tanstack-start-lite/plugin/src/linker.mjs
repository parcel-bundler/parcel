// Generates the modules only the complete bundle graph can say what's in, which the resolver
// resolves as linked:
//
// - `#tanstack-start-server-fn-resolver`: every server function's handler, by id, from the
//   modules the transformer extracted them into (see `serverFnResolver`).
// - `tanstack-start-manifest:v`: the browser's scripts, preloads and stylesheets for each route,
//   which the server renders into pages (see `startManifest`).
import {Linker, bundleUrl, code, join, requireAsset} from '@parcel/plugin';
import {generateCloudflareEntry} from 'adapters-lite/cloudflare';
import path from 'node:path';
import {ROUTE_SPLIT, SPECIFIERS, TAGS, js, serverFnId} from './shared.mjs';

export default new Linker({
  generate({dependency, importer, bundleGraph, options}) {
    switch (dependency.specifier) {
      case SPECIFIERS.serverFnResolver:
        return {code: serverFnResolver(importer, bundleGraph, options)};
      case SPECIFIERS.startManifest:
        return {code: startManifest(bundleGraph)};
    }
    return null;
  },
  // The cloudflare preset's wrangler config.
  generateEntry: generateCloudflareEntry,
});

/**
 * The server function resolver Start's server calls functions through: `getServerFnById(id)`
 * returns the handler of the function `id`. Each module tagged as having server function handlers
 * in the importer's environment exports them as `<name>_createServerFn_handler`, and each id is a
 * hash of the module's path and that name, as the transformer has the compiler derive it.
 */
function serverFnResolver(importer, bundleGraph, options) {
  const environment = importer.target.environment;
  const entries = [];
  for (const asset of bundleGraph.getAssetsWithTag(TAGS.serverFnProvider)) {
    if (asset.target.environment !== environment) {
      continue;
    }
    const relative = path.relative(options.projectRoot, asset.filePath);
    for (const name of bundleGraph.getExports(asset)) {
      if (name.endsWith('_createServerFn_handler')) {
        entries.push(
          code`  ${js(serverFnId(relative, name))}: () => ${requireAsset(asset)}[${js(name)}],\n`,
        );
      }
    }
  }
  return code`const handlers = {
${entries}};

exports.getServerFnById = async function getServerFnById(id) {
  const handler = Object.prototype.hasOwnProperty.call(handlers, id) && handlers[id]();
  if (!handler) {
    throw new Error('Server function info not found for ' + id);
  }
  return handler;
};
`;
}

/**
 * The start manifest: for each route, by id, the scripts that load it and the files to preload,
 * and the stylesheets it needs. The root route has the browser entry's script, its stylesheets, and
 * the scripts it loads; each other route has its split pieces' bundles. The routes are the
 * transformer's route modules in browsers, whose ids are the paths they create their routes with.
 */
function startManifest(bundleGraph) {
  const browserBundles = bundleGraph.getBundles().filter(bundle => bundle.target.isBrowser());
  const [entryAsset] = bundleGraph
    .getAssetsWithTag(TAGS.clientEntry)
    .filter(asset => asset.target.isBrowser());
  const entryBundle =
    entryAsset && browserBundles.find(bundle => bundle.type === 'js' && bundle.hasAsset(entryAsset));

  const routes = [];
  if (entryBundle) {
    const {scripts, css} = bundleFiles(bundleGraph, entryBundle);
    const isModule = entryBundle.target.outputFormat === 'esmodule';
    const script = code`{attrs: {${isModule ? "type: 'module', " : ''}async: true, src: ${bundleUrl(entryBundle)}}}`;
    routes.push(
      code`    __root__: {preloads: [${join(scripts.map(bundleUrl), ', ')}], scripts: [${script}], css: [${join(css.map(bundleUrl), ', ')}]},\n`,
    );
  }

  for (const route of bundleGraph.getAssetsWithTag(TAGS.route)) {
    if (!route.target.isBrowser()) {
      continue;
    }
    const id = routeIdFromCode(route.getCode());
    if (!id || id === '__root__') {
      continue;
    }
    const scripts = [];
    const css = [];
    for (const dep of route.getDependencies()) {
      if (!dep.specifier.includes(`?${ROUTE_SPLIT}=`)) {
        continue;
      }
      const bundle = bundleGraph.getReferencedBundle(dep);
      if (bundle) {
        const files = bundleFiles(bundleGraph, bundle);
        scripts.push(bundle, ...files.scripts);
        css.push(...files.css);
      }
    }
    if (scripts.length > 0 || css.length > 0) {
      routes.push(
        code`    ${js(id)}: {preloads: [${join(unique(scripts).map(bundleUrl), ', ')}], css: [${join(unique(css).map(bundleUrl), ', ')}]},\n`,
      );
    }
  }

  return code`exports.tsrStartManifest = () => ({
  routes: {
${routes}  },
});
`;
}

/** The scripts `bundle` loads with it, and its stylesheets. */
function bundleFiles(bundleGraph, bundle) {
  const scripts = [];
  const css = [];
  for (const referenced of bundleGraph.getReferencedBundles(bundle)) {
    if (!referenced.target.isBrowser() || referenced.bundleBehavior === 'inline') {
      continue;
    }
    if (referenced.type === 'js') {
      scripts.push(referenced);
    } else if (referenced.type === 'css') {
      css.push(referenced);
    }
  }
  return {scripts, css};
}

/** A route module's id: the path it creates its route with. */
function routeIdFromCode(source) {
  if (/\bcreateRootRoute(?:WithContext)?\b/.test(source)) {
    return '__root__';
  }
  return /\bcreate(?:Lazy)?FileRoute\)?\(\s*['"`]([^'"`]+)['"`]/.exec(source)?.[1];
}

function unique(values) {
  return [...new Set(values)];
}
