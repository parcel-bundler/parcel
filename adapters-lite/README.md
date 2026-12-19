# adapters-lite

Deployment adapters for frameworks built on Parcel, as a library rather than a Parcel feature. A
framework's entry resolver calls an adapter from `resolve` for the entries a platform needs, and
from `generateOutputs` for the platform's files, which it generates from the finished build, with
bundles' final names. Parcel writes them, and deletes them when a later build no longer generates
them.

## Cloudflare (`adapters-lite/cloudflare`)

```js
export default new EntryResolver({
  resolve({path: dir, options, fs}) {
    let dist = path.join(dir, 'dist');
    return cloudflareEntries({dist, entry: {filePath: worker, code}, target: {defines}});
  },
  generateOutputs({path: dir, bundleGraph, fs}) {
    return cloudflareOutputs({dir, worker, bundleGraph, fs});
  },
});
```

- `dist/worker.js`: the framework's worker entry, built for the `workerd` environment, with the
  browser's files in `dist/client`.
- `dist/wrangler.json`: the app's `wrangler.jsonc` (its name, compatibility date and bindings), with
  what the build decides: `main`, the modules the worker loads, by their final names, the assets
  directory, `no_bundle`, and `nodejs_compat`. The app's config is read through `fs`, so editing it
  generates this again.
- `.wrangler/deploy/config.json`: points wrangler's commands in the app at the generated config, as
  Cloudflare's Vite plugin does.

## Vercel (`adapters-lite/vercel`)

```js
export default new EntryResolver({
  resolve({path: dir}) {
    return vercelEntries({dir, entry: {filePath: server, code}, target: {defines}});
  },
  generateOutputs({path: dir, bundleGraph, fs}) {
    return vercelOutputs({dir, server, bundleGraph, fs});
  },
});
```

Writes Vercel's [Build Output API](https://vercel.com/docs/build-output-api/v3) in
`.vercel/output`, which `vercel deploy --prebuilt` uploads:

- `functions/index.func/index.js`: the framework's server entry, built for Node.js as ES modules,
  exporting a web handler (`export default {fetch(request)}`), which Vercel's Node.js runtime calls
  for every method. The server's other bundles go next to it.
- `static/`: the browser's files, which Vercel serves from the site's root.
- `config.json`: routes that serve the static files first, then the function.
- `functions/index.func/.vc-config.json`: the function's runtime (`nodejs22.x`) and handler, with
  `regions` from the app's `vercel.json`, and `memory` and `maxDuration` from its
  `functions["index"]`, read through `fs`.
- `functions/index.func/package.json`: `{"type": "module"}`, for the bundles' `.js` names.

Both adapters are used by `tanstack-start-lite` and `sveltekit-lite`.
