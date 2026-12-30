import {Linker, code, bundleUrl} from '@parcel/plugin';

export default new Linker({
  link({dependency, bundle, bundleGraph}) {
    const target = bundleGraph.getResolvedAsset(dependency);
    if (target.target.environment === 'web-worker' && bundle) {
      return {code: code`module.exports = Promise.resolve({url: ${bundleUrl(bundle)}});`};
    }
  },
});
