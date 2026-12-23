# react-router-lite

A prototype that runs [React Router](https://reactrouter.com) framework mode apps (React Router 8,
React 19) on Parcel 3 instead of Vite. It tries out what a framework that already exists needs from
Parcel, to compare with `solid-start-lite`, which was designed for it.

- `plugin/`: `react-router-lite-plugin`, a native Parcel plugin (entry resolver, resolver and
  transformer, in Rust), and a JS resolver (`config.mjs`) that evaluates the app's route config.
- `app/`: an app built with it, written as a React Router app would be for Vite: `app/root.tsx`,
  `app/routes.ts`, and route modules with `loader`, `action`, `meta`, `ErrorBoundary` and so on. It
  depends on `@react-router/dev` only for `@react-router/dev/routes` and its types. Vite isn't
  installed (`.npmrc` skips `@react-router/dev`'s peer dependencies). The plugin is distributed as
  a preset, `plugin/parcelrc.json`, naming its plugins in each pipeline, so the app's whole
  `.parcelrc` extends it. The app is configured with `react-router.config.ts`, as with Vite.
- `tests/`: Playwright scripts for hydration, navigation, mutations and hot reloading, and a source
  map check.

## Status

1. ✅ Server rendering and hydration with `HydratedRouter`, through React Router's own
   `createRequestHandler`, given a `ServerBuild` the plugin generates (see below).
2. ✅ Routes from `app/routes.ts`: an index route, a static route, a pathless layout
   (`dashboard.tsx` around `/todos`), and a nested layout with a dynamic child (`/posts/:postId`,
   with an `ErrorBoundary` for a 404 its loader throws).
3. ✅ Data: loaders, actions with `<Form>` (the todos route), revalidation after actions, `meta`,
   `links`, and client-side navigation with lazy route discovery (`/__manifest`).
4. ✅ Server code removal: browsers get route modules without `loader`, `action`, `middleware` and
   `headers`, or the code only they use, in development too. Browser code importing a `.server`
   module is a build error, with React Router's hint.
5. ✅ Hot reloading: `npm run dev` runs the server with `parcel run`. Component edits keep their
   state, and loader, action and server module edits revalidate the page's data without reloading
   it. The server process isn't restarted (see below).
6. ✅ Presets: the same app deploys to Node or Cloudflare Workers.
7. ✅ Source maps point to the code as written, through the plugin's transform.
8. ✅ Pre-rendering: `npm run build` renders some pages to static HTML after building (see below).

## The server build

React Router's request handler takes a `ServerBuild`: the route modules, the entry, and the asset
manifest browsers get, with each route's script, the scripts it imports, its stylesheets and which
exports it has. Vite's plugin writes it as a virtual module, and the manifest as a file after the
browser build.

Here the plugin's JS resolver resolves `framework:server-build` to a virtual module in the app
directory, with `load: true`, and its `load` generates it when it's transformed (see core
changes). It evaluates `app/routes.ts` (and `react-router.config.ts`, if there is one) and imports
each route module twice:

```js
import * as route1 from "framework:route:routes/home.tsx";
import route1Assets from "framework:route:routes/home.tsx" with {type: "assets", env: "browser"};
```

The first is the module for the server. The second gives the files that load the module's browser
build in a page (`scripts`, `preloads`, `styles`), which `framework:manifest`
(`plugin/runtime/manifest.js`) turns into React Router's manifest at startup. The `has*` flags come
from the server module's exports. So there's no manifest file and no linker. The manifest's version
is a hash of its contents, so it stays the same across hot updates that don't change it. The
browser entry is imported the same way, from `framework:entry-client`.

React Router loads route modules by URL with a native `import()`, and the page's inline module
script does `import * as route0 from "<url>"`, so each route's browser bundle has to be an ES module
exporting the route module's exports. Parcel didn't export anything from browser bundles; now
bundles that no Parcel-built page loads export their entry's exports (a core change, below).

### Evaluating `routes.ts` at build time

`routes.ts` is the app's own code, and can do anything: `@react-router/fs-routes` reads the file
system, say. So it has to run, not be parsed. The JS resolver imports it in Parcel's JS plugin
runtime (QuickJS), which transpiles TypeScript and runs `@react-router/dev/routes` (pathe, lodash and
valibot) as they are. It took about 30 ms the first time.

The trade-offs:

- `routes.ts` is loaded with `import()`, and Parcel's runtime keeps the module, so Parcel tracks
  what it reads like configuration: editing `routes.ts`, or anything it imports or reads, rebuilds
  from scratch, and restarts the server under `parcel run`. That's fine for a file that changes
  rarely. The JS resolver itself reads through the `fs` Parcel gives each call, so the files it
  only checks for (the root route, `react-router.config.ts`, and so on) don't: creating
  `react-router.config.ts` only builds the server build again. Route modules are only checked for
  existence, so editing them is an ordinary hot update.
- It runs in QuickJS, not Node, so a route config using Node APIs that Parcel's runtime doesn't
  provide would fail. `@react-router/dev/routes` needs nothing more than `fs` and `path`.
- The alternative, a Rust plugin parsing `routes.ts` as data, would handle only literal route
  arrays, not `flatRoutes()` or code.

## Route modules

The plugin's transformer handles modules the JS resolver tagged `route` (`plugin/src/route_module.rs`,
using Oxc and `string_wizard`):

- In browsers, it removes the server-only exports, then the declarations and imports only they
  used, repeating until nothing more is unused, like `babel-dead-code-elimination` does for the Vite
  plugin. Property assignments to them (`loader.hydrate = true`) go too. This is what keeps
  `app/data/db.server.ts` and its secret out of browsers.
- In both environments, it wraps the default export, `ErrorBoundary` and `HydrateFallback` with
  React Router's `UNSAFE_with*Props`, which pass them `loaderData`, `params` and so on, as the Vite
  plugin does.
- In development browsers, it appends a hot reloading footer (see below).

Edits are made in place, with a source map, so Parcel's JS transformer gets the authored code and
the map is chained to it.

It's in Rust rather than a JS plugin because it runs on every route module in every build, in both
environments, and has to parse, analyse scopes and regenerate code with a map. Oxc does that in
microseconds natively. In QuickJS it would mean bundling Babel (or Oxc as WASM) into the plugin and
running it per module on a slower engine. The Vite plugin uses Babel for it.

## Hot reloading

`npm run dev` builds in watch mode and runs the server with `parcel run`. The server entry accepts
updates to `framework:server-build`, which every app module is below, so the next request uses the
new modules, in the same process.

In browsers, Parcel's React Refresh transform registers components, but route modules export more
than components (`meta`, `links`, `clientLoader`), so they aren't refresh boundaries, and an edit
would reload the page. So the plugin appends to each route module an accept handler, which hands its
new exports to `framework:hmr` (`plugin/runtime/hmr.js`, adapted from the Vite plugin's
`refresh-utils`): it finds the routes whose modules had the old exports, updates the manifest and
route modules, runs React Refresh, rebuilds the routes with `createRoutesForHMR`, and revalidates
the routes with loaders. React Refresh runs before the routes are rebuilt, unlike in the Vite
plugin: the rebuilt root route renders the new `Layout` directly, and React only treats it as the
same component once React Refresh has run, so editing `root.tsx` keeps the page's state.

When only server code changes (a loader, or `db.server.ts`), browsers get no update. Parcel fires
`parcelhmrreload` instead, and `framework:hmr` cancels the reload and revalidates, so the page gets
data from the new code and keeps its state.

## Presets

`REACT_ROUTER_LITE_PRESET` picks the platform:

- `node` (the default): `dist/server.js`, an HTTP server (`plugin/runtime/node.ts`), which serves
  the browser's files from `dist/client` at `/client/`. `npm start` runs it, on `PORT`.
- `cloudflare`: `dist/worker.js`, a Worker (`plugin/runtime/cloudflare.ts`) exporting `fetch`, with
  the default server entry for web streams. Cloudflare serves `dist/client` at the site's root (see
  `wrangler.jsonc`). `npm run build:cloudflare`, then `npm run preview:cloudflare` runs it in
  workerd.

An app can have its own `app/entry.server.tsx` and `app/entry.client.tsx`. Otherwise the plugin uses
React Router's defaults, copied into `plugin/runtime/`.

## Pre-rendering

Pre-rendering is a step after the build, not a Parcel or framework feature: `npm run build` runs
[`prerender-crawler`](https://www.npmjs.com/package/prerender-crawler) on the server bundle Parcel
wrote. It imports the bundle in Node, calls its `default.fetch` for each page, and writes the HTML:

```sh
prerender-crawler dist/server.js --out dist/prerendered --flat --no-redirect-stubs --no-links \
  -p / -p /about -p /posts -p /posts/hello -p /posts/loaders
```

- The pages are listed rather than crawled, as the crawler has no way to exclude `/todos`, whose
  action changes the data it shows. `--flat` writes `/about` as `about.html`, and
  `--no-redirect-stubs` leaves redirects to the server.
- `node`: `runtime/node.ts` exports `{fetch}`, and only starts its HTTP server when it's the module
  Node runs (`import.meta.main`, which Parcel keeps in ES module output), so importing it doesn't.
  It sends `dist/prerendered/path.html` for `GET /path` before rendering, except in development
  builds (Parcel defines `process.env.REACT_ROUTER_LITE_DEV_BUILD`), which ignore an earlier build's
  pages.
- `cloudflare`: `npm run build:cloudflare` crawls `dist/worker.js` into `dist/client`, the
  worker's assets, which Cloudflare serves at `/path` from `path.html` before the worker runs. The
  worker is rendered in Node, not workerd, without `env` or `ctx`, which it doesn't use.
  `wrangler.jsonc` replaces wrangler's default Text module rule, so the pages aren't also attached
  to the worker as modules.

Only HTML is written, not React Router's `.data` files, as the server stays deployed: navigating to
a pre-rendered page in the browser gets its data from the server's loaders, while loading it gets
the data it was rendered with (`/` shows the build's time). React Router's handler renders the pages
as any other with `ssr: true`, so the server has no pre-rendering mode. `prerender` in
`react-router.config.ts` isn't supported: the pages are the crawler's arguments.

## Core changes

- **Browser bundles export their entry's exports** when no Parcel-built page loads them, such as
  bundles for `type: 'assets'` imports (`crates/js/src/packager/mod.rs`, fixture
  `import-attributes/assets-exports`). Only the packager can write a bundle's exports.
  solid-start-lite worked around the same thing by loading routes through Parcel's own `import()`.
  React Router does the native `import()` in its own code, so that wasn't possible here.
- **`fs.existsSync` in JS plugins is tracked as existence** (`crates/plugin-js/src/fs.rs`, test
  `plugin_exists_sync_is_tracked_as_existence`). It used `stat`, which was recorded as reading the
  file, so the JS resolver checking that `app/root.tsx` exists rebuilt everything, and restarted the
  server, whenever `root.tsx` was edited.
- **Replacing a file by a rename invalidates what read it** (`crates/core/src/invalidations.rs`,
  test `file_replaced_by_rename_invalidates_its_readers`). Editors that save atomically rename a new
  file over the old one, which watchers report as a creation, and creations only matched create
  invalidations, so saving `routes.ts` that way didn't rebuild.
- **Resolvers can resolve to virtual modules**: `{filePath, load: true}`, and the resolver's
  `load({asset, fs})` generates the code when the asset is transformed, before its transformers
  (`LoadContent` in `crates/core/src/resolver.rs`, test
  `resolver_load_reads_invalidate_only_the_loaded_asset`). Unlike returning `code`, it's generated
  once however many dependencies resolve to it, and what it reads invalidates only the module, not
  the modules importing it.

## Deferred

### Parcel

- **Dependency locations aren't mapped through earlier transforms' source maps.** A code frame for a
  dependency of a transformed module points to the transformed code's line. The plugin appends its
  imports rather than prepending them to avoid it.
- **`module.exports` makes an ES module CommonJS.** The hot reloading footer reads the module's own
  exports, and `module.exports` would make Parcel treat the module as having no static exports (so
  its bundle exported nothing). It imports itself through `framework:route:` instead. Parcel could
  give modules their own namespace for hot reloading, such as `module.hot.exports`.
- **Hot updates to native plugins and runtime files.** `include_str!` runtime files and the plugin's
  dylib need the plugin rebuilt and `parcel run` restarted to change.
- **Route config edits restart the server.** The route config is a module the JS runtime keeps, so
  its reads are tracked like configuration and rebuild from scratch. A way to evaluate a module
  afresh, reading through the plugin call's `fs`, would let the server build be invalidated on its
  own.
- **Splitting route modules** (React Router's `splitRouteModules`) would need Parcel to split a
  module by export, as solid-start-lite also found.

### Framework

- **Typegen.** React Router generates `.react-router/types/**/+types/*` for each route's
  `Route.LoaderArgs`, `Route.ComponentProps` and so on, which the app's `import type` statements use.
  They're not generated here, so the app doesn't type check (`tsconfig.json` is set up for them).
  Type imports are erased, so it builds and runs.
- **SPA mode (`ssr: false`), React Router's `prerender` config and React Server Components** are
  out of scope; `config.mjs` reports an error for `ssr: false` or `prerender`. Pages are
  pre-rendered after the build instead (see above).
- **`routeDiscovery: {mode: "initial"}`**, which needs the whole manifest as a file (`manifest.url`),
  isn't supported. Lazy discovery is.
- **Hot updates match routes by their exports' identity**, rather than by route id, which the Vite
  plugin knows from the file's path. Two routes sharing a module both update.
- **Cloudflare's `env` and `ctx`** aren't passed to loaders as load context.
- **`.client` modules**, **SRI** and **route chunk splitting** aren't implemented.

## Running it

```sh
cargo build                # Parcel, from the repository root
cd react-router-lite/app
npm install
npm run build:dev          # builds the plugin, then the app, without optimizing (or `npm run build`)
PORT=3100 npm start
```

Or `PORT=3100 npm run dev` to hot reload, and `npm run build:cloudflare && npm run preview:cloudflare`
for Workers.

The tests take the origin, with `PLAYWRIGHT_DIR` set to a directory with `playwright-core` in its
`node_modules` (and `CHROME_PATH` to a Chrome other than Playwright's Chrome for Testing):

```sh
node tests/hydrate-test.mjs http://localhost:3100
node tests/navigate-test.mjs http://localhost:3100
node tests/mutation-test.mjs http://localhost:3100
node tests/sourcemap-test.mjs app/dist/client todos Adding getTodos
# Under `npm run dev`. It edits the app, and reverts its edits at the end.
node tests/hmr-test.mjs http://localhost:3100 app <parcel's pid>
```
