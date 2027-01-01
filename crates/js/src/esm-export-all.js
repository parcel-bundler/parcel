/* exported $parcel$exportAll, $parcel$interopNamespace */

// Re-exports a module's exports for `export *` (see esm-helpers.js).
function $parcel$exportAll(source, dest) {
  Object.keys(source).forEach(function (key) {
    if (
      key === 'default' ||
      key === '__esModule' ||
      Object.prototype.hasOwnProperty.call(dest, key)
    ) {
      return;
    }

    Object.defineProperty(dest, key, {
      enumerable: true,
      configurable: true,
      get: function () {
        return source[key];
      },
    });
  });

  return dest;
}

// Builds a module namespace object from a CommonJS module's `module.exports`.
function $parcel$interopNamespace(moduleExports) {
  var namespace = $parcel$exportAll(moduleExports, {});
  $parcel$export(namespace, 'default', function () {
    return moduleExports.__esModule
      ? moduleExports.default
      : moduleExports;
  });
  return namespace;
}
