# solid-start-lite

A prototype framework on Parcel 3, modelled on a simplified SolidStart, for trying out what frameworks
need from Parcel: native plugins, resolvers that generate routes, linkers, and switching between
environments.

- `plugin/`: `parcel-transformer-solid`, a native Parcel transformer that compiles Solid JSX with
  [Solid 2's Oxc compiler](https://github.com/solidjs/solid/tree/main/packages/compiler), called
  directly from Rust rather than through Node. Modules are compiled for server rendering in server
  environments, and for the DOM in browsers, both hydratable.
- `app/`: an app built with it. `parcel build` builds the app's directory, which the plugin's entry
  resolver resolves to the server entry (see below). The plugin is distributed as a preset,
  `plugin/parcelrc.json`, naming it in each pipeline, so the app's whole `.parcelrc` extends it.

## Status

1. ✅ Server rendering: one hard-coded route, rendered by the server entry.
2. ✅ Hydration: the server imports `framework:entry-client` `with {env: 'browser'}`, which Parcel
   builds as a browser bundle that runs on load, and its `type: 'assets'` import gives the server
   that bundle's URL, preloads and styles (`client.scripts`, `client.preloads`, `client.styles`).
3. ✅ File routes: the plugin resolves `framework:routes` to a virtual module, which its `load`
   generates from the files in `routes/` (see below), and `app.tsx` passes to `@solidjs/router`.
   Each route is a bundle of its own in both environments, loaded when it's first shown. Parcel
   tracks the glob, so adding or removing a route file loads the module again in watch mode,
   without resolving or transforming the modules importing it again.
4. ✅ Server functions: modules and functions marked `"use server"` run on the server, and browsers
   call them through `/_server` (see below).
5. ✅ Default entries: the framework provides the server and browser entries, which an app can
   replace with its own.
6. ✅ Hot reloading: `npm run dev` runs the server with `parcel run`, which updates its modules in
   place, and browsers hot reload components (see below).
7. ✅ Presets: the same app deploys to Node or Cloudflare Workers (see below).
8. ✅ Pre-rendering: `npm run build` renders some pages to static HTML (see below).

## Entries

The plugin is also an entry resolver. It resolves the app's directory, which `parcel build` builds
by default, to the server entry for the platform the app is deployed to (see Presets). Each serves
the browser's files, and passes every other request to the app's handler, `framework:server`: the
app's `server.tsx`, or when it doesn't have one, the framework's default
(`plugin/runtime/server.tsx`), a function from a web `Request` to a `Response`, which it generates in
the app's directory, so its imports of the app resolve from there. The server imports the browser
entry as `framework:entry-client`: the app's `entry-client.tsx`, or the framework's default
(`plugin/runtime/entry-client.tsx`). Parcel tracks whether each exists, so adding or removing one
resolves it again. This app has its own `entry-client.tsx`, and uses the default server.

## Presets

`SOLID_START_LITE_PRESET` picks the platform, like Nitro's `NITRO_PRESET`:

- `node` (the default): `dist/server.js`, an HTTP server (`plugin/runtime/node.ts`), with the
  server's other bundles in `dist/server`, and the browser's in `dist/client`, which it serves at
  `/client/`. `npm start` runs it.
- `cloudflare`: `dist/worker.js`, a Cloudflare Worker (`plugin/runtime/cloudflare.ts`) exporting a
  `fetch` handler. The browser's files are in `dist/client`, at the site's root, which Cloudflare
  serves itself, from the worker's assets (see `wrangler.jsonc`). It's built for Node: Workers run
  it with `nodejs_compat`, for `node:async_hooks`. `npm run build:cloudflare` builds it, and
  `npm run preview:cloudflare` runs it locally in workerd.

A preset is about 10 to 70 lines: the entry, and the target options the resolver gives it.

## Pre-rendering

`npm run build` pre-renders pages as static HTML after `parcel build`, with Solid's
framework-agnostic [`prerender-crawler`](https://www.npmjs.com/package/prerender-crawler). It's a
build step of the app's, not a Parcel feature or plugin: the crawler imports the built server
module in Node, and calls its exported `fetch` handler for each page, in-process. No HTTP server
starts: `runtime/node.ts` only listens when it's run (`import.meta.main`).

The pages are listed (`-p / -p /about -p /posts/1 -p /posts/2`, with `--no-links`) rather than
crawled from `/`, because the crawler can't exclude a page, and `/server-functions` is left to the
server: it's about mutable server state. SolidStart would configure the same with
`server: {prerender: {routes, crawlLinks}}` in `app.config`. Other pages, such as `/posts/3`, are
rendered on request as before. Only the HTML is pre-rendered: the server stays deployed, for the
other pages and server functions. Pre-rendered pages hydrate as server-rendered ones do.

- `node`: `dist/server.js` is crawled into `dist/prerendered` (`/about` as `about.html`, `/` as
  `index.html`), which the server serves for `GET` and `HEAD` before rendering, except in
  development builds.
- `cloudflare`: `dist/worker.js` is crawled into `dist/client`, the worker's assets, which
  Cloudflare serves at `/path` from `path.html` before the worker runs. The worker runs in Node
  for this, not workerd: it's built for the `node` environment, and its handler doesn't use `env`
  or `ctx`.

## Hot reloading

`npm run dev` builds in watch mode and runs the server with `parcel run`. In browsers, the plugin
runs Solid's refresh pass on components, so editing one patches it on the page. Its own state is
reset, as with Solid's refresh elsewhere. The server process gets the same updates, and accepts them
in its entry (`module.hot.accept('framework:server')`), so it keeps running with the new modules:
the next request renders with them. When code only the server runs changes, such as a server
function, browsers get `parcelhmrreload`; the framework's client calls the router's `revalidate()`
rather than reloading, so queries refetch with the new code and the page keeps its state.

## Routes

Each file in `routes/` is a page, which the router renders with its `params` and `location`:

| File                     | Path          |
| ------------------------ | ------------- |
| `routes/index.tsx`       | `/`           |
| `routes/about.tsx`       | `/about`      |
| `routes/posts/[id].tsx`  | `/posts/:id`  |
| `routes/[...rest].tsx`   | anything else |

`framework:routes` exports them as `pageRoutes`, in the shape `fileRoutes()` from
`@solidjs/router/fs` takes: each route's `path` and a lazy `$component`, its `src` and an `import()`.
Literal segments match before parameters, and parameters before the rest of the path. The server
responds 404 to paths no route matches. `framework.d.ts` declares the generated modules' types.

Solid needs an asset manifest to render lazy components on the server, mapping each route's `src` to
the browser's scripts and stylesheets for it. The server imports it from
`framework:client-manifest`, which the plugin resolves as *linked*: there's no file, and once the
bundle graph is complete the plugin's linker generates it from the browser's route bundles. It
finds the browser's routes module by the `routes` tag the resolver gave it.

Solid's hydration loads the lazy routes on the page with a native `import()` of the scripts the
manifest gives, expecting their exports, but Parcel's bundles don't export their modules. So the
browser entry hydrates with `framework:client` (`plugin/runtime/client.js`), which loads them through
the routes' own `import()` first, and Solid uses those. Code splitting the routes' eager parts (a
`route` config with preloads, say) from their components is left to a general Parcel feature.

## Server functions

The plugin runs Solid's `"use server"` pass before compiling JSX. On the server it registers each
function by id, and in browsers it replaces each with a proxy that calls the server. Either way it
tags the module `server-functions`. The browser copy of such a module also depends on its server
copy, in the `node` environment, with import type `none`: the server copy is built, but the browser
never loads it. So the server has every function browsers call, even ones its own code never
imports.

The server imports `framework:server-functions`, which the plugin resolves as linked, and its
linker generates as a module requiring every server module tagged `server-functions`, so they're
registered before any request calls them. It serves `/_server` with `handleServerFunctionRequest`.
See `server/counter.ts` and `routes/server-functions.tsx`.

The pass is gated behind the compiler's Node feature upstream, so the plugin builds against a fork
with it exposed: the `parcel-directives` branch of `devongovett/solid` (see `plugin/Cargo.toml`).

## Deferred

Found along the way and left for later.

### Parcel

- **ES module exports for split bundles.** Solid hydrates lazy components by a native `import()` of
  the URL the server's asset manifest gives, and reads the component from the module's exports. That
  assumes a chunk is an ES module exporting its contents, as Vite's and Rollup's are. Parcel's
  bundles register their modules with its runtime and export nothing, so `framework:client` loads
  them through the routes' own `import()` instead. Split bundles in ES module output could export
  their main module, which would let frameworks that load chunks by URL work unchanged.
- **Splitting a module by export.** A route's eager parts (a `route` config with preloads, say)
  and its lazy component share a file, so loading one loads the other. A general Parcel feature for
  splitting a module's exports into separate assets (like SolidStart's `?pick=`) would let the
  router have the config up front and the component later. For now routes are only lazy.
- **Linker filters.** Every linker is asked about every dependency. Linkers should declare which
  dependencies they handle (by specifier, or environments crossed), as transformers do by file name.
- **Incremental linking.** The linker phase links the whole graph on every build, which adds about
  20ms to rebuilds of a large app. It should re-link only what changed, tracking what each linker
  read from the bundle graph.
- **Imports across environments with no linker.** If no linker handles an import that crosses
  environments, what the importer gets is undefined. It should be a build error, or an empty module.
- **Custom environments.** Environments are a fixed set (`node`, `browser`, ...). Frameworks may want
  their own, such as React Server Components. Cloudflare Workers didn't need one: the `node`
  environment's output runs there with `nodejs_compat`. A runtime without Node's APIs (or one whose
  packages need the `worker` or `workerd` export conditions) would.
- **The JS transformer running twice.** Naming Parcel's JS transformer explicitly in a pipeline runs
  it twice if the glob doesn't match the JavaScript it outputs (e.g. `*.tsx`), or if `"..."` includes
  it too. The preset avoids it with `"..."` alone.
- **Defines and `declare`.** A target's defines aren't replaced where TypeScript declares the name
  (`declare const __DEV__: boolean`): it counts as a declared variable, which defines leave alone.
  `runtime/node.ts` uses `__SOLID_START_LITE_DEV__` undeclared instead.
- **Native plugins in Go and Swift** have no wrappers for linkers, `generate` or asset tags yet;
  Rust and JS do, and C can call the functions in `plugin.h`.
- **URLs between environments with different dist directories.** A `type: 'url'` import of a
  browser file from Node code resolves to a file URL in the importer's dist directory, which is
  wrong when the browser's target has a dist directory of its own (the `cloudflare` preset's).
  `type: 'assets'` imports use public URLs, so they're unaffected.
- **Deploy-time configuration.** The `cloudflare` preset relies on the app's `wrangler.jsonc` naming
  the right files. A plugin could emit it, or Parcel could let a target describe its platform.

### Framework

- **Solid's chunk loading.** Instead of Parcel exporting modules from its bundles, Solid could take
  a hook for loading the modules hydration needs, as it takes a function for the asset manifest.

## Running it

```sh
cargo build                # Parcel, from the repository root
cd solid-start-lite/app
npm install
npm run build:dev          # builds the plugin, then the app, without optimizing
PORT=3000 npm start
```

Or `npm run dev` to hot reload, and `npm run build:cloudflare && npm run preview:cloudflare` for
Workers. `npm run build` also pre-renders pages (see Pre-rendering).
