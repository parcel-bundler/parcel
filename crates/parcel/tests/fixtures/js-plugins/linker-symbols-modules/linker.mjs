import {Linker, code, importSymbol} from '@parcel/plugin';

// Marks every symbol that comes from a module in `linked`.
export default new Linker({
  link({dependency, bundleGraph}) {
    let isMarked = asset => /[\\/]linked[\\/]/.test(asset.filePath);
    let symbols = bundleGraph.getDependencySymbols(dependency);
    if (!symbols.some(({asset}) => isMarked(asset))) {
      return null;
    }
    let exports = {};
    for (let {name, asset, exportName} of symbols) {
      let value = importSymbol(asset, exportName);
      exports[name] = isMarked(asset) ? code`{linked: ${value}}` : code`${value}`;
    }
    return {exports};
  },
});
