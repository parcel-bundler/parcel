import {Linker, code, requireAsset} from '@parcel/plugin';

export default new Linker({
  linkEntry({bundle, bundleGraph}) {
    const path = bundle.getMainEntry()?.filePath;
    if (path?.endsWith('preload.js')) {
      // Force the lazy bundle to load before the root installs the runtime.
      const lazy = bundleGraph.getBundles()
        .map(b => b.getMainEntry())
        .find(asset => asset?.filePath.endsWith('lazy.js'));
      return {code: code`sideEffect('preload'); ${requireAsset(lazy)};`};
    }
    if (path?.endsWith('.js')) {
      return {code: code`sideEffect('setup');`};
    }
  },
});
