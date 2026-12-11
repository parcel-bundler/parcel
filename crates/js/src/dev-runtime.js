/* global parcelRequireName, modules, mainEntry, entries, awaitedBundles, externals, manifest, distDir, publicUrl, bundleUrl */

// Save the require from previous bundle to this closure if any
var previousRequire =
  typeof globalThis[parcelRequireName] === 'function' &&
  globalThis[parcelRequireName];

var importMap = previousRequire.i || {};
// Maps stable bundle keys to content hashed names for the bundles this context can load. Every
// bundle shares one map. The first runtime on a page seeds it from the page's manifest (see the HTML
// packager), a JSON data block rather than an inline script so Content Security Policies allow it.
// Context roots that aren't loaded by a page add their own.
if (
  !previousRequire &&
  typeof document !== 'undefined' &&
  typeof document.querySelectorAll === 'function'
) {
  var pageManifests = document.querySelectorAll(
    'script[type="application/json"][data-parcel-manifest]',
  );
  for (var i = 0; i < pageManifests.length; i++) {
    Object.assign(importMap, JSON.parse(pageManifests[i].textContent));
  }
}
Object.assign(importMap, manifest);
var cache = previousRequire.cache || {};

// Do not use `require` to prevent Webpack from trying to bundle this call
var nodeRequire =
  typeof module !== 'undefined' &&
  typeof module.require === 'function' &&
  module.require.bind(module);

function parcelRequire(name, jumped) {
  if (!cache[name]) {
    if (!modules[name]) {
      if (Object.prototype.hasOwnProperty.call(externals, name)) {
        return externals[name];
      }
      // if we cannot find the module within our internal map or
      // cache jump to the current global require ie. the last bundle
      // that was added to the page.
      var currentRequire =
        typeof globalThis[parcelRequireName] === 'function' &&
        globalThis[parcelRequireName];
      if (!jumped && currentRequire) {
        return currentRequire(name, true);
      }

      // If there are other bundles on this page the require from the
      // previous one is saved to 'previousRequire'. Repeat this as
      // many times as there are bundles until the module is found or
      // we exhaust the require chain.
      if (previousRequire) {
        return previousRequire(name, true);
      }

      // Try the node require function if it exists.
      if (nodeRequire && typeof name === 'string') {
        return nodeRequire(name);
      }

      var err = new Error("Cannot find module '" + name + "'");
      err.code = 'MODULE_NOT_FOUND';
      throw err;
    }

    localRequire.resolve = resolve;
    localRequire.cache = {};

    var module = (cache[name] = new parcelRequire.Module(name));
    module.require = localRequire;

    // The ESM helpers the bundle defines are also passed to hot updates, which run outside of it
    // (see `hot_update_code`).
    modules[name][0].call(
      module.exports,
      module,
      module.exports,
      localRequire,
      globalThis,
      $parcel$export,
      $parcel$exportAll,
      $parcel$interopDefault,
      $parcel$defineInteropFlag,
    );

    // A module that replaced its exports object (e.g. `module.exports = ...`) can't be updated in
    // place, so importers that kept the previous one get its previous properties back.
    var previous = module._previousExports;
    if (previous) {
      module._previousExports = undefined;
      if (module.exports !== previous.exports) {
        Object.defineProperties(previous.exports, previous.descriptors);
      }
    }
  }

  return cache[name].exports;

  function localRequire(x) {
    var res = localRequire.resolve(x);
    if (res === false) {
      return {};
    }

    if (Array.isArray(res)) {
      var m = {__esModule: true};
      res.forEach(function (v) {
        var key = v[0];
        var id = v[1];
        var exp = v[2] || v[0];
        var x = parcelRequire(id);
        if (key === '*') {
          Object.keys(x).forEach(function (key) {
            if (
              key === 'default' ||
              key === '__esModule' ||
              Object.prototype.hasOwnProperty.call(m, key)
            ) {
              return;
            }

            Object.defineProperty(m, key, {
              enumerable: true,
              configurable: true,
              get: function () {
                return x[key];
              },
            });
          });
        } else if (exp === '*') {
          Object.defineProperty(m, key, {
            enumerable: true,
            configurable: true,
            value: x,
          });
        } else {
          Object.defineProperty(m, key, {
            enumerable: true,
            configurable: true,
            get: function () {
              if (exp === 'default') {
                return x.__esModule ? x.default : x;
              }
              return x[exp];
            },
          });
        }
      });
      return m;
    } else if (res && typeof res === 'object' && res.value) {
      return res.value;
    }

    return parcelRequire(res);
  }

  function resolve(x) {
    var id = modules[name][1][x];
    return id != null ? id : x;
  }
}

parcelRequire.isParcelRequire = true;
parcelRequire.Module = Module;
parcelRequire.modules = modules;
parcelRequire.externals = externals;
parcelRequire.cache = cache;
parcelRequire.parent = previousRequire;
parcelRequire.distDir = distDir;
parcelRequire.publicUrl = publicUrl;
parcelRequire.devServer = null;
parcelRequire.i = importMap;

Object.defineProperty(parcelRequire, 'root', {
  get: function () {
    return globalThis[parcelRequireName];
  },
});

globalThis[parcelRequireName] = parcelRequire;

function parcelLoadJS(bundleId) {
  // Bundle ids are relative to the dist root; `distDir` is the path from this
  // bundle's directory back to that root, so the import resolves correctly
  // regardless of where this bundle is nested.
  return import(distDir + (importMap[bundleId] || bundleId));
}

function parcelNodeRequire(name) {
  return nodeRequire(distDir + name);
}

function parcelResolve(bundleId) {
  var name = importMap[bundleId] || bundleId;
  // In Node, bundles are referenced by their file URLs. Bundle ids are dist-root-relative, and
  // `distDir` is the path from this bundle's directory back to that root.
  return bundleUrl ? new URL(distDir + name, bundleUrl).href : publicUrl + name;
}

// Pending and completed stylesheet loads by URL, shared by every bundle on the page so concurrent
// loads of the same stylesheet wait on one link.
var cssLoads = (parcelRequire.cssLoads = previousRequire.cssLoads || {});

function parcelLoadCSS(bundleId, media) {
  // Like parcelResolve: bundle ids are dist-root-relative, and link hrefs resolve against the
  // document rather than this bundle, so they must be based on the public URL.
  var url = publicUrl + (importMap[bundleId] || bundleId);
  if (cssLoads[url]) {
    return cssLoads[url];
  }

  return (cssLoads[url] = new Promise(function (resolve, reject) {
    if (typeof document === 'undefined') {
      return resolve();
    }

    var link = document.createElement('link');
    link.rel = 'stylesheet';
    link.href = url;
    // Every rule is already wrapped in its own condition; the attribute only
    // lets the browser deprioritize a stylesheet that cannot apply.
    link.media = media || '';

    // Don't insert a stylesheet that is already on the page (e.g. from the HTML). Like other
    // bundlers, this keeps its existing position even if a fresh load would order it differently:
    // duplicate links multiply the number of rules the browser must match and can be very slow.
    var existing = document.getElementsByTagName('link');
    for (var i = 0; i < existing.length; i++) {
      if (
        existing[i].href === link.href &&
        existing[i].relList.contains('stylesheet')
      ) {
        return resolve();
      }
    }

    link.onerror = function (e) {
      link.onerror = link.onload = null;
      link.remove();
      delete cssLoads[url];
      reject(e);
    };

    link.onload = function () {
      link.onerror = link.onload = null;
      resolve();
    };

    // Lazily loaded styles apply after everything already in the document,
    // which may include stylesheets emitted in <body>; appending to <head>
    // would jump ahead of those. Insert after the last current stylesheet.
    var sheets = document.querySelectorAll('link[rel~="stylesheet"], style');
    var last = sheets[sheets.length - 1];
    if (last && last.parentNode) {
      last.parentNode.insertBefore(link, last.nextSibling);
    } else {
      document.getElementsByTagName('head')[0].appendChild(link);
    }
  }));
}

parcelRequire.loadJS = parcelLoadJS;
parcelRequire.load = parcelLoadJS;
parcelRequire.nodeRequire = parcelNodeRequire;
parcelRequire.loadCSS = parcelLoadCSS;
parcelRequire.resolve = parcelResolve;
parcelRequire.extendImportMap = function (map) {
  Object.assign(importMap, map);
};

function runEntries() {
  if (entries) {
    for (var i = 0; i < entries.length; i++) {
      parcelRequire(entries[i]);
    }
  }

  if (mainEntry) {
    // Expose entry point to Node, AMD or browser globals
    // Based on https://github.com/ForbesLindesay/umd/blob/master/template.js
    var mainExports = parcelRequire(mainEntry);

    // CommonJS
    if (typeof exports === 'object' && typeof module !== 'undefined') {
      module.exports = mainExports;

      // RequireJS
    } else if (typeof define === 'function' && define.amd) {
      define(function () {
        return mainExports;
      });
    }
  }
}

function Module(moduleName) {
  this.id = moduleName;
  this.bundle = parcelRequire;
  this.require = nodeRequire;
  this.exports = {};
}

function loadAndRunEntries() {
  // A root a page runs as soon as it has loaded (e.g. `<script type="module" async>`) may run before
  // the page's tags for the bundles it depends on, so it loads them first. The browser shares one
  // module instance per URL, so this doesn't load them twice.
  if (awaitedBundles.length) {
    Promise.all(
      awaitedBundles.map(function (bundleId) {
        return parcelLoadJS(bundleId);
      }),
    ).then(runEntries);
  } else {
    runEntries();
  }
}
