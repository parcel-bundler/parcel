// Replaces the imports of SvelteKit's build-time code that Parcel's QuickJS plugin runtime can't
// load, when bundling it into `lib/kit.js`.
import {Resolver} from '@parcel/plugin';
import path from 'path';

const shims = {
  // Kit reads every route module and parses it with Vite's parser (Oxc, a native module, which
  // QuickJS can't load) for its page options, such as `prerender`. They're only used for
  // prerendering, and `null` means "can't be analysed", which the runtime handles by reading them
  // from the modules.
  '../../../exports/vite/static_analysis/index.js': `export function get_page_options() { return null; }
export function create_node_analyser() { return {get_page_options: () => null}; }
`,
  // Node 20.12's `styleText`, which QuickJS's `util` doesn't have. Kit only colours messages.
  'node:util': `export function styleText(_format, text) { return text; }
export function promisify(fn) {
  return (...args) => new Promise((resolve, reject) => fn(...args, (err, value) => (err ? reject(err) : resolve(value))));
}
`,
  // Imported along with the server runtime's request store. QuickJS has no `async_hooks`; the build
  // code never runs a request.
  'node:async_hooks': `export class AsyncLocalStorage { getStore() {} run(_store, fn, ...args) { return fn(...args); } }\n`,
  // Kit writes the modules it generates to `.svelte-kit/generated`. The plugin serves them from
  // memory instead (see `generate` in `src/resolver.js`): writes go to `files`, and reads of a file
  // the plugin didn't write there fail as if it didn't exist, so kit always "writes" every module.
  // Other reads go through the \`fs\` the plugin sets for the call running kit's code, so they only
  // invalidate that call's result.
  'node:fs': `import nodeFs from 'fs';
export const files = new Map();
export let generatedDir = null;
export function setGeneratedDir(dir) { generatedDir = dir; files.clear(); }
let realFs = nodeFs;
export function setFs(fs) { realFs = fs ?? nodeFs; }
const enoent = (file) => Object.assign(new Error('ENOENT: no such file or directory, open ' + file), {code: 'ENOENT'});
const isGenerated = (file) => generatedDir != null && String(file).startsWith(generatedDir);
export function writeFileSync(file, code) {
  if (!isGenerated(file)) throw new Error('sveltekit-lite: unexpected write to ' + file);
  files.set(String(file), String(code));
}
export function mkdirSync() {}
export function readFileSync(file, encoding) {
  if (isGenerated(file)) {
    if (files.has(String(file))) return files.get(String(file));
    throw enoent(file);
  }
  return realFs.readFileSync(file, encoding);
}
export function existsSync(file) {
  return isGenerated(file) ? files.has(String(file)) : realFs.existsSync(file);
}
export function statSync(file, options) { return realFs.statSync(file, options); }
export function readdirSync(file, options) { return realFs.readdirSync(file, options); }
export default {writeFileSync, mkdirSync, readFileSync, existsSync, statSync, readdirSync};
`,
  // QuickJS's `process` module has no default export, and its named exports are undefined (they're
  // copied from the global's own keys, but its members are getters). The global works.
  'node:process': `const p = globalThis.process;
export default p;
export const env = p.env;
export const platform = p.platform;
export const cwd = p.cwd;
`,
  // Paths of runtime modules, which kit's Vite plugin guards against importing in browsers. They're
  // found with \`new URL(..., import.meta.url)\`, which Parcel would bundle.
  './module_ids.js': `export const app_server = ''; export const app_env_private = '';\n`,
};

export default new Resolver({
  resolve({specifier, options}) {
    if (Object.hasOwn(shims, specifier)) {
      return {
        filePath: path.join(options.projectRoot, 'shims', specifier.replace(/[^a-z_]/g, '_') + '.js'),
        code: shims[specifier],
      };
    }
    return null;
  },
});
