// Resolves SvelteKit's aliases (`$app/*`, `$env/*`, the config's `alias`), the app's package.json
// `imports` without extensions (`#lib/*`), the modules kit generates (`<sveltekit:generated>/*`),
// and the framework's own modules (`sveltekit-lite:*`): the server's manifest
// (`sveltekit-lite:manifest`) is generated here, and the browser's assets for each route
// (`sveltekit-lite:client-manifest`) by the linker.
//
// The generated modules and the framework's runtime modules are virtual: the resolver resolves
// each to a path, and `load` generates its code when it's transformed. Everything `load` reads,
// including what kit's generators read, goes through the `fs` Parcel gives each call, so a change
// to a route, the page template or the hooks generates the modules again, rather than rebuilding
// everything, or resolving the modules that import them again.
import {Resolver} from '@parcel/plugin';
import path from 'path';
import {CLIENT_MANIFEST, RUNTIME_SPECIFIER, kit, loadProject, readRuntime} from './shared.js';

export default new Resolver({
  async resolve({dependency, specifier, options, fs}) {
    let from = dependency.resolveFrom;
    if (
      !specifier.startsWith('$') &&
      !specifier.startsWith('#') &&
      !specifier.startsWith('<sveltekit:') &&
      !specifier.startsWith('sveltekit-lite:') &&
      !(from && specifier.startsWith('.') && from.includes(`${path.sep}.svelte-kit${path.sep}`))
    ) {
      return null;
    }
    let project = await loadProject(options, fs);
    let {root, runtime, generated} = project;

    switch (specifier) {
      // The app's request handler, which the platform's server entry imports.
      case 'sveltekit-lite:server':
        return {filePath: path.join(root, RUNTIME_MODULES.server), load: true};
      // The browser's entry, which the request handler imports with `type: 'assets'`.
      case 'sveltekit-lite:client':
        return {filePath: path.join(root, RUNTIME_MODULES.client), load: true};
      // SvelteKit's server runtime, and its browser runtime with the app (the `single` strategy).
      case 'sveltekit-lite:kit-server':
        return {filePath: path.join(runtime, 'server/index.js')};
      case 'sveltekit-lite:kit-client':
        return {filePath: path.join(runtime, 'client/bundle.js')};
      case 'sveltekit-lite:manifest':
        return generatedModule(path.join(generated, 'server', 'manifest.js'));
      case CLIENT_MANIFEST:
        return {isLinked: true};
    }

    // `$app/*` and `$env/*`, kit's runtime modules.
    let alias = /^\$(app|env)\/(.+)$/.exec(specifier);
    if (alias) {
      let base = path.join(runtime, alias[1], alias[2]);
      for (let file of [`${base}.js`, path.join(base, 'index.js')]) {
        if (fs.existsSync(file)) {
          return {filePath: file};
        }
      }
      return null;
    }

    // The config's `alias` (`$lib` is one only if the app adds it; SvelteKit 3 uses `#lib`).
    for (let [key, value] of Object.entries(project.config.alias ?? {})) {
      let name = key.replace(/\/\*$/, '');
      if (specifier === name || specifier.startsWith(`${name}/`)) {
        let target = path.resolve(root, value.replace(/\/\*$/, '')) + specifier.slice(name.length);
        let resolved = resolveFile(fs, target);
        return resolved ? {filePath: resolved} : null;
      }
    }

    // The app's package.json `imports` (`#lib/*`), without an extension, as SvelteKit's docs write
    // them (`#lib/server/auth`). Vite tries extensions for these; Node and Parcel's resolver don't.
    if (specifier.startsWith('#')) {
      if (!from || !from.startsWith(root + path.sep) || from.includes(`${path.sep}node_modules${path.sep}`)) {
        return null;
      }
      let target = packageImport(fs, root, specifier);
      let resolved = target && !fs.existsSync(target) ? resolveFile(fs, target) : null;
      return resolved ? {filePath: resolved} : null;
    }

    if (specifier.startsWith(`${RUNTIME_SPECIFIER}/`)) {
      return generatedModule(path.join(generated, specifier.slice(RUNTIME_SPECIFIER.length + 1)));
    }

    // A relative import between generated modules.
    if (from && specifier.startsWith('.')) {
      let target = path.resolve(path.dirname(from), specifier);
      if (target.startsWith(generated + path.sep)) {
        return generatedModule(target);
      }
    }
    return null;
  },

  /** The code of a module resolved with `load: true`, from its path alone. */
  async load({asset, options, fs}) {
    let project = await loadProject(options, fs);
    let name = path.relative(project.root, asset.filePath);
    if (name === RUNTIME_MODULES.server) {
      return readRuntime(fs, 'server.js');
    }
    if (name === RUNTIME_MODULES.client) {
      return readRuntime(fs, 'client.js');
    }
    let start = Date.now();
    let files = generate(project, fs);
    if (project.timings) {
      console.log(`kit: generated ${path.relative(project.root, asset.filePath)} in ${Date.now() - start}ms`);
    }
    if (!files.has(asset.filePath)) {
      throw new Error(`sveltekit-lite: SvelteKit generates no module ${asset.filePath}`);
    }
    return files.get(asset.filePath);
  },
});

/** The framework's runtime modules, by their names in the app's root, where their imports resolve. */
const RUNTIME_MODULES = {
  server: 'sveltekit-lite-server.js',
  client: 'sveltekit-lite-client.js',
};

/** The path a package.json `imports` entry of the app maps `specifier` to, if any. */
function packageImport(fs, root, specifier) {
  let imports;
  try {
    imports = JSON.parse(fs.readFileSync(path.join(root, 'package.json'), 'utf8')).imports;
  } catch {
    return null;
  }
  for (let [key, value] of Object.entries(imports ?? {})) {
    if (value && typeof value === 'object') {
      value = value.default;
    }
    if (typeof value !== 'string') {
      continue;
    }
    let star = key.indexOf('*');
    if (star < 0) {
      if (key === specifier) {
        return path.resolve(root, value);
      }
    } else if (specifier.startsWith(key.slice(0, star)) && specifier.endsWith(key.slice(star + 1))) {
      let match = specifier.slice(star, specifier.length - (key.length - star - 1));
      return path.resolve(root, value.replaceAll('*', match));
    }
  }
  return null;
}

/** Resolves `file`, a path without an extension or with one, to a file that exists. */
function resolveFile(fs, file) {
  let candidates = [`${file}.js`, `${file}.ts`, path.join(file, 'index.js'), path.join(file, 'index.ts')];
  if (path.extname(file)) {
    candidates.unshift(file);
  }
  return candidates.find(candidate => fs.existsSync(candidate)) ?? null;
}

/**
 * One of the modules kit generates (see `generate`), by its path in `.svelte-kit/generated`, with or
 * without `.js`, as they import each other. `load` generates it.
 */
function generatedModule(file) {
  return {filePath: path.extname(file) ? file : `${file}.js`, load: true};
}

/**
 * Runs SvelteKit's generators for the modules its Vite plugin writes to `.svelte-kit/generated`,
 * and returns them by path. They read `src/routes`, `src/app.html` and the hooks with `fs`.
 */
function generate(project, fs) {
  let {config, root, generated, dev} = project;
  kit.setGeneratedDir(generated);
  kit.setFs(fs);
  try {
    let manifestData = kit.create_manifest_data(config, root, path.join(project.runtime, 'components'));
    // Kit finds routes by reading directories, which Parcel tracks as reads of the directories, but a
    // new route file is a new path in them. Globbing for them makes Parcel resolve again when one is
    // added.
    fs.globSync('**/+*', {cwd: path.resolve(root, config.files.routes)});
    fs.globSync('*', {cwd: path.resolve(root, config.files.params)});
    kit.write_server(config, generated, root);
    kit.write_app_manifest(generated, manifestData, false);
    kit.write_client_manifest(config, manifestData, path.join(generated, 'client-optimized'), root);
    let env = kit.create_env_modules(config, null, {}, path.join(generated, 'env'), null, dev);
    for (let [file, code] of Object.entries(env)) {
      kit.files.set(path.join(generated, 'env', file), code);
    }
    let files = new Map(kit.files);
    files.set(path.join(generated, 'server', 'manifest.js'), serverManifest(project, manifestData));
    return files;
  } finally {
    // `fs` can't be used once the call returns.
    kit.setFs(null);
  }
}

/**
 * The server's manifest (`SSRManifest`), which SvelteKit's `Server` is created with. Kit's build
 * writes it after bundling, from Vite's manifests; here it's a module that imports each route's
 * modules lazily, and gets the browser's assets for each from `sveltekit-lite:client-manifest`.
 */
function serverManifest(project, manifestData) {
  let {config, generated, root} = project;
  let dir = path.join(generated, 'server');
  let specifier = file => kit.s(relativeSpecifier(dir, path.resolve(root, file)));
  let nodes = manifestData.nodes.map((node, index) => {
    let parts = [`index: ${index}`];
    let loads = [];
    if (node.component) {
      parts.push(`component: async () => (await import(${specifier(node.component)})).default`);
    }
    if (node.universal) {
      loads.push(`universal: await import(${specifier(node.universal)})`);
      parts.push(`universal_id: ${kit.s(node.universal)}`);
    }
    if (node.server) {
      loads.push(`server: await import(${specifier(node.server)})`);
      parts.push(`server_id: ${kit.s(node.server)}`);
    }
    parts.push(
      `imports: client.nodes[${index}]?.imports ?? []`,
      `stylesheets: client.nodes[${index}]?.stylesheets ?? []`,
      'fonts: []',
    );
    return `memo(async () => ({${[...parts, ...loads].join(', ')}}))`;
  });
  let routes = manifestData.routes
    .filter(route => route.page || route.endpoint)
    .map(route => {
      let page = route.page
        ? `{layouts: ${array(route.page.layouts)}, errors: ${array(route.page.errors)}, leaf: ${route.page.leaf}}`
        : 'null';
      let endpoint = route.endpoint
        ? `memo(() => import(${specifier(route.endpoint.file)}))`
        : 'null';
      return `{id: ${kit.s(route.id)}, pattern: ${route.pattern}, params: ${kit.s(route.params)}, page: ${page}, endpoint: ${endpoint}}`;
    });
  let matchers =
    manifestData.params && manifestData.routes.some(route => route.params.some(p => p.matcher))
      ? `async () => (await import(${specifier(manifestData.params)})).params`
      : 'async () => ({})';
  return `import {nodes as clientNodes} from ${kit.s(CLIENT_MANIFEST)};
const client = {nodes: clientNodes};
function memo(fn) {
  let value;
  return () => (value ??= fn());
}
export const manifest = {
  app_dir: ${kit.s(config.appDir)},
  app_path: ${kit.s(config.appDir)},
  assets: new Set(${kit.s(manifestData.assets.map(asset => asset.file))}),
  mime_types: ${kit.s(kit.get_mime_lookup(manifestData))},
  client: null,
  nodes: [
    ${nodes.join(',\n    ')}
  ],
  routes: [
    ${routes.join(',\n    ')}
  ],
  prerendered_routes: new Set(),
  remotes: {},
  matchers: ${matchers},
  server_assets: {}
};
`;
}

/** Route node indices as an array literal, keeping holes for missing layouts and errors. */
function array(indices) {
  return `[${indices.map(i => i ?? '').join(',')},]`;
}

function relativeSpecifier(from, to) {
  let relative = path.relative(from, to).split(path.sep).join('/');
  return relative.startsWith('.') ? relative : `./${relative}`;
}
