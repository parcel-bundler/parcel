import {EntryResolver} from '@parcel/plugin';
import path from 'path';

// Resolves the project directory to a server entry, and a deployment config generated from the
// bundle graph, like a framework's adapter for a hosting platform. The config's code is the
// linker's input.
export default new EntryResolver({
  resolve({path: dir}) {
    let dist = path.join(dir, 'dist');
    let target = {environment: 'workerd', distDir: dist};
    return [
      {filePath: path.join(dir, 'server.js'), distEntry: path.join(dist, 'worker.js'), target},
      {
        filePath: path.join(dir, 'deploy.json'),
        code: JSON.stringify({name: 'app'}),
        distEntry: path.join(dist, 'deploy.json'),
        generated: true,
        target,
      },
    ];
  },
});
