// Usage: node mutation-test.mjs <origin>: submits the posts form action, enhanced and not.
import {launch} from './browser.mjs';
const {browser, page, messages} = await launch();
const documents = [];
const actions = [];
page.on('request', r => r.resourceType() === 'document' && documents.push(`${r.method()} ${new URL(r.url()).pathname}`));
page.on('response', r => r.url().includes('?/create') && actions.push(`${r.request().method()} ${r.request().resourceType()} ${r.status()}`));
await page.goto(process.argv[2] + '/posts');
await page.waitForLoadState('networkidle');
await page.evaluate(() => (window.__notReloaded = true));
const title = `Post ${Date.now()}`;
const results = {before: await page.locator('aside li').count()};

// A failed validation: `fail(400)` data.
await page.getByRole('button', {name: 'Add post'}).click();
await page.locator('.error').waitFor();
results.missing = await page.locator('.error').textContent();

// `use:enhance` submits with fetch, then reruns the page's loads.
await page.getByLabel('Title').fill(title);
await page.getByLabel('Body').fill('Written by the test.');
await page.getByRole('button', {name: 'Add post'}).click();
await page.locator('.created').waitFor();
await page.waitForFunction(count => document.querySelectorAll('aside li').length > count, results.before);
results.created = await page.locator('.created').textContent();
results.after = await page.locator('aside li').count();
results.inList = await page.getByRole('link', {name: title}).count();
results.notReloaded = await page.evaluate(() => window.__notReloaded === true);

// The new post's page.
await page.locator('.created a').click();
await page.waitForURL(url => url.pathname.startsWith('/posts/post-'));
results.postH1 = await page.locator('h1').textContent();

// Without JavaScript, the form posts the document.
const noJs = await browser.newContext({javaScriptEnabled: false});
const page2 = await noJs.newPage();
await page2.goto(process.argv[2] + '/posts');
await page2.getByLabel('Title').fill(`${title} (no JS)`);
await page2.getByRole('button', {name: 'Add post'}).click();
await page2.locator('.created').waitFor();
results.noJs = {created: await page2.locator('.created').textContent(), url: new URL(page2.url()).search};
console.log(JSON.stringify({results, documents, actions, messages}, null, 2));
await browser.close();
