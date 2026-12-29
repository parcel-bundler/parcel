import {Linker, code, requireAsset} from '@parcel/plugin';

export default new Linker({
  link({dependency, bundleGraph}) {
    // Wrong: nothing uses the barrel itself, so it isn't in a bundle.
    return {code: code`module.exports = ${requireAsset(bundleGraph.getResolvedAsset(dependency))};`};
  },
});
