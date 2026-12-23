// Resolves the modules TanStack Start's packages and the framework's entries import, which a Vite
// app gets from aliases and virtual modules.
//
// The framework's own modules, the defaults of the app's optional files and the route tree are
// virtual: the resolver resolves each to a path in `src`, so its imports resolve from there as the
// app's own would, and `load` generates its code when it's transformed (see `MODULES`).
//
// It reads with the `fs` Parcel gives each call, so creating or deleting one of the app's optional
// files (`src/start.ts`, say) only resolves the modules importing it again, and a change to a route
// file only loads the route tree again.
import {Resolver} from '@parcel/plugin';
import path from 'node:path';
import {loadRouteTree} from './route-tree.mjs';
import {SPECIFIERS, TAGS, routeTreePath, runtime, srcDir} from './shared.mjs';

/**
 * The code of each virtual module, by its file name in `src`. `load` only has the asset to go on,
 * since it may run on another thread than `resolve` did.
 */
const MODULES = {
  'tanstack-start-lite-server.ts': ({fs}) => runtime(fs, 'server-entry.ts'),
  'tanstack-start-lite-client.ts': ({fs, options}) =>
    (options.hmrOptions ? runtime(fs, 'client-hmr.ts') : '') + runtime(fs, 'client-entry.ts'),
  'routeTree.gen.ts': ({asset, options, config, fs}) => loadRouteTree(asset, options, config, fs),
  // The defaults of the app's optional files.
  'start.ts': () => 'export const startInstance = undefined;\n',
  'server.ts': ({fs}) => runtime(fs, 'default-server.ts'),
  'client.tsx': ({fs}) => runtime(fs, 'default-client.tsx'),
};

/** The virtual module `name` in `src` (see `MODULES`). */
function virtual(options, config, name, rest) {
  return {filePath: path.join(srcDir(options, config), name), load: true, ...rest};
}

/** The app's file `names[0]` in `src`, or one of the others, or else the framework's default. */
function appFileOr(fs, options, config, names) {
  for (const name of names) {
    const filePath = path.join(srcDir(options, config), name);
    if (fs.existsSync(filePath)) {
      return {filePath};
    }
  }
  return virtual(options, config, names[0]);
}

export default new Resolver({
  resolve({dependency, specifier, options, config, fs}) {
    switch (specifier) {
      case SPECIFIERS.routerEntry:
        return {filePath: path.join(srcDir(options, config), 'router.tsx')};
      case SPECIFIERS.startEntry:
        return appFileOr(fs, options, config, ['start.ts', 'start.tsx']);
      case SPECIFIERS.serverFnResolver:
      case SPECIFIERS.startManifest:
        // Only the complete bundle graph says what's in them: the linker generates them.
        return {isLinked: true};
      case SPECIFIERS.serverEntry:
        return virtual(options, config, 'tanstack-start-lite-server.ts');
      case 'tanstack-start-lite:app-server-entry':
        return appFileOr(fs, options, config, ['server.ts', 'server.tsx']);
      case SPECIFIERS.clientEntry:
        return virtual(options, config, 'tanstack-start-lite-client.ts', {tags: [TAGS.clientEntry]});
      case SPECIFIERS.appClientEntry:
        return appFileOr(fs, options, config, ['client.tsx', 'client.ts']);
    }

    // The route tree, generated with TanStack's generator. The app imports it, and TypeScript
    // reads it, so the generator writes it to disk too; but the build doesn't depend on the file
    // being there or current.
    if (/(^|\/)routeTree\.gen(\.ts)?$/.test(specifier) && dependency.resolveFrom) {
      const filePath = path.resolve(path.dirname(dependency.resolveFrom), specifier.replace(/\.ts$/, '') + '.ts');
      if (filePath === routeTreePath(options, config)) {
        return {filePath, load: true};
      }
    }
    return null;
  },

  load({asset, options, config, fs}) {
    const name = path.relative(srcDir(options, config), asset.filePath);
    return MODULES[name]({asset, options, config, fs});
  },
});
