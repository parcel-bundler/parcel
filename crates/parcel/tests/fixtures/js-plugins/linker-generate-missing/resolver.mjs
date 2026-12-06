import {Resolver} from '@parcel/plugin';

// The list of pages is only known once the bundle graph is complete, so a linker generates it.
export default new Resolver({
  resolve({specifier}) {
    return specifier === 'virtual:pages' ? {isLinked: true} : null;
  },
});
