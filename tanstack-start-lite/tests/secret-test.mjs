// Usage: node secret-test.mjs [dist]: after a build, checks the server-only secret in
// `src/server/db.ts` is in no file browsers can load (scripts, stylesheets and source maps), but
// is in the server's.
import {readdirSync, readFileSync} from 'node:fs';
import {join, resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import {check, report} from './browser.mjs';

const app = fileURLToPath(new URL('../app/', import.meta.url));
const dist = resolve(process.argv[2] ?? join(app, 'dist'));
const secret = readFileSync(join(app, 'src/server/db.ts'), 'utf8').match(/SECRET = '([^']+)'/)[1];

function files(dir) {
  return readdirSync(dir, {withFileTypes: true}).flatMap(entry =>
    entry.isDirectory() ? files(join(dir, entry.name)) : [join(dir, entry.name)],
  );
}

const results = [];
const browserFiles = files(join(dist, 'client'));
const leaks = browserFiles.filter(file => readFileSync(file, 'utf8').includes(secret));
check(results, `no browser file contains the secret (${browserFiles.length} files)`, leaks.length === 0, leaks);
const serverFiles = files(dist).filter(file => !file.startsWith(join(dist, 'client')));
check(
  results,
  'the server has it',
  serverFiles.some(file => readFileSync(file, 'utf8').includes(secret)),
);
report(results, []);
