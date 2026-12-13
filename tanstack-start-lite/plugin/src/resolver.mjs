// Resolves the modules TanStack Start's packages and the framework's entries import, which a Vite
// app gets from aliases and virtual modules.
//
// It reads with the `fs` Parcel gives each call, so creating or deleting one of the app's optional
// files (`src/start.ts`, say) only resolves the modules importing it again.
import {Resolver} from '@parcel/plugin';
import path from 'node:path';
import {SPECIFIERS, TAGS, routeTreePath, runtime, srcDir} from './shared.mjs';

/**
 * The app's file `name` in `src`, or when it doesn't have one, the framework's default `code`
 * under that name, so its imports resolve from `src` as the app's own would.
 */
function appFileOr(fs, options, names, code) {
  for (const name of names) {
    const filePath = path.join(srcDir(options), name);
    if (fs.existsSync(filePath)) {
      return {filePath};
    }
  }
  return {filePath: path.join(srcDir(options), names[0]), code};
}

export default new Resolver({
  resolve({dependency, specifier, options, fs}) {
    switch (specifier) {
      case SPECIFIERS.routerEntry:
        return {filePath: path.join(srcDir(options), 'router.tsx')};
      case SPECIFIERS.startEntry:
        return appFileOr(fs, options, ['start.ts', 'start.tsx'], 'export const startInstance = undefined;\n');
      case SPECIFIERS.serverFnResolver:
      case SPECIFIERS.startManifest:
        // Only the complete bundle graph says what's in them: the linker generates them.
        return {isLinked: true};
      case SPECIFIERS.serverEntry:
        return {
          filePath: path.join(srcDir(options), 'tanstack-start-lite-server.ts'),
          code: runtime(fs, 'server-entry.ts'),
        };
      case 'tanstack-start-lite:app-server-entry':
        return appFileOr(fs, options, ['server.ts', 'server.tsx'], runtime(fs, 'default-server.ts'));
      case SPECIFIERS.clientEntry: {
        let code = runtime(fs, 'client-entry.ts');
        if (options.hmrOptions) {
          code = runtime(fs, 'client-hmr.ts') + code;
        }
        return {
          filePath: path.join(srcDir(options), 'tanstack-start-lite-client.ts'),
          code,
          tags: [TAGS.clientEntry],
        };
      }
      case SPECIFIERS.appClientEntry:
        return appFileOr(fs, options, ['client.tsx', 'client.ts'], runtime(fs, 'default-client.tsx'));
    }

    // The route tree, which the transformer generates with TanStack's generator. The app imports
    // it, and TypeScript reads it, so the generator writes it to disk too; but the build doesn't
    // depend on the file being there or current.
    if (/(^|\/)routeTree\.gen(\.ts)?$/.test(specifier) && dependency.resolveFrom) {
      const filePath = path.resolve(path.dirname(dependency.resolveFrom), specifier.replace(/\.ts$/, '') + '.ts');
      if (filePath === routeTreePath(options)) {
        return {filePath, code: ''};
      }
    }
    return null;
  },
});
