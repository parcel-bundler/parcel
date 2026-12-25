import {Linker, code} from '@parcel/plugin';

export default new Linker({
  link({target}) {
    if (target.target.environment === 'browser') {
      return {code: code`exports.value = 'client reference'; exports.other = 'star';`};
    }
  },
});
