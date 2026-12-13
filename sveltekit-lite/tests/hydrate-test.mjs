// Usage: node hydrate-test.mjs <url>: checks the server-rendered counter hydrates in place.
import {launch} from './browser.mjs';
const {browser, page, messages} = await launch();
// Marks the server-rendered button as soon as it's parsed, before any script runs, to check
// hydration adopts it rather than replacing it.
await page.addInitScript(() => {
  new MutationObserver((_, observer) => {
    const button = document.querySelector('button.counter');
    if (button) {
      button.dataset.fromServer = 'yes';
      observer.disconnect();
    }
  }).observe(document, {childList: true, subtree: true});
});
const styles = [];
page.on('response', r => r.request().resourceType() === 'stylesheet' && styles.push(`${new URL(r.url()).pathname} ${r.status()}`));
await page.goto(process.argv[2]);
const button = page.locator('button.counter');
const before = await button.textContent();
await page.waitForLoadState('networkidle');
await button.click();
await button.click();
const after = await button.textContent();
const adopted = await button.getAttribute('data-from-server');
const mains = await page.locator('main').count();
// The component's scoped style applies.
const borderColor = await button.evaluate(b => getComputedStyle(b).borderTopColor);
console.log(JSON.stringify({before, after, adopted, mains, borderColor, styles, h1: await page.locator('h1').textContent(), messages}, null, 2));
await browser.close();
