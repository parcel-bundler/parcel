import {EntryResolver} from '@parcel/plugin';
import path from 'path';

// Resolves the project directory to a server entry whose client code has a target of its own,
// like a framework's.
export default new EntryResolver({
  resolve({path: dir}) {
    return [
      {
        filePath: path.join(dir, 'server.js'),
        target: {
          environment: 'node',
          environments: {browser: {publicUrl: '/static/', outputFormat: 'global'}},
        },
      },
    ];
  },
});
