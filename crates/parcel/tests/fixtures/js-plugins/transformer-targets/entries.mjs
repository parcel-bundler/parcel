import {EntryResolver} from '@parcel/plugin';
import path from 'path';

export default new EntryResolver({
  resolve({path: dir}) {
    return ['one', 'two'].map(name => ({
      filePath: path.join(dir, name + '.js'),
      target: {
        environment: 'node',
        environments: {browser: {distDir: path.join(dir, 'dist', name)}},
      },
    }));
  },
});
