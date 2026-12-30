import {Transformer} from '@parcel/plugin';

// Includes code the page never loads: the server's copy of its server functions, and a file in
// its own environment, e.g. for a service worker to precache.
export default new Transformer({
  transform({asset}) {
    asset.addDependency({specifier: './server.js', env: 'node', importType: 'none'});
    asset.addDependency({specifier: './precache.js', importType: 'none'});
    return [asset];
  },
});
