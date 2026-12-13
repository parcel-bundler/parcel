import {Resolver} from '@parcel/plugin';

export default new Resolver({
  resolve({specifier}) {
    return specifier === 'virtual:value' ? {isLinked: true} : null;
  },
});
