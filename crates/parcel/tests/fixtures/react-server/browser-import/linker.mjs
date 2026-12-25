import {Linker, code, bundleUrl} from '@parcel/plugin';

export default new Linker({
  link({target, bundle}) {
    if (target.target.environment === 'browser' && bundle) {
      return {code: code`module.exports = Promise.resolve({url: ${bundleUrl(bundle)}});`};
    }
  },
});
