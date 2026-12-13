// Usage: node mutation-test.mjs <origin>: submits the todos route's action forms, which revalidate
// its loader, then checks a second page sees the server's state.
import {open} from './browser.mjs';
const {browser, page, messages} = await open();
const requests = [];
page.on('response', r => {
  const url = new URL(r.url());
  if (url.pathname.endsWith('.data')) requests.push(`${r.request().method()} ${url.pathname}${url.search} ${r.status()}`);
});
await page.goto(process.argv[2] + '/todos');
await page.waitForLoadState('networkidle');
await page.evaluate(() => (window.__notReloaded = true));
const items = () => page.locator('#todos li').allTextContents();
const before = await items();
const title = `Todo ${Date.now()}`;
await page.getByLabel('New todo').fill(title);
await page.locator('#add').click();
await page.waitForFunction(t => document.querySelector('#todos').textContent.includes(t), title);
const afterAdd = await items();
// Toggling the new todo.
await page.locator('#todos li', {hasText: title}).getByRole('button').click();
await page.waitForFunction(t => [...document.querySelectorAll('#todos li')].some(li => li.textContent.includes(t) && li.textContent.includes('✓')), title);
// An empty title is the action's validation error.
await page.getByLabel('New todo').fill('');
await page.locator('#add').click();
await page.waitForSelector('#error');
const error = await page.locator('#error').textContent();
const notReloaded = await page.evaluate(() => window.__notReloaded === true);
const page2 = await browser.newPage();
await page2.goto(process.argv[2] + '/todos');
const otherPage = await page2.locator('#todos li', {hasText: title}).textContent();
console.log(JSON.stringify({before, afterAdd, error, notReloaded, otherPage, requests, messages}, null, 2));
await browser.close();
