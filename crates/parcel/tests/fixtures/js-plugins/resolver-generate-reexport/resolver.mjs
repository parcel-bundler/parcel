import {Resolver, code} from '@parcel/plugin';

export default new Resolver({
  resolve({specifier}) {
    return specifier === 'virtual:value' ? {generate: true} : null;
  },
  generate() {
    return {code: code`exports.getValue = function () { return 'generated'; };`};
  },
});
