// Usage: node hydrate-test.mjs <origin>: checks the home page hydrates the server's HTML.
import {open} from './browser.mjs';
const {browser, page, messages} = await open();
// Marks the server-rendered button as soon as it's parsed, before any script runs, to check
// hydration adopts it rather than replacing it.
await page.addInitScript(() => {
  new MutationObserver((_, observer) => {
    const button = document.querySelector('#counter');
    if (button) {
      // A property rather than an attribute, which React would report as a hydration mismatch.
      button.__fromServer = 'yes';
      observer.disconnect();
    }
  }).observe(document, {childList: true, subtree: true});
});
await page.goto(process.argv[2] + '/');
const button = page.locator('#counter');
const before = await button.textContent();
await page.waitForLoadState('networkidle');
await button.click();
await button.click();
const after = await button.textContent();
const adopted = await button.evaluate(b => b.__fromServer);
const mains = await page.locator('main').count();
console.log(JSON.stringify({before, after, adopted, mains, h1: await page.locator('h1').textContent(), messages}, null, 2));
await browser.close();
