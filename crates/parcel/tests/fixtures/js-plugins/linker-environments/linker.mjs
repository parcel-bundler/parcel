import {Linker, code, bundleUrl} from '@parcel/plugin';

// Resolves a server's import of browser code to the URL of the bundle that runs it.
export default new Linker({
  link({dependency, importer, bundle, bundleGraph}) {
    const target = bundleGraph.getResolvedAsset(dependency);
    if (
      bundle &&
      importer.target.environment === 'node' &&
      target.target.environment === 'browser'
    ) {
      return {code: code`exports.scripts = [${bundleUrl(bundle)}];`};
    }
    return null;
  },
});
