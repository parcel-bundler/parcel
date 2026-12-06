import {Transformer} from '@parcel/plugin';

// Another package's plugin, with a tag of the same name, which is a different tag from
// my-framework's.
export default new Transformer({
  transform({asset}) {
    if (asset.filePath.endsWith('a.route.js')) {
      asset.addTag('route');
    }
    return [asset];
  },
});
