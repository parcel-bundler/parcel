import {Linker, code, importSymbol} from '@parcel/plugin';

// Wraps the functions of `log-*.js` modules, and adds to the values of `count.js`, however they're
// imported.
export default new Linker({
  link({dependency, bundleGraph}) {
    let isLinked = false;
    let exports = {};
    for (let {name, asset, exportName} of bundleGraph.getDependencySymbols(dependency)) {
      let value = importSymbol(asset, exportName);
      if (/log-[a-z]+\.js$/.test(asset.filePath)) {
        exports[name] = code`log(${JSON.stringify(name)}, ${value})`;
        isLinked = true;
      } else if (/[\\/]count\.js$/.test(asset.filePath)) {
        exports[name] = code`${value} + 1`;
        isLinked = true;
      } else {
        exports[name] = code`${value}`;
      }
    }
    return isLinked
      ? {
          code: code`const log = (name, fn) => (...args) => 'logged ' + name + ' ' + fn(...args)`,
          exports,
        }
      : null;
  },
});
