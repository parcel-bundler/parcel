// sveltekit-lite's Parcel plugin, configured as an entry resolver, a resolver, a transformer and a
// linker. It runs in Parcel's QuickJS plugin runtime, since Svelte's compiler and SvelteKit's own
// build-time code are JavaScript.
//
// It replaces SvelteKit's Vite plugin and vite-plugin-svelte, and nothing else: the app runs on
// SvelteKit's own server and client runtime, and the modules SvelteKit generates for a Vite build
// (`.svelte-kit/generated`) come from SvelteKit's own generators, which it serves from memory.
//
// - Entry resolver: the app's directory resolves to the server entry for its preset, which serves
//   the browser's files and passes other requests to SvelteKit's `Server`, through
//   `runtime/server.js`.
// - Resolver: SvelteKit's aliases (`$app/*`, `$env/*`, the config's `alias`), the app's
//   package.json `imports` without extensions (`#lib/*`), the generated modules
//   (`<sveltekit:generated>/*`), and the framework's own modules (`sveltekit-lite:*`), of which the
//   server's manifest (`sveltekit-lite:manifest`) is generated here and the browser's assets for
//   each route (`sveltekit-lite:client-manifest`) by the linker.
// - Transformer: compiles `.svelte` components and `.svelte.js` modules with Svelte's compiler, with
//   each component's styles as a CSS asset of its own, and replaces the build-time constants of
//   SvelteKit's runtime (`__SVELTEKIT_DEV__` and so on).
// - Linker: generates `sveltekit-lite:client-manifest` from the browser's bundles.

// `@parcel/plugin`'s linked code helpers, from this repository: the package isn't built in it, and
// Parcel's QuickJS runtime transpiles TypeScript.
import {code, join, bundleUrl} from '../../../packages-v3/plugin/src/link.ts';
import nodeFs from 'fs';
import path from 'path';
import * as kit from '../lib/kit.js';

/** How SvelteKit's runtime imports the modules it generates: `<sveltekit:generated>/server.js`. */
const RUNTIME_SPECIFIER = '<sveltekit:generated>';
/** The browser's assets for each route node, which the linker generates. */
const CLIENT_MANIFEST = 'sveltekit-lite:client-manifest';

// Functions that read files take the `fs` to read them with: the `fs` Parcel gives each plugin
// call, so a change to the file only invalidates that call's result, or the `fs` module, whose
// reads rebuild everything, for what's kept between calls.

/** The framework's runtime file `name` (see `runtime/`). */
function readRuntime(fs, name) {
  return fs.readFileSync(path.join(import.meta.dirname, '..', 'runtime', name), 'utf8');
}

/** Finds the directory of the package `name` from `dir`, as Node would. */
function findPackage(fs, dir, name) {
  for (let d = dir; ; d = path.dirname(d)) {
    let candidate = path.join(d, 'node_modules', name);
    if (fs.existsSync(path.join(candidate, 'package.json'))) {
      return fs.realpathSync(candidate);
    }
    if (path.dirname(d) === d) {
      throw new Error(`sveltekit-lite: could not find ${name} from ${dir}`);
    }
  }
}

/**
 * The app's SvelteKit config, validated and resolved by SvelteKit, and what the plugin derives
 * from it. SvelteKit 3 reads its config from the options of its Vite plugin; without Vite, it's the
 * default export of `svelte.config.js`. That's loaded with `import()`, whose module Parcel's
 * runtime keeps, so an edit to it rebuilds everything, as it does under Vite.
 */
async function loadProject(options, fs) {
  let root = options.projectRoot;
  let dev = options.mode !== 'production';
  let file = path.join(root, 'svelte.config.js');
  let raw = fs.existsSync(file) ? ((await import(file)).default ?? {}) : {};
  let {svelte_config} = kit.split_config(raw);
  // Kit's default version is the time the config was loaded, which would differ between Parcel's
  // workers, and between the server and browser builds, which must agree on the global it names.
  svelte_config.version = {name: 'sveltekit-lite', ...svelte_config.version};
  let config = kit.process_config(kit.validate_config(svelte_config), root);
  let kitDir = findPackage(fs, root, '@sveltejs/kit');
  if (!fs.existsSync(config.files.errorTemplate)) {
    // Kit finds its default next to its own config code, which the plugin bundles (see
    // `build/kit.js`), so it's given explicitly.
    config.files.errorTemplate = path.join(kitDir, 'src/core/config/default-error.html');
  }
  return {
    root,
    dev,
    config,
    kitDir,
    runtime: path.join(kitDir, 'src/runtime'),
    generated: path.join(config.outDir, 'generated', dev ? 'dev' : 'build'),
    globalName: kit.get_global_name(config.version.name, dev),
    // Logs how long compiling and generating take, with `SVELTEKIT_LITE_TIMINGS` set.
    timings: Boolean(options.env.SVELTEKIT_LITE_TIMINGS),
  };
}

/** Whether code in `target` runs on a server. */
function isServer(target) {
  return target.environment !== 'browser' && target.isServer();
}

// ---------------------------------------------------------------------------------------------
// Generated modules
// ---------------------------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------------------------
// Build-time constants
// ---------------------------------------------------------------------------------------------

/**
 * The build-time constants of SvelteKit's runtime, for code built for `target`, as their Vite
 * plugin defines them (see `define` in `src/exports/vite/index.js`). The bundle strategy is
 * always `single`: Parcel splits the browser's code by route itself.
 */
function constants(project, target) {
  let {config, dev, globalName} = project;
  let s = kit.s;
  let browser = !isServer(target);
  return {
    __SVELTEKIT_APP_DIR__: s(config.appDir),
    __SVELTEKIT_APP_VERSION__: s(config.version.name),
    // Version checks fetch `_app/version.json`, which isn't written.
    __SVELTEKIT_APP_VERSION_CHECKS_ENABLED__: 'false',
    __SVELTEKIT_APP_VERSION_FILE__: s(`${config.appDir}/version.json`),
    __SVELTEKIT_APP_VERSION_POLL_INTERVAL__: '0',
    __SVELTEKIT_EMBEDDED__: s(config.embedded),
    __SVELTEKIT_FORK_PRELOADS__: s(config.experimental.forkPreloads),
    __SVELTEKIT_PATHS_ASSETS__: s(config.paths.assets),
    __SVELTEKIT_PATHS_BASE__: s(config.paths.base),
    __SVELTEKIT_PATHS_RELATIVE__: s(config.paths.relative),
    __SVELTEKIT_PATHS_ORIGIN__: s(config.paths.origin) ?? 'undefined',
    __SVELTEKIT_CLIENT_ROUTING__: s(config.router.resolution === 'client'),
    __SVELTEKIT_HASH_ROUTING__: s(config.router.type === 'hash'),
    __SVELTEKIT_SERVER_TRACING_ENABLED__: 'false',
    __SVELTEKIT_SUPPORTS_ASYNC__: s(config.compilerOptions?.experimental?.async ?? false),
    __SVELTEKIT_DEV__: s(dev),
    __SVELTEKIT_GLOBAL_NAME__: s(globalName),
    __SVELTEKIT_CSRF_CHECK_ORIGIN__: s(!config.csrf.trustedOrigins.includes('*')),
    __SVELTEKIT_LINK_HEADER_PRELOAD__: s(config.output.linkHeaderPreload),
    __SVELTEKIT_SERVICE_WORKER__: 'false',
    __SVELTEKIT_ADAPTER_NAME__: s('sveltekit-lite'),
    __SVELTEKIT_HAS_SERVER_LOAD__: 'true',
    __SVELTEKIT_HAS_UNIVERSAL_LOAD__: 'true',
    __SVELTEKIT_HAS_REROUTE__: 'true',
    __SVELTEKIT_PAYLOAD__: browser ? `globalThis.${globalName}` : '{}',
    // Kit's build records which features each chunk uses, for adapters. Nothing reads it here.
    __SVELTEKIT_TRACK__: '(() => {})',
  };
}

// ---------------------------------------------------------------------------------------------
// Svelte
// ---------------------------------------------------------------------------------------------

let compilerPromise;
/**
 * Svelte's compiler, the app's own copy. It's kept between calls, so it's found with the `fs`
 * module, whose reads rebuild everything when they change.
 */
function compiler(project) {
  compilerPromise ??= import(path.join(findPackage(nodeFs, project.root, 'svelte'), 'compiler/index.js'));
  return compilerPromise;
}

/** Rethrows a Svelte compile error so Parcel reports it with a code frame. */
function compileError(error, filePath) {
  if (error?.start) {
    let reported = new Error(error.message.split('\n')[0]);
    Object.assign(reported, {
      filename: filePath,
      line: error.start.line,
      column: error.start.column + 1,
    });
    return reported;
  }
  return error;
}

/** Logs the compiler's warnings, as vite-plugin-svelte does. */
function logWarnings(warnings, filePath) {
  for (let warning of warnings) {
    let loc = warning.start ? `:${warning.start.line}:${warning.start.column + 1}` : '';
    console.warn(`${filePath}${loc}: ${warning.message} (${warning.code})`);
  }
}

/**
 * Svelte's hot reloading code is written for Vite's `import.meta.hot`, whose `accept` callback
 * runs in the old version of the module with the new one. Parcel's `module.hot` re-runs the module
 * and then calls the new version's callbacks. This adapts one to the other: each version keeps its
 * callback in `module.hot.data` when it's disposed, and the next version calls it with its exports
 * once it has run.
 * It's declared at the end of the module, so lines keep their source maps.
 */
const HOT_ADAPTER = `
function $$sveltekit_lite_hot() {
  return ($$sveltekit_lite_hot.hot ??= module.hot && {
    accept(callback) {
      var previous = module.hot.data && module.hot.data.svelteAccept;
      module.hot.dispose(function (data) {
        data.svelteAccept = callback;
      });
      // Called once this version has run, so its exports are defined.
      module.hot.accept(function () {
        if (previous) previous(module.exports);
      });
    }
  });
}
`;

// ---------------------------------------------------------------------------------------------
// The plugin
// ---------------------------------------------------------------------------------------------

const plugin = {};

plugin[Symbol.for('parcel.plugin.v3.entryResolver')] = {
  /**
   * Resolves the app's directory to the server entry for the platform it's deployed to: its preset,
   * `SVELTEKIT_LITE_PRESET` (`node` by default, or `cloudflare`).
   */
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
};

plugin[Symbol.for('parcel.plugin.v3.resolver')] = {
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
        return {filePath: path.join(root, 'sveltekit-lite-server.js'), code: readRuntime(fs, 'server.js')};
      // The browser's entry, which the request handler imports with `type: 'assets'`.
      case 'sveltekit-lite:client':
        return {filePath: path.join(root, 'sveltekit-lite-client.js'), code: readRuntime(fs, 'client.js')};
      // SvelteKit's server runtime, and its browser runtime with the app (the `single` strategy).
      case 'sveltekit-lite:kit-server':
        return {filePath: path.join(runtime, 'server/index.js')};
      case 'sveltekit-lite:kit-client':
        return {filePath: path.join(runtime, 'client/bundle.js')};
      case 'sveltekit-lite:manifest':
        return generatedModule(project, fs, path.join(generated, 'server', 'manifest.js'));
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
      return generatedModule(project, fs, path.join(generated, specifier.slice(RUNTIME_SPECIFIER.length + 1)));
    }

    // A relative import between generated modules.
    if (from && specifier.startsWith('.')) {
      let target = path.resolve(path.dirname(from), specifier);
      if (target.startsWith(generated + path.sep)) {
        return generatedModule(project, fs, target);
      }
    }
    return null;
  },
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

/** One of the modules kit generates (see `generate`), by its path in `.svelte-kit/generated`. */
function generatedModule(project, fs, file) {
  let start = Date.now();
  let files = generate(project, fs);
  if (project.timings) {
    console.log(`kit: generated ${path.relative(project.root, file)} in ${Date.now() - start}ms`);
  }
  for (let candidate of [file, `${file}.js`]) {
    if (files.has(candidate)) {
      return {filePath: candidate, code: files.get(candidate)};
    }
  }
  throw new Error(`sveltekit-lite: SvelteKit generates no module ${file}`);
}

plugin[Symbol.for('parcel.plugin.v3.transformer')] = {
  async transform({asset, options, fs}) {
    let project = await loadProject(options, fs);
    let filePath = asset.filePath;
    let server = isServer(asset.target);

    if (asset.type === 'svelte') {
      return transformComponent(project, asset, options, server);
    }

    // Runes in `.svelte.js` modules (e.g. `$app/state` in browsers). Kit's own are matched by both
    // of the plugin's globs in `.parcelrc`, and a "..." continues with the next matching glob, so
    // this runs twice for them: the second time, the code is already compiled.
    if (
      /\.svelte\.(js|ts)$/.test(filePath) &&
      asset.type === 'js' &&
      !/^\/\* \S+ generated by Svelte v/.test(asset.getCode())
    ) {
      let {compileModule} = await compiler(project);
      let result;
      try {
        result = compileModule(asset.getCode(), {
          filename: filePath,
          generate: server ? 'server' : 'client',
          dev: project.dev,
        });
      } catch (error) {
        throw compileError(error, filePath);
      }
      logWarnings(result.warnings, filePath);
      asset.setCode(result.js.code, result.js.map);
    }

    // SvelteKit's runtime: its build-time constants. Each is replaced on its own line, so lines
    // keep their source maps.
    if (filePath.includes(`${path.sep}@sveltejs${path.sep}kit${path.sep}src${path.sep}runtime${path.sep}`)) {
      let source = asset.getCode();
      let code = source;
      if (code.includes('__SVELTEKIT_')) {
        let values = constants(project, asset.target);
        code = code.replace(/\b__SVELTEKIT_[A-Z_]+__\b/g, name => values[name] ?? name);
      }
      // In development, the router warns when code outside kit calls `history.pushState`, which it
      // tells from the caller's URL in a stack trace: kit's own is `import.meta.url`. Parcel's
      // `import.meta.url` is the source file's, not the bundle's the browser runs, so this finds the
      // bundle's from a stack trace too.
      code = code.replace(
        "const current_module_url = import.meta.url.split('?')[0];",
        "const current_module_url = (/https?:\\/\\/[^\\s)]+?\\.js/.exec(new Error().stack) || [import.meta.url])[0];",
      );
      if (code !== source) {
        asset.setCode(code);
      }
    }
  },
};

async function transformComponent(project, asset, options, server) {
  let loading = Date.now();
  let {compile} = await compiler(project);
  let loaded = Date.now() - loading;
  let filePath = asset.filePath;
  let hmr = project.dev && options.hmrOptions != null && !server && asset.isSource;
  let start = Date.now();
  let result;
  try {
    result = compile(asset.getCode(), {
      ...project.config.compilerOptions,
      filename: filePath,
      generate: server ? 'server' : 'client',
      dev: project.dev,
      hmr,
      css: 'external',
    });
  } catch (error) {
    throw compileError(error, filePath);
  }
  if (project.timings) {
    let file = path.relative(project.root, filePath);
    console.log(`svelte: compiled ${file} (${server ? 'server' : 'client'}) in ${Date.now() - start}ms, after ${loaded}ms loading the compiler`);
  }
  logWarnings(result.warnings, filePath);

  let js = result.js.code;
  if (hmr) {
    js = js.replace(/\bimport\.meta\.hot\b/g, '$$$$sveltekit_lite_hot()') + HOT_ADAPTER;
  }
  asset.type = 'js';
  // The component's styles, scoped by the compiler, as a CSS asset that Parcel bundles with the
  // browser's other styles. The server doesn't need them: it links the browser's stylesheets.
  if (result.css && !server) {
    asset.addDependency({
      specifier: `${path.basename(filePath)}.css`,
      code: result.css.code,
      map: result.css.map,
    });
  }
  asset.setCode(js, result.js.map);
}

plugin[Symbol.for('parcel.plugin.v3.linker')] = {
  /**
   * Generates `sveltekit-lite:client-manifest`: for each route node, the browser's scripts and
   * stylesheets for its client module (`client-optimized/nodes/N.js`), which the server renders as
   * `modulepreload` and stylesheet links, as kit's build does.
   */
  generate({dependency, bundleGraph}) {
    if (dependency.specifier !== CLIENT_MANIFEST) {
      return null;
    }
    let entries = [];
    for (let bundle of bundleGraph.getBundles()) {
      if (bundle.type !== 'js' || bundle.target.environment !== 'browser') {
        continue;
      }
      let main = bundle.getMainEntry();
      let match = main && /[\\/]client-optimized[\\/]nodes[\\/](\d+)\.js$/.exec(main.filePath);
      if (!match) {
        continue;
      }
      let group = [bundle, ...bundleGraph.getReferencedBundles(bundle)];
      let scripts = group.filter(b => b.type === 'js');
      let styles = group.filter(b => b.type === 'css');
      entries.push(
        code`  ${match[1]}: {imports: [${join(scripts.map(bundleUrl), ', ')}], stylesheets: [${join(styles.map(bundleUrl), ', ')}]},\n`,
      );
    }
    return {code: code`exports.nodes = {\n${join(entries)}};\n`};
  },
};

export default plugin;
