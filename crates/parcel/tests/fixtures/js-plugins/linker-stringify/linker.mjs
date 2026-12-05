import {Linker, code, bundleUrl} from '@parcel/plugin';

export default new Linker({
  link({bundle}) {
    if (!bundle) {
      return null;
    }
    // Wrong: the URL isn't known yet, so it can't be part of a string.
    return {code: code`module.exports = ${JSON.stringify('<script src=' + bundleUrl(bundle) + '>')};`};
  },
});
