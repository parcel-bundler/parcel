import {Linker, code} from '@parcel/plugin';
import path from 'path';

const name = asset => path.basename(asset.filePath);

export default new Linker({
  generate({dependency, bundleGraph}) {
    if (dependency.specifier !== 'virtual:manifest') {
      return null;
    }
    let manifest = {
      routes: bundleGraph.getAssetsWithTag('route').map(name).sort(),
      others: bundleGraph.getAssetsWithTag('route', 'other-plugin').map(name),
      generated: bundleGraph.getAssetsWithTag('generated').map(name),
      unknown: bundleGraph.getAssetsWithTag('route', 'nobody').length,
    };
    return {code: code`module.exports = ${JSON.stringify(manifest)};`};
  },
});
