# solid-start-lite

A prototype framework on Parcel 3, modelled on a simplified SolidStart, for trying out what frameworks
need from Parcel: native plugins, resolvers that generate routes, linkers, and switching between
environments.

- `plugin/`: `parcel-transformer-solid`, a native Parcel transformer that compiles Solid JSX with
  [Solid 2's Oxc compiler](https://github.com/solidjs/solid/tree/main/packages/compiler), called
  directly from Rust rather than through Node. Modules are compiled for server rendering in server
  environments, and for the DOM in browsers, both hydratable.
- `app/`: an app built with it. `parcel build` builds the app's directory, which the plugin's entry
  resolver resolves to the server entry (see below).

## Status

1. ✅ Server rendering: one hard-coded route, rendered by the server entry.
2. ✅ Hydration: the server imports `framework:entry-client` `with {env: 'browser'}`, which Parcel
   builds as a browser bundle that runs on load, and the plugin's linker gives the server that
   bundle's URL, preloads and styles (`client.scripts`, `client.preloads`, `client.styles`).
3. ✅ File routes: the plugin resolves `framework:routes` to a module it generates from the files in
   `routes/` (see below), which `app.tsx` passes to `@solidjs/router`. Each route is a bundle of
   its own in both environments, loaded when it's first shown. Parcel tracks the glob, so adding or
   removing a route file rebuilds in watch mode.
4. ✅ Server functions: modules and functions marked `"use server"` run on the server, and browsers
   call them through `/_server` (see below).
5. ✅ Default entries: the framework provides the server and browser entries, which an app can
   replace with its own.

## Entries

The plugin is also an entry resolver. It resolves the app's directory, which `parcel build` builds
by default, to its server entry, built for Node: the app's `server.tsx`, or when
it doesn't have one, the framework's default (`plugin/runtime/server.tsx`), which it generates there,
so its imports of the app resolve from the app's directory. Parcel writes the server to `dist/server.js`,
its other bundles to `dist/server`, and the browser's to `dist/client`. The server imports the browser entry as
`framework:entry-client`: the app's `entry-client.tsx`, or the framework's default
(`plugin/runtime/entry-client.tsx`). Parcel tracks whether each exists, so adding or removing one
resolves it again. This app has its own `entry-client.tsx`, and uses the default server.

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
  their own, such as an edge runtime or React Server Components.
- **The JS transformer running twice.** Naming Parcel's JS transformer explicitly in a pipeline runs
  it twice. The app's `.parcelrc` avoids it with `"..."`.
- **Native plugins in Go and Swift** have no wrappers for linkers, `generate` or asset tags yet;
  Rust and JS do, and C can call the functions in `plugin.h`.

### Framework

- **HMR and a dev server.** Builds are one-off; there's no watch-mode server or hot reloading yet.
- **Source maps for server functions.** Modules with `"use server"` have no source map: the JSX
  compiler's map describes the directives pass's output, not the authored code, and the two maps
  aren't combined yet.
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
