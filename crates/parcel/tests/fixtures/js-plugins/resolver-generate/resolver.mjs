import {Resolver, code, join, bundleUrl} from '@parcel/plugin';

// The list of pages is only known once the bundle graph is complete, so it's generated from it.
export default new Resolver({
  resolve({specifier}) {
    return specifier === 'virtual:pages' ? {generate: true} : null;
  },
  generate({dependency, importer, bundleGraph}) {
    if (dependency.specifier !== 'virtual:pages' || !importer.filePath.endsWith('index.js')) {
      throw new Error('generate was called for another dependency');
    }
    let pages = bundleGraph
      .getBundles()
      .filter(bundle => /[\\/]pages[\\/]/.test(bundle.getMainEntry()?.filePath))
      .sort((a, b) => a.getMainEntry().filePath.localeCompare(b.getMainEntry().filePath));
    return {code: code`exports.pages = [${join(pages.map(bundleUrl), ', ')}];`};
  },
});
