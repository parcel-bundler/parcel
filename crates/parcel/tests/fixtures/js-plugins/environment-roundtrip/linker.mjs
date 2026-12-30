import {Linker, code} from '@parcel/plugin';

// Links imports across environments to nothing.
export default new Linker({
  link({dependency, importer, bundleGraph}) {
    const target = bundleGraph.getResolvedAsset(dependency);
    return target.target.environment === importer.target.environment ? null : {code: code``};
  },
});
