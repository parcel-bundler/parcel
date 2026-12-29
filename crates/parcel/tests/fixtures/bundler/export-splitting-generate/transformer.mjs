import {Transformer} from '@parcel/plugin';

export default new Transformer({
  transform({asset}) {
    asset.addTag('registered');
    return [asset];
  },
});
