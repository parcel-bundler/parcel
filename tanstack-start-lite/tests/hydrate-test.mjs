// Usage: node hydrate-test.mjs <url>: the home page hydrates the server's HTML rather than
// replacing it, with the loader data the server rendered.
import {check, open, report} from './browser.mjs';

const url = process.argv[2] ?? 'http://localhost:3200/';
const {browser, page, messages} = await open();
const results = [];
// Marks the server-rendered button as soon as it's parsed, before any script runs, to check
// hydration adopts it rather than replacing it.
await page.addInitScript(() => {
  new MutationObserver((_, observer) => {
    const button = document.querySelector('#counter');
    if (button) {
      // An expando property, not an attribute, which React would report as a mismatch.
      button.__fromServer = true;
      observer.disconnect();
    }
  }).observe(document, {childList: true, subtree: true});
});
try {
  await page.goto(url);
  await page.waitForLoadState('networkidle');
  const button = page.locator('#counter');
  check(results, 'server rendered the loader data', (await page.locator('#greeting').textContent()).startsWith('Hello from the server'));
  await button.click();
  await button.click();
  check(results, 'hydrated: the button counts clicks', (await button.textContent()) === 'Clicked 2 times', await button.textContent());
  check(results, 'hydration adopted the server-rendered button', await button.evaluate(element => element.__fromServer === true));
  check(results, 'one copy of the page', (await page.locator('main').count()) === 1);
  const styles = await page.evaluate(() => getComputedStyle(document.body).fontFamily);
  check(results, 'the stylesheet applies', styles.includes('system-ui'), styles);
} finally {
  report(results, messages);
  await browser.close();
}
