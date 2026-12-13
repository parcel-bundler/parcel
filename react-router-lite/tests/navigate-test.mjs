// Usage: node navigate-test.mjs <origin>: loads /, then follows links without reloading, through
// the nested posts layout, its dynamic `:postId` child, and the pathless dashboard layout.
import {open} from './browser.mjs';
const {browser, page, messages} = await open();
const documents = [];
const data = [];
page.on('request', r => {
  const url = new URL(r.url());
  if (r.resourceType() === 'document') documents.push(url.pathname);
  if (url.pathname.endsWith('.data') || url.pathname === '/__manifest') data.push(url.pathname);
});
await page.goto(process.argv[2] + '/');
await page.waitForLoadState('networkidle');
await page.evaluate(() => (window.__notReloaded = true));
const steps = [];
for (const [link, path, selector] of [
  ['About', '/about', 'h1'],
  ['Posts', '/posts', '#pick'],
  ['Hello, Parcel', '/posts/hello', '#post-title'],
  ['Loaders', '/posts/loaders', '#post-title'],
  ['Todos', '/todos', '.layout-label'],
  ['Home', '/', 'h1'],
]) {
  await page.getByRole('link', {name: link, exact: true}).click();
  await page.waitForURL(url => url.pathname === path);
  await page.waitForLoadState('networkidle');
  steps.push({link, path: new URL(page.url()).pathname, text: await page.locator(selector).textContent(), title: await page.title()});
}
const button = page.locator('#counter');
await button.click();
steps.push({after: await button.textContent(), notReloaded: await page.evaluate(() => window.__notReloaded === true)});
// A missing post renders the route's error boundary, with a 404 from the server.
const missing = await fetch(process.argv[2] + '/posts/nope');
await page.goto(process.argv[2] + '/posts/nope');
steps.push({missing: missing.status, error: await page.locator('#post-error').textContent()});
console.log(JSON.stringify({documents, data, steps, messages}, null, 2));
await browser.close();
