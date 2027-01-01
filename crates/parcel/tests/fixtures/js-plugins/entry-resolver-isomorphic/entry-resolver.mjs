import {EntryResolver} from '@parcel/plugin';
import path from 'path';

export default new EntryResolver({
  resolve({path: dir}) {
    return [
      {
        filePath: path.join(dir, 'server.js'),
        target: {
          environment: 'node',
          outputFormat: 'esmodule',
          environments: {
            browser: {isomorphic: true},
          },
        },
      },
    ];
  },
});
