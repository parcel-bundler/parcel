import {Transformer} from '@parcel/plugin';
import path from 'path';

// Compiles a widget, `label|color`, to a module exporting its label, and emits its stylesheet, as a
// component compiler would.
export default new Transformer({
  transform({asset}) {
    let [label, color] = asset.getCode().trim().split('|');
    let name = path.basename(asset.filePath);
    asset.type = 'js';
    asset.addDependency({
      specifier: `${name}.css`,
      code: `.widget { color: ${color}; }\n`,
      map: {version: 3, sources: [name], names: [], mappings: 'AAAA'},
    });
    asset.setCode(`export default ${JSON.stringify(label)};\n`);
  },
});
