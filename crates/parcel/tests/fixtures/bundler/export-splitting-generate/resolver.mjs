import {Resolver, code, join, requireAsset} from '@parcel/plugin';

// Generates a module that calls every function of the modules tagged by the transformer.
export default new Resolver({
  resolve({specifier}) {
    return specifier === 'virtual:registry' ? {generate: true} : null;
  },
  generate({bundleGraph}) {
    let calls = bundleGraph
      .getAssetsWithTag('registered')
      .map(asset => code`Object.entries(${requireAsset(asset)}).map(([name, fn]) => name + ': ' + fn(3, 1))`);
    return {code: code`module.exports = [${join(calls, ', ')}];`};
  },
});
