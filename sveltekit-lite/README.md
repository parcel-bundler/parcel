# sveltekit-lite

SvelteKit on Parcel 3 instead of Vite: a prototype for trying out what an existing framework needs
from Parcel. It replaces SvelteKit's Vite plugin and vite-plugin-svelte, and nothing else. The app
runs on SvelteKit's own server and browser runtime (`@sveltejs/kit` 3.5.2, `svelte` 5.61.0), and
the modules SvelteKit generates for a build come from its own generators.

- `plugin/`: `sveltekit-lite-plugin`, JS plugins that run in Parcel's QuickJS plugin runtime: an
  entry resolver, a resolver, a transformer and a linker, one module each in `src/`, with what they
  share in `src/shared.js`, and the server entries for each platform in `runtime/`. `build/` bundles the build-time parts of
  SvelteKit it calls (config, route manifest, code generators) into `lib/kit.js` with Parcel, so
  they load in QuickJS (see below).
- `app/`: a SvelteKit app built with it. `parcel build` builds the app's directory, which the plugin
  resolves to the server entry. The plugin is distributed as a preset, `plugin/parcelrc.json`,
  naming its plugins in each pipeline, so the app's whole `.parcelrc` extends it. The app is
  configured with `svelte.config.js`, as with Vite.
- `tests/`: Playwright scripts that check hydration, navigation, form actions, hot reloading, the
  browser's bundles for a server-only secret, and source maps.

## Status

1. ✅ Server rendering with SvelteKit's `Server`, and hydration with its browser runtime.
2. ✅ File routes from `src/routes`: pages, nested layouts, a dynamic `[slug]` route, error pages,
   and `+server.ts` endpoints. Each route node is a bundle of its own in both environments.
3. ✅ Data loading: universal (`+page.ts`) and server (`+page.server.ts`, `+layout.server.ts`)
   `load` functions, with client-side navigation fetching `__data.json`.
4. ✅ Form actions, with `use:enhance` and without JavaScript, and `fail()`.
5. ✅ `hooks.server.ts` (`handle`), `$app/state`, `$app/forms`, `$app/navigation`, and `#lib`
   imports.
6. ✅ Component styles: compiled by Svelte, bundled by Parcel as CSS, and linked for each route.
7. ✅ Hot reloading under `parcel run`, in browsers and the server (see below).
8. ✅ Presets: the same app deploys to Node or Cloudflare Workers (see below).
9. ✅ Source maps from the bundles to the code as written, for components, their styles, and
   TypeScript, in development and production builds.

## How it works

### Generated modules

SvelteKit's runtime imports modules that its Vite plugin generates, from `<sveltekit:generated>/...`:
the app's config (`server.js`), the browser's route table (`client-optimized/app.js`), a module for
each route node (`client-optimized/nodes/N.js`), environment variables, and so on. The plugin calls
SvelteKit's own generators (`create_manifest_data`, `write_server`, `write_client_manifest`, ...),
with `node:fs` replaced so that what they write is kept in memory, and its resolver serves the
results as virtual modules: it resolves each to its path in `.svelte-kit/generated`, with `load:
true`, and its `load` runs the generators when the module is transformed, once however many modules
import it (see core changes).

What the generators read (the routes directory, `src/app.html`, the hooks) goes through the `fs`
Parcel gives the `load` call (see Files the plugin reads), so a change to one loads the generated
modules again, without resolving the modules that import them again.

SvelteKit's `Server` also needs the server's manifest, which SvelteKit's build writes after Vite has
bundled the app, from Vite's manifests. Here the resolver generates it as a module
(`sveltekit-lite:manifest`) that imports each route's modules lazily. Each node's browser assets
(its scripts to preload and its stylesheets) come from `sveltekit-lite:client-manifest`, which the
resolver marks as *linked*: once the bundle graph is complete, the plugin's linker generates it
from the browser bundles of the route nodes.

### Build-time constants

SvelteKit's runtime reads about 25 constants that Vite defines (`__SVELTEKIT_DEV__`,
`__SVELTEKIT_PAYLOAD__`, ...). The entry resolver loads the SvelteKit config and sets them as the
`defines` of the server's target, and of the browser's, whose `__SVELTEKIT_PAYLOAD__` differs.
Parcel's JS transformer replaces them, like Vite's `define`.

### Booting the browser

SvelteKit's page boots its runtime with `import(start).then(app => app.start(...))`, a native import
of a module exporting `start`, as Vite's chunks do. `start` is the browser entry's bundle
(`runtime/client.js`), which re-exports kit's `start` and `app`: the server gets its URL from its
`type: 'assets'` import of the entry (`runtime/server.js`). A browser bundle that no page Parcel
built loads exports its entry's exports, and imports the other bundles it needs.

### Svelte

The transformer compiles `.svelte` components, and runes in `.svelte.js` modules, with the app's
copy of Svelte's compiler, in QuickJS. Svelte strips the types from `<script lang="ts">` itself.
Each component's CSS becomes an asset of its own: the transformer adds a dependency whose `code` is
the CSS and its source map (a core addition, see below). Parcel then bundles it with the route's
other styles.

### SvelteKit in QuickJS

SvelteKit's build-time code is plain Node.js, but a few of its imports don't load in QuickJS:
`util.styleText`, `node:async_hooks`, `vite` (for static analysis of page options), and a default
import of `node:process`. `build/` bundles the parts the plugin calls into `lib/kit.js`, with those
imports shimmed (`build/resolver.js`). Page options aren't analysed statically: Vite's parser is
Oxc, a native module, which QuickJS can't load. They're only used for prerendering, and the runtime
reads them from the modules.

### Files the plugin reads

Parcel tracks what a JS plugin reads through the `fs` module like configuration: a change rebuilds
everything from scratch, since the plugin may keep what it read. Each plugin call also gets an
`fs` of its own, whose reads only invalidate that call's result. The plugin reads through it, and
`build/resolver.js` points kit's `node:fs` at it while the generators run, so:

- a change to the page template, the hooks or the routes generates kit's modules again, in the
  resolver's calls, and the modules importing them are built again;
- a new route file is found by a glob of the routes directory through the same `fs`: Parcel
  tracks a directory that's read, but not the files created in it.

`svelte.config.js` is loaded with `import()`, and Parcel's runtime keeps the module, so an edit to
it still rebuilds from scratch, as it restarts Vite's server.

## Presets

`SVELTEKIT_LITE_PRESET` picks the platform:

- `node` (the default): `dist/server.js`, an HTTP server (`plugin/runtime/node.js`), with the
  server's other bundles in `dist/server`, and the browser's in `dist/client`, which it serves at
  `/client/`. `npm start` runs it, on `PORT`.
- `cloudflare`: `dist/worker.js`, a Cloudflare Worker (`plugin/runtime/cloudflare.js`). Cloudflare
  serves the browser's files in `dist/client` from the site's root, before the worker runs. Its
  target's environment is `workerd`, so packages resolve to their Workers builds, and built-ins are
  imported with `node:`. The preset uses the shared Cloudflare adapter (`../adapters-lite`):
  `app/wrangler.jsonc` only holds what the app owns (its name, compatibility date and bindings),
  and the adapter generates `dist/wrangler.json` from it and the bundle graph, with the worker, the
  modules it loads, its assets, and `nodejs_compat`. It also writes `.wrangler/deploy/config.json`,
  so `wrangler deploy` and `wrangler dev` in `app/` use the generated config.
  `npm run build:cloudflare` builds it, and `npm run preview:cloudflare` runs it in workerd.
  `npm run dev:cloudflare` hot reloads it in workerd: `parcel run` runs it with the app's
  wrangler, and reloads the worker in place when code changes.
- `vercel`: Vercel's [Build Output API](https://vercel.com/docs/build-output-api/v3) in
  `app/.vercel/output`, through the shared Vercel adapter (`../adapters-lite`): a Node.js function,
  `functions/index.func`, whose entry exports a `fetch` handler (`plugin/runtime/vercel.js`), and the browser's
  files in `static`, which Vercel serves from the site's root before the function. The adapter
  generates the routes, the function's `.vc-config.json`, and its `package.json`, since the
  bundles are ES modules. `npm run build:vercel` builds it, and `npm run deploy:vercel` deploys it
  with `vercel deploy --prebuilt`. There's no `dev:vercel`: `npm run dev` runs the same code in
  Node.

## Pre-rendering

`npm run build` and `npm run build:cloudflare` pre-render the pages that set
`export const prerender = true` after Parcel's build, with Solid's framework-agnostic crawler
([`prerender-crawler`](https://github.com/solidjs/prerender-crawler/tree/main/packages/crawler)).
Neither the plugin nor Parcel is involved: the crawler imports the server bundle the build wrote, in
Node, and calls its `default.fetch` for each page, so no HTTP server starts. The `node` runtime
exports its handler, and only starts its server when run (`import.meta.main`). The Cloudflare
worker's bundle also runs in Node, without its bindings.

The app's `prerender` script sets `SVELTEKIT_LITE_PRERENDER`, so the server renders as SvelteKit
does in `vite build`: `building` is true, and SvelteKit itself decides which pages are
pre-renderable. It answers 204 for the others, which the runtime turns into a 404 for the crawler to
skip (`--continue`), rather than writing an empty page. The crawler starts at `/` and follows links,
and writes `/path` as `path.html`:

- `node`: in `dist/prerendered`, which the server serves before rendering, except in development.
- `cloudflare`: in `dist/client`, the worker's assets, which Cloudflare serves at `/path` before
  the worker runs.

The app pre-renders `/` and `/about`. The posts pages aren't pre-rendered, since a form action adds
posts. `kit.prerender` in `svelte.config.js` (`entries`, `crawl`) isn't read: the crawler's flags
take its place. The `vercel` preset doesn't pre-render yet: Vercel only serves `static/about.html`
at `/about` through `overrides` in `config.json`, which is generated before the crawler runs. Only
pages are written, not their `__data.json`: navigating in the browser still loads data from the
server.

## Hot reloading

`npm run dev` builds in watch mode and runs the server with `parcel run`.

- **Components.** The transformer compiles components with Svelte's hot reloading. Svelte's code is
  written for Vite's `import.meta.hot`, whose `accept` callback runs in the old version of a module
  and receives the new one. Parcel's `module.hot` runs the new version and then calls the new
  version's callbacks. A small adapter appended to each component bridges the two. Svelte 5
  remounts the component that changed, so its own state resets, as it does under Vite. State
  outside it is kept: the counter's count is the page's, bound to the component.
- **Server code.** The server process gets the same updates, and accepts them in its entry, so it
  keeps running with the new modules. When code only the server runs changes (a server `load`, a
  module in `#lib/server`), browsers get `parcelhmrreload`. The browser entry calls
  `invalidateAll()` instead of reloading, so the page reruns its `load` functions against the new
  code and keeps its state.
- **Universal `load` functions** (`+page.ts`) run in both environments. Nothing accepts their update
  in the browser, so the page reloads, as under Vite.
- **New routes.** The plugin globs the routes directory, so a new route file generates kit's modules
  again. Its bundles are new, so the page reloads, and the server restarts.

## Deferred

Found along the way and left for later.

### Parcel

- **`import.meta.dirname` and `import.meta.url`.** Parcel's output has neither
  `import.meta.dirname` nor `import.meta.filename`. `build/transformer.js` replaces the one
  SvelteKit uses. `import.meta.url` in a browser bundle is the source file's `file:` URL rather
  than the URL the browser loaded. SvelteKit compares it with stack traces to tell its own
  `history.pushState` calls from an app's, so the transformer patches that.
- **A Vite-compatible `import.meta.hot`.** Svelte's (and other Vite-first libraries') hot reloading
  is written against Vite's API. Parcel could offer it, at least `accept(cb)` and `data`, so they
  work unchanged.
- **Reading a directory doesn't track the files created in it.** Kit's route scan reads
  directories, so the plugin also globs for new route files.
- **`"..."` continues with the next matching glob,** not the defaults. A plugin listed in two
  overlapping globs runs twice on files that both match: the transformer skips Svelte's compile the
  second time.
- **QuickJS's Node APIs:** no `util.styleText` or `node:async_hooks`. `node:process` has no default
  export, and its named exports are undefined: they're copied from the `process` object's own keys,
  but its members are getters.
- **Package imports without extensions.** SvelteKit's docs import `#lib/server/auth`; Vite tries
  extensions for package.json `imports`, but Node and Parcel's resolver don't. The plugin resolves
  them for the app.

### SvelteKit

- **Its configuration moved into the Vite plugin.** SvelteKit 3 reads its options from
  `sveltekit({...})` in `vite.config.js`, and `svelte.config.js` is no longer supported. The plugin
  reads `app/svelte.config.js` instead, in the same shape.
- **Not done:**
  - environment variables from `src/env.ts` (`$app/env/*`)
  - the `static` directory
  - preprocessors other than Svelte's own TypeScript stripping
  - remote functions
  - prerendering
  - service workers
  - `$types` generation (type-only imports of `./$types` are erased, so builds work)
  - version polling
- **Untested:** `hooks.client.ts`, universal hooks, param matchers, and the `paths` options.

## Core changes

- **JS transformers can emit assets.** A dependency added with `code` (and `map`) refers to an asset
  with that content rather than a file it resolves, typed by the specifier's extension. Native
  transformers could already do this. A JS plugin had no way to return more than one asset, which
  a component's stylesheet needs.
- **ES modules that declare `module`, `exports` or `require`** are renamed in unoptimized output,
  which wraps each module in a function with those parameters: hygiene treats them as globals the
  module refers to. SvelteKit's runtime declares `const module`.
- **Entries whose bundles export their exports request their whole namespace**, as libraries did.
  An exported function's imports through a re-export from a `sideEffects: false` package were
  dropped otherwise: SvelteKit's `import * as devalue from 'devalue'` compiled to `{}`, so
  `lib/kit.js` was built without optimizing.
- **`existsSync` in JS plugins is tracked as existence**, not content, so editing a file a plugin
  only checked for doesn't rebuild everything.
- **Every JS plugin call gets an `fs` whose reads only invalidate its result**, not only
  transformers': a resolver's reads build the asset with the dependency again.
- **Resolvers can resolve to virtual modules**: `{filePath, load: true}`, and the resolver's
  `load({asset, fs})` generates the code when the asset is transformed, before its transformers
  (`LoadContent` in `crates/core/src/resolver.rs`, test
  `resolver_load_reads_invalidate_only_the_loaded_asset`). Unlike returning `code`, it's generated
  once however many dependencies resolve to it, and what it reads invalidates only the module, not
  the modules importing it.

## Running it

```sh
cargo build                # Parcel, from the repository root
cd sveltekit-lite/plugin
npm install --ignore-scripts --legacy-peer-deps
cd ../app
npm install --ignore-scripts --legacy-peer-deps
npm run build              # builds the plugin's lib/kit.js, then the app
PORT=3300 npm start
```

Or `npm run dev` to hot reload, and `npm run dev:cloudflare` (or `npm run build:cloudflare && npm
run preview:cloudflare`) for Workers. `--legacy-peer-deps` skips Vite, which SvelteKit lists as a peer dependency.

The tests take the server's origin, with playwright-core from `PLAYWRIGHT_DIR`:

```sh
node tests/hydrate-test.mjs http://localhost:3300/
node tests/navigate-test.mjs http://localhost:3300
node tests/mutation-test.mjs http://localhost:3300
node tests/secret-test.mjs app/dist http://localhost:3300
node tests/hmr-test.mjs http://localhost:3300/ app    # under npm run dev; reverts its edits
node tests/sourcemap-test.mjs app                     # after building into an empty dist
```
