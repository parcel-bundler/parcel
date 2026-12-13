// Usage: node navigate-test.mjs <origin>: loads /, then follows links without reloading.
import {launch} from './browser.mjs';
const {browser, page, messages} = await launch();
const documents = [];
const scripts = [];
const data = [];
page.on('request', r => {
  const {pathname} = new URL(r.url());
  if (r.resourceType() === 'document') documents.push(pathname);
  if (r.resourceType() === 'script') scripts.push(pathname);
  if (pathname.endsWith('__data.json')) data.push(pathname);
});
await page.goto(process.argv[2] + '/');
await page.waitForLoadState('networkidle');
// State that only survives client-side navigation.
await page.evaluate(() => (window.__notReloaded = true));
const steps = [];
for (const [link, path] of [['About', '/about'], ['Posts', '/posts'], ['Hello, Parcel', '/posts/hello'], ['File routing', '/posts/routing'], ['Home', '/']]) {
  await page.getByRole('link', {name: link, exact: true}).click();
  await page.waitForURL(url => url.pathname === path);
  await page.waitForLoadState('networkidle');
  steps.push({
    link,
    path: new URL(page.url()).pathname,
    h1: await page.locator('h1').textContent(),
    // The posts layout, which stays mounted between posts.
    aside: await page.locator('aside h2').count(),
    mains: await page.locator('main').count(),
  });
}
const notReloaded = await page.evaluate(() => window.__notReloaded === true);
// The page still works after navigating back.
const button = page.locator('button.counter');
await button.click();
steps.push({after: await button.textContent()});
// A missing post renders the error page.
const missing = await page.goto(process.argv[2] + '/posts/missing');
steps.push({missing: missing.status(), h1: await page.locator('h1').textContent()});
console.log(JSON.stringify({documents, scripts, data, notReloaded, steps, messages}, null, 2));
await browser.close();
