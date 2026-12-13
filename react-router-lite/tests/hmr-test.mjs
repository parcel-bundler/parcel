// Usage: node hmr-test.mjs <origin> <app dir> [parcel pid]: edits the app while a page is open,
// under `parcel run`, and reverts the edits at the end. With Parcel's pid, it also checks the
// server process it runs is the same one throughout.
import {execFileSync} from 'node:child_process';
import {readFileSync, writeFileSync} from 'node:fs';
import {join} from 'node:path';
import {open} from './browser.mjs';
const [origin, appDir, parcelPid] = process.argv.slice(2);
const {browser, page, messages} = await open();
const results = {};
const edits = [];
function edit(file, from, to) {
  const path = join(appDir, file);
  const original = readFileSync(path, 'utf8');
  if (!original.includes(from)) throw new Error(`${file} has no ${from}`);
  edits.push([path, original]);
  writeFileSync(path, original.replace(from, to));
}
const serverHtml = async path => (await fetch(new URL(path, origin))).text();
const serverPid = () => (parcelPid ? execFileSync('pgrep', ['-P', parcelPid]).toString().trim() : null);
const notReloaded = () => page.evaluate(() => window.__notReloaded === true);
const counter = () => page.locator('#counter').textContent();
const firstPid = serverPid();
try {
  await page.goto(origin + '/');
  await page.waitForLoadState('networkidle');
  for (let i = 0; i < 3; i++) await page.locator('#counter').click();
  await page.evaluate(() => (window.__notReloaded = true));

  // 1. A route component: React Refresh keeps its state.
  let t = Date.now();
  edit('app/routes/home.tsx', 'Welcome to React Router on Parcel', 'Welcome to HMR on Parcel');
  await page.waitForFunction(() => document.querySelector('h1')?.textContent.includes('HMR'), null, {timeout: 10000});
  results.component = {
    ms: Date.now() - t,
    notReloaded: await notReloaded(),
    counter: await counter(),
    serverRendersIt: (await serverHtml('/')).includes('Welcome to HMR'),
  };
  await page.locator('#counter').click();
  results.component.counterAfterClick = await counter();

  // 2. The root route's layout, which every page renders.
  t = Date.now();
  edit('app/root.tsx', '>About<', '>About us<');
  await page.waitForFunction(() => document.querySelector('nav')?.textContent.includes('About us'), null, {timeout: 10000});
  results.rootLayout = {
    ms: Date.now() - t,
    notReloaded: await notReloaded(),
    counter: await counter(),
    serverRendersIt: (await serverHtml('/about')).includes('About us'),
  };

  // 3. A loader, which only the server runs: the page revalidates without reloading.
  t = Date.now();
  edit('app/routes/home.tsx', 'renderedAt: new Date().toISOString()', "renderedAt: 'HMR ' + new Date().toISOString()");
  await page.waitForFunction(() => document.querySelector('#rendered-at')?.textContent.includes('HMR'), null, {timeout: 10000});
  results.loader = {ms: Date.now() - t, notReloaded: await notReloaded(), counter: await counter(), text: await page.locator('#rendered-at').textContent()};

  // 4. A server-only module the posts' loaders use.
  await page.getByRole('link', {name: 'Posts', exact: true}).click();
  await page.waitForSelector('#pick');
  t = Date.now();
  edit('app/data/db.server.ts', "title: 'Hello, Parcel'", "title: 'Hello, HMR'");
  await page.waitForFunction(() => document.querySelector('.posts')?.textContent.includes('Hello, HMR'), null, {timeout: 10000});
  results.serverModule = {ms: Date.now() - t, notReloaded: await notReloaded()};

  // 5. An action.
  await page.getByRole('link', {name: 'Todos', exact: true}).click();
  await page.waitForSelector('#todos');
  t = Date.now();
  edit('app/routes/todos.tsx', "'A todo needs a title'", "'Please enter a title'");
  let error;
  for (let i = 0; i < 50; i++) {
    await page.waitForTimeout(200);
    await page.locator('#add').click();
    await page.waitForSelector('#error');
    error = await page.locator('#error').textContent();
    if (error.startsWith('Please')) break;
  }
  results.action = {ms: Date.now() - t, error, notReloaded: await notReloaded()};
  results.serverProcess = {before: firstPid, after: serverPid()};
} finally {
  for (const [path, original] of edits.reverse()) writeFileSync(path, original);
  console.log(JSON.stringify({results, messages}, null, 2));
  await browser.close();
}
