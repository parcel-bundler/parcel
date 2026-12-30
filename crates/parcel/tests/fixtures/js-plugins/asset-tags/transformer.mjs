import {Transformer} from '@parcel/plugin';

// Tags each route, for the resolver to find in the bundle graph.
export default new Transformer({
  transform({asset}) {
    asset.addTag('route');
    asset.addTag('scratch');
    asset.removeTag('scratch');
    if (!asset.hasTag('route') || asset.hasTag('scratch')) {
      throw new Error('tags did not round trip');
    }
    return [asset];
  },
});
