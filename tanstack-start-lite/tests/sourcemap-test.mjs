// Usage: node sourcemap-test.mjs [dist]: after a build, maps code in the browser's and the server's
// bundles back through their source maps, and checks each lands on the line it was written on.
// Uses @jridgewell/trace-mapping, from the plugin's dependencies.
import {readdirSync, readFileSync} from 'node:fs';
import {createRequire} from 'node:module';
import {dirname, join, resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import {check, report} from './browser.mjs';

const require = createRequire(new URL('../plugin/package.json', import.meta.url));
const {AnyMap, originalPositionFor} = require('@jridgewell/trace-mapping');

const app = fileURLToPath(new URL('../app/', import.meta.url));
const dist = resolve(process.argv[2] ?? join(app, 'dist'));
const results = [];

function files(dir) {
  return readdirSync(dir, {withFileTypes: true}).flatMap(entry =>
    entry.isDirectory() ? files(join(dir, entry.name)) : entry.name.endsWith('.js') ? [join(dir, entry.name)] : [],
  );
}

/**
 * Finds `needle` (a regular expression matching development and minified code) in the bundles in
 * `dir`, maps it back, and checks it lands on the line of
 * `source` that contains `line` (the source's own text, which may differ from the output's).
 */
function expectMapped(name, dir, needle, source, line) {
  const bundle = files(join(dist, dir)).find(file => needle.test(readFileSync(file, 'utf8')));
  if (!bundle) {
    check(results, name, false, `no bundle in ${dir} contains ${needle}`);
    return;
  }
  const code = readFileSync(bundle, 'utf8');
  const offset = code.search(needle);
  const before = code.slice(0, offset).split('\n');
  const map = new AnyMap(JSON.parse(readFileSync(bundle + '.map', 'utf8')), bundle + '.map');
  const position = originalPositionFor(map, {line: before.length, column: before.at(-1).length});
  const expected = readFileSync(join(app, source), 'utf8').split('\n').findIndex(l => l.includes(line)) + 1;
  const mappedSource = position.source && resolve(dirname(bundle), position.source);
  check(
    results,
    name,
    mappedSource === join(app, source) && position.line === expected,
    {bundle: bundle.slice(dist.length + 1), mapped: `${position.source}:${position.line}:${position.column}`, expected: `${source}:${expected}`},
  );
}

// A route component, split from its route by TanStack's code splitter in browsers.
expectMapped('browser: a split route component', 'client', /"counter"/, 'src/routes/index.tsx', 'id="counter"');
// A route's options, left in the route module.
expectMapped('browser: a route module', 'client', /fetchPost\)\(\{\s*data: ?\w+(\.params)?\.postId/, 'src/routes/posts.$postId.tsx', 'data: params.postId');
// A server function's RPC stub, compiled by Start's compiler.
expectMapped('browser: a server function stub', 'client', /createClientRpc\)\("eeb64591/, 'src/utils/todos.ts', '.handler(async ({data}) => addTodo');
// The server function's handler, in its provider module.
expectMapped('server: a server function handler', 'server', /addTodo\)\(\w+\.text\)/, 'src/utils/todos.ts', 'addTodo(data.text)');
// Server-only code.
expectMapped('server: server-only code', 'server', /Read the README/, 'src/server/db.ts', "'Read the README'");
report(results, []);
