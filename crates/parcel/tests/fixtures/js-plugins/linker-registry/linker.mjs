import {Linker, code, requireAsset} from '@parcel/plugin';

// Replaces the server's import of `registry.js` with requires of every server module named
// `register-*.js`, wherever they're bundled, and imports across environments to nothing.
export default new Linker({
  link({dependency, importer, bundleGraph}) {
    const target = bundleGraph.getResolvedAsset(dependency);
    const server = importer.target.environment === 'node';
    if (server && target.filePath.endsWith('registry.js')) {
      let requires = code``;
      for (const bundle of bundleGraph.getBundles()) {
        if (bundle.target.environment !== 'node') continue;
        const main = bundle.getMainEntry();
        const entries = new Set([...bundle.getEntryAssets(), ...(main ? [main] : [])]);
        for (const asset of entries) {
          if (/register-[a-z]+\.js$/.test(asset.filePath)) {
            requires = code`${requires}${requireAsset(asset)};`;
          }
        }
      }
      return {code: requires};
    }
    if (target.target.environment !== importer.target.environment) {
      return {code: code``};
    }
    return null;
  },
});
