import {Linker, code} from '@parcel/plugin';

export default new Linker({
  link({dependency, bundleGraph}) {
    const target = bundleGraph.getResolvedAsset(dependency);
    if (target.target.environment === 'browser') {
      return {code: code`exports.value = 'client reference'; exports.other = 'star';`};
    }
  },
});
