// Usage: node sourcemap-test.mjs <app dir>, after building into an empty `dist`: finds code from
// source files in the built bundles and checks their source maps point back to where it's written,
// with the file's original contents.
import {SourceMap} from 'node:module';
import {readdirSync, readFileSync, statSync, existsSync} from 'node:fs';
import {join, resolve} from 'node:path';
const appDir = resolve(process.argv[2]);
const dist = join(appDir, 'dist');

// Code in source files, and how it looks once compiled and maybe minified: the map should point
// from the first group's position in a bundle to the position of `token` in `code` in the file.
const checks = [
  // Svelte's compiler maps the prop's name in `$.prop(...)` to somewhere in its declaration.
  {file: 'src/lib/Counter.svelte', code: 'let { count = $bindable(0) }', token: 'count', generated: /prop\([\w$]+,\s*(["']count["'])/, env: 'client', lineOnly: true},
  {file: 'src/routes/+layout.svelte', code: "startsWith('/posts')", token: "'/posts'", generated: /startsWith\((["']\/posts["'])\)/, env: 'client'},
  {file: 'src/routes/+layout.svelte', code: "startsWith('/posts')", token: "'/posts'", generated: /startsWith\((["']\/posts["'])\)/, env: 'server'},
  {file: 'src/routes/+page.ts', code: "'Welcome to SvelteKit on Parcel'", generated: /(["']Welcome to SvelteKit on Parcel["'])/, env: 'client'},
  {file: 'src/routes/posts/+page.server.ts', code: "'All posts'", generated: /(["']All posts["'])/, env: 'server'},
  {file: 'src/lib/server/posts.ts', code: "'sveltekit-lite-server-secret-7f3a9c'", generated: /(["']sveltekit-lite-server-secret-7f3a9c["'])/, env: 'server'},
  // Minified CSS is mapped by rule.
  {file: 'src/lib/Counter.svelte', code: '.counter {', token: '.counter', generated: /(\.counter\.svelte-\w+\s*\{[^}]*#ff3e00)/, env: 'client-css'},
];

function files(dir) {
  return readdirSync(dir).flatMap(name => {
    const path = join(dir, name);
    return statSync(path).isDirectory() ? files(path) : [path];
  });
}
// Build into an empty `dist`: Parcel leaves older builds' files in it.
const bundles = files(dist).filter(file => /\.(js|css)$/.test(file) && existsSync(file + '.map'));

/** The original contents of `source` in a map, which may be an index map of sections. */
function sourceContent(map, source) {
  if (map.sections) {
    return map.sections.map(section => sourceContent(section.map, source)).find(c => c != null);
  }
  const i = map.sources.findIndex(s => source.endsWith(s.replace(/^(\.\.\/)+/, '')));
  return i < 0 ? undefined : map.sourcesContent?.[i];
}

function position(code, index) {
  const lines = code.slice(0, index).split('\n');
  return {line: lines.length, column: lines.at(-1).length};
}

const results = [];
for (const {file, code: snippet, token = snippet, generated, env, lineOnly} of checks) {
  const original = readFileSync(join(appDir, file), 'utf8');
  if (!original.includes(snippet)) throw new Error(`${file} has no ${snippet}`);
  const expected = position(original, original.indexOf(snippet) + snippet.indexOf(token));
  const candidates = bundles.filter(bundle => {
    const inClient = bundle.startsWith(join(dist, 'client'));
    const isCss = bundle.endsWith('.css');
    return env === 'client-css' ? isCss : env === 'client' ? inClient && !isCss : !inClient;
  });
  const result = {file, env, expected: `${expected.line}:${expected.column}`, found: null};
  for (const bundle of candidates) {
    const code = readFileSync(bundle, 'utf8');
    const payload = JSON.parse(readFileSync(bundle + '.map', 'utf8'));
    const map = new SourceMap(payload);
    // A file's code can be in several bundles; check each place it appears.
    for (const match of code.matchAll(new RegExp(generated, 'g'))) {
      const {line, column} = position(code, match.index + match[0].indexOf(match[1]));
      const entry = map.findEntry(line - 1, column);
      // Relative to the bundle, or to the project with a `sourceRoot`.
      if (!entry?.originalSource?.endsWith(file)) continue;
      result.found = `${entry.originalLine + 1}:${entry.originalColumn}`;
      result.source = entry.originalSource;
      result.bundle = bundle.slice(dist.length + 1);
      result.sourcesContentIsOriginal = sourceContent(payload, entry.originalSource) === original;
      result.ok = entry.originalLine + 1 === expected.line && (lineOnly || entry.originalColumn === expected.column);
      break;
    }
    if (result.found) break;
  }
  results.push(result);
}
console.log(JSON.stringify(results, null, 2));
