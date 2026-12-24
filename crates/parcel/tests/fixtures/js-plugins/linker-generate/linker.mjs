import {Linker, code, join, bundleUrl} from '@parcel/plugin';

export default new Linker({
  generate({dependency, bundleGraph}) {
    if (dependency.specifier !== 'virtual:pages') {
      return null;
    }
    let pages = bundleGraph
      .getBundles()
      .filter(bundle => /[\\/]pages[\\/]/.test(bundle.getMainEntry()?.filePath))
      .sort((a, b) => a.getMainEntry().filePath.localeCompare(b.getMainEntry().filePath));
    return {code: code`exports.pages = [${join(pages.map(bundleUrl), ', ')}];`};
  },
});
