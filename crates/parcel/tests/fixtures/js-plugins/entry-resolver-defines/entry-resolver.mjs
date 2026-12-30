import {EntryResolver} from '@parcel/plugin';
import path from 'path';

// Resolves the project directory to a server entry and its client code, like a framework's, each
// with the constants it defines.
export default new EntryResolver({
  resolve({path: dir}) {
    return [
      {
        filePath: path.join(dir, 'server.js'),
        target: {
          environment: 'node',
          defines: {
            __SERVER__: 'true',
            __CONFIG__: '{"name": "app"}',
            'import.meta.env.APP_NAME': '"app"',
          },
          environments: {
            browser: {defines: {__SERVER__: 'false', 'import.meta.env.APP_NAME': '"app"'}},
          },
        },
      },
    ];
  },
});
