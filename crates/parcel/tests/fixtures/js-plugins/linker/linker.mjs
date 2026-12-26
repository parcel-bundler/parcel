import {Linker, code, join, requireAsset, assetId, bundleUrl, quote} from '@parcel/plugin';

export default new Linker({
  link({target, bundle, bundleGraph}) {
    // Server functions: each export of a *.server.js module the importer uses becomes a
    // reference that knows the module's id, and calls the original.
    if (target.filePath.endsWith('.server.js')) {
      let mod = requireAsset(target);
      let id = assetId(target);
      return {
        code: join(
          bundleGraph.getUsedExports(target).map(name => {
            let key = JSON.stringify(name);
            return code`exports[${key}] = {id: ${id}, name: ${key}, call: (...args) => ${mod}[${key}](...args)};`;
          }),
          '\n',
        ),
      };
    }

    // Pages: a lazy import of a page resolves to its bundle's URL, and a tag that preloads it.
    if (bundle && /[\\/]pages[\\/]/.test(target.filePath)) {
      let url = bundleUrl(bundle);
      return {
        code: code`module.exports = Promise.resolve({
  __esModule: true,
  url: ${url},
  preload: ${quote(code`<link rel="modulepreload" href=${url}>`)},
});`,
      };
    }

    return null;
  },
});
