import {Linker, code, importSymbol} from '@parcel/plugin';

// Wraps each function a page uses from `math.js`, wherever the module itself is bundled.
export default new Linker({
  link({dependency, bundleGraph}) {
    if (!bundleGraph.getResolvedAsset(dependency).filePath.endsWith('math.js')) {
      return null;
    }
    let exports = {};
    for (let {name, asset, exportName} of bundleGraph.getDependencySymbols(dependency)) {
      exports[name] = code`(...args) => 'linked ' + ${importSymbol(asset, exportName)}(...args)`;
    }
    return {exports};
  },
});
