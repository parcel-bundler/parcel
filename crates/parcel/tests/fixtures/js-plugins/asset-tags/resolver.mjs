import {Resolver, code} from '@parcel/plugin';
import path from 'path';

const name = asset => path.basename(asset.filePath);

export default new Resolver({
  resolve({dependency, specifier}) {
    if (specifier === 'virtual:manifest') {
      return {generate: true};
    }
    if (specifier === 'virtual:config') {
      return {
        filePath: path.join(path.dirname(dependency.resolveFrom), 'config.js'),
        code: 'export default "config";',
        tags: ['generated'],
      };
    }
    return null;
  },
  generate({bundleGraph}) {
    let manifest = {
      routes: bundleGraph.getAssetsWithTag('route').map(name).sort(),
      others: bundleGraph.getAssetsWithTag('route', 'other-plugin').map(name),
      generated: bundleGraph.getAssetsWithTag('generated').map(name),
      unknown: bundleGraph.getAssetsWithTag('route', 'nobody').length,
    };
    return {code: code`module.exports = ${JSON.stringify(manifest)};`};
  },
});
