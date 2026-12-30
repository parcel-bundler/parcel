import {Resolver, code} from '@parcel/plugin';

export default new Resolver({
  resolve({specifier}) {
    return specifier === './value' ? {generate: true} : null;
  },
  generate() {
    return {code: code`exports.value = 42;`};
  },
});
