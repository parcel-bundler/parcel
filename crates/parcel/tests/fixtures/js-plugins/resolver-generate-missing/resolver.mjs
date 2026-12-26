import {Resolver} from '@parcel/plugin';

// Has no `generate` method.
export default new Resolver({
  resolve({specifier}) {
    return specifier === 'virtual:pages' ? {generate: true} : null;
  },
});
