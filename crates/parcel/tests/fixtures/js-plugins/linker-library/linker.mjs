import {Linker} from '@parcel/plugin';

export default new Linker({
  link() {
    throw new Error('Libraries should not invoke link');
  },
  linkEntry() {
    throw new Error('Libraries should not invoke linkEntry');
  },
});
