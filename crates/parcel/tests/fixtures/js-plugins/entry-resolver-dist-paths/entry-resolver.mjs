import {EntryResolver} from '@parcel/plugin';
import path from 'path';

// Resolves the project directory to a server entry written to a path of the resolver's choosing,
// whose client code has a dist directory of its own, like a framework deploying the browser's files
// separately.
export default new EntryResolver({
  resolve({path: dir}) {
    let dist = path.join(dir, 'dist');
    return [
      {
        filePath: path.join(dir, 'server.js'),
        distEntry: path.join(dist, 'app.js'),
        target: {
          environment: 'node',
          distDir: dist,
          environments: {browser: {distDir: path.join(dist, 'public'), publicUrl: '/'}},
        },
      },
    ];
  },
});
