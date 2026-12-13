// Usage: node hmr-test.mjs <url>, with `parcel run` serving the app: edits app files, checks the
// running page updates without reloading, and reverts the edits at the end.
import {readFileSync, writeFileSync} from 'node:fs';
import {fileURLToPath} from 'node:url';
import {check, open, report} from './browser.mjs';

const url = process.argv[2] ?? 'http://localhost:3200/';
const src = fileURLToPath(new URL('../app/src/', import.meta.url));
const originals = new Map();

/** Replaces `from` with `to` in an app file, keeping the original to restore. */
function edit(file, from, to) {
  const path = src + file;
  const code = readFileSync(path, 'utf8');
  if (!originals.has(path)) {
    originals.set(path, code);
  }
  if (!code.includes(from)) {
    throw new Error(`${file} doesn't contain ${from}`);
  }
  writeFileSync(path, code.replace(from, to));
}

function restore() {
  for (const [path, code] of originals) {
    writeFileSync(path, code);
  }
}

const {browser, page, messages} = await open();
const results = [];
const text = selector => page.textContent(selector);
const waitForText = (selector, value) =>
  page.waitForFunction(([s, v]) => document.querySelector(s)?.textContent.includes(v), [selector, value], {timeout: 15000}).then(() => true, () => false);

try {
  await page.goto(url);
  await page.waitForLoadState('networkidle');
  await page.evaluate(() => (window.__sameDocument = true));
  await page.click('#counter');
  await page.click('#counter');

  // A component edit: React Refresh updates the component, keeping its state.
  edit('routes/index.tsx', '<h1>Welcome home</h1>', '<h1>Welcome home, edited</h1>');
  check(results, 'a component edit applies', await waitForText('h1', 'Welcome home, edited'), await text('h1'));
  check(results, 'the component kept its state', (await text('#counter')) === 'Clicked 2 times', await text('#counter'));
  check(results, 'without reloading the page', await page.evaluate(() => window.__sameDocument === true));

  // A server-only edit: the server's modules update, and the page reruns its loaders.
  edit('server/db.ts', 'Hello from the server', 'Hello from the edited server');
  check(results, 'a server edit applies', await waitForText('#greeting', 'Hello from the edited server'), await text('#greeting'));
  check(results, 'the component still has its state', (await text('#counter')) === 'Clicked 2 times', await text('#counter'));
  check(results, 'still without reloading the page', await page.evaluate(() => window.__sameDocument === true));
  const html = await (await fetch(url)).text();
  check(results, 'the server renders the edit', html.includes('Hello from the edited server'));

  // A server function edit, in a module the browser also has (with the handler removed).
  edit('utils/greeting.ts', 'return serverGreeting();', "return serverGreeting() + ' (edited handler)';");
  check(results, 'a server function edit applies', await waitForText('#greeting', '(edited handler)'), await text('#greeting'));
  check(results, 'and keeps the state', (await text('#counter')) === 'Clicked 2 times', await text('#counter'));

  // A loader edit, in the route's module.
  edit('routes/index.tsx', 'loader: () => getGreeting(),', "loader: async () => (await getGreeting()) + ' (edited loader)',");
  check(results, 'a loader edit applies', await waitForText('#greeting', '(edited loader)'), await text('#greeting'));
  check(results, 'and keeps the state too', (await text('#counter')) === 'Clicked 2 times', await text('#counter'));
  const loaderHtml = await (await fetch(url)).text();
  check(results, 'the server runs the edited loader', loaderHtml.includes('(edited loader)'));

  // A stylesheet edit.
  edit('styles.css', 'font-family: system-ui, sans-serif;', 'font-family: monospace;');
  const restyled = await page
    .waitForFunction(() => getComputedStyle(document.body).fontFamily === 'monospace', null, {timeout: 15000})
    .then(() => true, () => false);
  check(results, 'a stylesheet edit applies', restyled, await page.evaluate(() => getComputedStyle(document.body).fontFamily));
  check(results, 'and keeps the state as well', (await text('#counter')) === 'Clicked 2 times', await text('#counter'));
  check(results, 'no reloads at all', await page.evaluate(() => window.__sameDocument === true));
} finally {
  restore();
  report(results, messages);
  await browser.close();
}
