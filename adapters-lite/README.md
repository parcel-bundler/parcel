# adapters-lite

Deployment adapters for frameworks built on Parcel, as a library rather than a Parcel feature. A
framework's entry resolver calls an adapter for the entries a platform needs, and its linker calls
it to generate the platform's config from the complete bundle graph, using Parcel's generated
entries (an entry with `generated: true`, whose output a linker's `generateEntry` returns).

## Cloudflare (`adapters-lite/cloudflare`)

```js
// In the framework's entry resolver:
return cloudflareEntries({dir, dist, fs, entry: {filePath, code}, target: {defines}});

// In the framework's linker:
export default new Linker({generateEntry: generateCloudflareEntry});
```

- `dist/worker.js`: the framework's worker entry, built for the `workerd` environment, with the
  browser's files in `dist/client`.
- `dist/wrangler.json`: the app's `wrangler.jsonc` (its name, compatibility date and bindings), with
  what the build decides: `main`, the modules the worker loads, by their final names, the assets
  directory, `no_bundle`, and `nodejs_compat`.
- `.wrangler/deploy/config.json`: points wrangler's commands in the app at the generated config, as
  Cloudflare's Vite plugin does.

Used by `tanstack-start-lite` and `sveltekit-lite`.
