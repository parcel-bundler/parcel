import {Linker, code} from '@parcel/plugin';

export default new Linker({
  generate({dependency}) {
    if (dependency.specifier !== 'virtual:value') {
      return null;
    }
    return {code: code`exports.getValue = function () { return 'linked'; };`};
  },
});
