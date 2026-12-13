// Usage: node hmr-test.mjs <url> <app dir>: edits the app while a page is open, under `parcel run`.
// Every edit is reverted at the end.
import {readFileSync, writeFileSync, mkdirSync, rmSync} from 'node:fs';
import {join} from 'node:path';
import {launch} from './browser.mjs';
const [url, appDir] = process.argv.slice(2);
const {browser, page, messages} = await launch();
const results = {};
const edits = [];
const created = [];
function edit(file, from, to) {
  const path = join(appDir, file);
  const original = readFileSync(path, 'utf8');
  if (!original.includes(from)) throw new Error(`${file} has no ${from}`);
  edits.push([path, original]);
  writeFileSync(path, original.replace(from, to));
}
const server = async path => {
  const response = await fetch(new URL(path, url));
  return {html: await response.text(), pid: response.headers.get('x-server-pid'), status: response.status};
};
const notReloaded = () => page.evaluate(() => window.__notReloaded === true);
const mark = () => page.evaluate(() => (window.__notReloaded = true));
const waitForText = (selector, text) =>
  page.waitForFunction(([s, t]) => document.querySelector(s)?.textContent.includes(t), [selector, text], {timeout: 15000});
try {
  const {pid} = await server('/');
  results.pid = pid;

  // 1. A component: the page's state survives (Svelte 5 remounts the edited component itself).
  await page.goto(url);
  await page.waitForLoadState('networkidle');
  const counter = page.locator('button.counter');
  for (let i = 0; i < 3; i++) await counter.click();
  await mark();
  let t = Date.now();
  edit('src/lib/Counter.svelte', "label: string = 'Count'", "label: string = 'Clicks'");
  await waitForText('button.counter', 'Clicks');
  results.component = {
    ms: Date.now() - t,
    notReloaded: await notReloaded(),
    button: await counter.textContent(),
    serverRendersIt: (await server('/')).html.includes('Clicks: 0'),
    css: await counter.evaluate(b => getComputedStyle(b).borderTopColor),
  };
  await counter.click();
  results.component.afterClick = await counter.textContent();

  // 2. A component's style.
  t = Date.now();
  edit('src/lib/Counter.svelte', 'border: 2px solid #ff3e00;', 'border: 2px solid #0000ff;');
  await page.waitForFunction(() => getComputedStyle(document.querySelector('button.counter')).borderTopColor === 'rgb(0, 0, 255)', null, {timeout: 15000});
  results.style = {ms: Date.now() - t, notReloaded: await notReloaded(), button: await counter.textContent()};

  // 3. The root layout, which every page uses.
  t = Date.now();
  edit('src/routes/+layout.svelte', '>About<', '>About us<');
  await waitForText('nav', 'About us');
  results.layout = {
    ms: Date.now() - t,
    notReloaded: await notReloaded(),
    button: await counter.textContent(),
    serverRendersIt: (await server('/about')).html.includes('About us'),
  };

  // 4. A universal load, which runs in both environments. Nothing accepts its update in the
  // browser, so the page reloads, as with Vite.
  await mark();
  t = Date.now();
  edit('src/routes/+page.ts', "greeting: 'Welcome to SvelteKit on Parcel'", "greeting: 'Welcome back'");
  await waitForText('h1', 'Welcome back');
  results.universalLoad = {ms: Date.now() - t, notReloaded: await notReloaded(), serverRendersIt: (await server('/')).html.includes('Welcome back')};

  // 5. A server load: only the server reruns it, and the page refetches its data.
  await page.getByRole('link', {name: 'Posts', exact: true}).click();
  await page.waitForURL(u => u.pathname === '/posts');
  await mark();
  t = Date.now();
  edit('src/routes/posts/+page.server.ts', "heading: 'All posts'", "heading: 'Every post'");
  await waitForText('h1', 'Every post');
  results.serverLoad = {ms: Date.now() - t, notReloaded: await notReloaded()};

  // 6. A server-only module.
  await page.getByRole('link', {name: 'Hello, Parcel'}).click();
  await page.waitForURL(u => u.pathname === '/posts/hello');
  await mark();
  t = Date.now();
  edit('src/lib/server/posts.ts', "body: 'SvelteKit running on Parcel 3.'", "body: 'Edited on the server.'");
  await waitForText('article', 'Edited on the server.');
  results.serverModule = {ms: Date.now() - t, notReloaded: await notReloaded()};

  // Every update so far applied to the running server.
  results.samePid = (await server('/')).pid === pid;

  // 7. A new route. Parcel generates kit's modules again, and the new route's bundles reload the page
  // and restart the server.
  t = Date.now();
  const dir = join(appDir, 'src/routes/added');
  mkdirSync(dir);
  created.push(dir);
  writeFileSync(join(dir, '+page.svelte'), '<h1>Added route</h1>\n');
  let added;
  for (let i = 0; i < 50; i++) {
    // Refused while the server restarts.
    added = await server('/added').catch(() => ({status: 0, html: ''}));
    if (added.status === 200) break;
    await new Promise(r => setTimeout(r, 200));
  }
  results.newRoute = {ms: Date.now() - t, status: added.status, rendersIt: added.html.includes('Added route')};
  await page.waitForTimeout(1000);
  await page.goto(new URL('/added', url).href);
  results.newRoute.h1 = await page.locator('h1').textContent();
} finally {
  for (const [path, original] of edits.reverse()) writeFileSync(path, original);
  for (const dir of created) rmSync(dir, {recursive: true});
  console.log(JSON.stringify({results, messages}, null, 2));
  await browser.close();
}
