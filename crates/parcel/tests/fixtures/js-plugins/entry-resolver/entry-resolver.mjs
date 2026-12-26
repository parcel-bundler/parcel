import {EntryResolver} from '@parcel/plugin';
import fs from 'fs';
import path from 'path';

// Resolves the project directory to a generated entry that renders the app, like a framework's
// default entry, and leaves files to the default entry resolver.
export default new EntryResolver({
  resolve({path: dir, options}) {
    if (!fs.statSync(dir).isDirectory()) {
      return null;
    }
    let app = fs.existsSync(path.join(dir, 'app.js')) ? './app.js' : './fallback.js';
    return [
      {
        filePath: path.join(dir, 'entry.js'),
        code: `import app from '${app}';\noutput = {app, distDir: ${JSON.stringify(options.defaultTargetOptions.distDir)}, publicUrl: ${JSON.stringify(options.defaultTargetOptions.publicUrl)}};`,
        target: {environment: 'browser', publicUrl: '/static/', engines: {}},
      },
    ];
  },
});
