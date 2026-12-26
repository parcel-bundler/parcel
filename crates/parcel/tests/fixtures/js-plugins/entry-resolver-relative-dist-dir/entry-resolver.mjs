import {EntryResolver} from '@parcel/plugin';
import path from 'path';

export default new EntryResolver({
  resolve({path: filePath}) {
    let target = path.basename(filePath) === 'nested.js'
      ? {environment: 'node', environments: {browser: {distDir: './public'}}}
      : {distDir: 'dist'};
    return [{filePath, target}];
  },
});
