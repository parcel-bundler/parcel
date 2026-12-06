import {Linker, code} from '@parcel/plugin';

// Links imports across environments to nothing.
export default new Linker({
  link({importer, target}) {
    return target.target.environment === importer.target.environment ? null : {code: code``};
  },
});
