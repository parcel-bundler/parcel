// Usage: node navigate-test.mjs <url>: links navigate on the client, without loading a new
// document, through the nested posts layout and its dynamic `$postId` route, with each route's
// loader data fetched from the server over HTTP.
import {check, open, report} from './browser.mjs';

const url = process.argv[2] ?? 'http://localhost:3200/';
const {browser, page, messages} = await open();
const results = [];
try {
  await page.goto(url);
  await page.waitForLoadState('networkidle');
  // Survives client-side navigation, but not a new document.
  await page.evaluate(() => (window.__sameDocument = true));
  const serverFnRequests = [];
  page.on('request', request => {
    if (new URL(request.url()).pathname.startsWith('/_serverFn/')) {
      serverFnRequests.push(request.url());
    }
  });

  await page.click('nav a[href="/posts"]');
  await page.waitForSelector('#select-post');
  check(results, 'navigated to the posts layout and its index', page.url().endsWith('/posts'), page.url());
  check(results, 'the layout rendered its loader data', (await page.locator('.posts li').count()) === 3);

  await page.click('.posts a[href="/posts/2"]');
  await page.waitForSelector('#post-title');
  check(results, 'navigated to a dynamic route', (await page.textContent('#post-title')) === 'TanStack Start');
  check(results, 'the layout stays around the child route', (await page.locator('.posts li').count()) === 3);

  await page.click('.posts a[href="/posts/3"]');
  await page.waitForFunction(() => document.querySelector('#post-title')?.textContent === 'QuickJS');
  check(results, 'a new param reruns the loader', (await page.textContent('#post-title')) === 'QuickJS');

  await page.goBack();
  await page.waitForFunction(() => document.querySelector('#post-title')?.textContent === 'TanStack Start');
  check(results, 'back navigates on the client', page.url().endsWith('/posts/2'), page.url());

  check(results, 'no new document was loaded', await page.evaluate(() => window.__sameDocument === true));
  check(results, 'loaders called server functions over HTTP', serverFnRequests.length >= 2, serverFnRequests.length);

  // A post that doesn't exist: its server function throws notFound().
  await page.goto(new URL('/posts/404', url).href);
  check(results, 'a missing post renders not found', (await page.textContent('main')).includes('Not found'));

  // Server rendering of a nested dynamic route.
  const html = await (await fetch(new URL('/posts/1', url))).text();
  check(results, 'the server renders a nested dynamic route', html.includes('id="post-title">Parcel 3<'));
} finally {
  // The missing post's 404 is expected.
  report(results, messages.filter(m => !m.includes('404')));
  await browser.close();
}
