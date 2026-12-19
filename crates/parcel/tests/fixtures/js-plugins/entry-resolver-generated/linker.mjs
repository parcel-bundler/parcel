import {Linker, code, join, bundleName} from '@parcel/plugin';

// Generates the deployment config: the entry's input, with the worker's bundle and the modules it
// loads, by their final names.
export default new Linker({
  generateEntry({asset, bundleGraph}) {
    if (!asset.filePath.endsWith('deploy.json')) {
      return null;
    }
    let {name} = JSON.parse(asset.getCode());
    let bundles = bundleGraph
      .getBundles()
      .filter(bundle => bundle.type === 'js')
      .sort((a, b) => a.getMainEntry().filePath.localeCompare(b.getMainEntry().filePath));
    let [page, worker] = bundles;
    return {
      code: code`{"name": ${JSON.stringify(name)}, "main": ${bundleName(worker)}, "modules": [${join(
        bundles.map(bundleName),
        ', ',
      )}], "page": ${bundleName(page)}}`,
    };
  },
});
