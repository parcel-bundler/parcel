// Usage: node secret-test.mjs <dist dir> [origin]: checks the server-only secret in
// `src/lib/server/posts.ts` is in no file for browsers (scripts, styles and their source maps),
// and, given the origin of a running server, in none of the scripts a page loads.
import {readdirSync, readFileSync, statSync} from 'node:fs';
import {join} from 'node:path';
import {launch} from './browser.mjs';
const SECRET = 'sveltekit-lite-server-secret-7f3a9c';
const [dist, origin] = process.argv.slice(2);

function files(dir) {
  return readdirSync(dir).flatMap(name => {
    const path = join(dir, name);
    return statSync(path).isDirectory() ? files(path) : [path];
  });
}

const client = files(join(dist, 'client'));
const server = files(dist).filter(file => !file.startsWith(join(dist, 'client')));
const results = {
  clientFiles: client.length,
  clientWithSecret: client.filter(file => readFileSync(file, 'utf8').includes(SECRET)),
  // The server has it, so the check would find it.
  serverHasSecret: server.some(file => readFileSync(file, 'utf8').includes(SECRET)),
};

if (origin) {
  const {browser, page} = await launch();
  const scripts = [];
  let notModified = 0;
  page.on('response', async r => {
    if (r.request().resourceType() !== 'script') return;
    // Revalidated from the cache (304): its body was checked when it was first loaded.
    if (r.status() === 304) return notModified++;
    scripts.push({url: r.url(), body: await r.text()});
  });
  for (const path of ['/', '/posts', '/posts/hello', '/about']) {
    await page.goto(origin + path);
    await page.waitForLoadState('networkidle');
  }
  results.scriptsLoaded = scripts.length;
  results.notModified = notModified;
  results.scriptsWithSecret = scripts.filter(s => s.body.includes(SECRET)).map(s => s.url);
  await browser.close();
}
console.log(JSON.stringify(results, null, 2));
