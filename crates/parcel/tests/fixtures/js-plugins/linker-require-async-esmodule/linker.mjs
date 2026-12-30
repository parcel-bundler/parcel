import {Linker, code, requireAsset} from '@parcel/plugin';

// Replaces the import of `registry.js` with a require of the page, which only a dynamic import
// loads otherwise.
export default new Linker({
  link({dependency, bundleGraph}) {
    const target = bundleGraph.getResolvedAsset(dependency);
    if (!target.filePath.endsWith('registry.js')) {
      return null;
    }
    const page = bundleGraph
      .getBundles()
      .map(bundle => bundle.getMainEntry())
      .find(asset => asset?.filePath.endsWith('page.js'));
    return {code: code`exports.page = ${requireAsset(page)};`};
  },
});
