import {Linker, code, importSymbol, assetId, bundleUrl, quote} from '@parcel/plugin';

export default new Linker({
  link({dependency, bundle, bundleGraph}) {
    const target = bundleGraph.getResolvedAsset(dependency);
    // Server functions: each export of a *.server.js module the importer uses becomes a
    // reference that knows the module's id, and calls the original.
    if (target.filePath.endsWith('.server.js')) {
      let exports = {};
      for (let {name, asset, exportName} of bundleGraph.getDependencySymbols(dependency)) {
        let fn = importSymbol(asset, exportName);
        exports[name] =
          code`{id: ${assetId(asset)}, name: ${JSON.stringify(exportName)}, call: (...args) => ${fn}(...args)}`;
      }
      return {exports};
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
