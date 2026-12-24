import {Resolver} from '@parcel/plugin';
import path from 'path';

export default new Resolver({
  resolve({dependency, specifier}) {
    if (specifier === 'virtual:manifest') {
      return {isLinked: true};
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
});
