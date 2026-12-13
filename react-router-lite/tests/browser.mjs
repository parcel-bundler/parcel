// The browser the tests drive: playwright-core and Chrome for Testing, from `PLAYWRIGHT_DIR`, which
// has playwright-core in its node_modules.
import {pathToFileURL} from 'node:url';
import {join} from 'node:path';

const dir = process.env.PLAYWRIGHT_DIR;
if (!dir) throw new Error('Set PLAYWRIGHT_DIR to a directory with playwright-core in its node_modules.');
const {chromium} = await import(pathToFileURL(join(dir, 'node_modules/playwright-core/index.mjs')).href);
const executablePath =
  process.env.CHROME_PATH ??
  `${process.env.HOME}/Library/Caches/ms-playwright/chromium-1255/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing`;

/** A new page, with the console messages and page errors it logs. */
export async function open() {
  const browser = await chromium.launch({executablePath});
  const page = await browser.newPage();
  const messages = [];
  page.on('console', m => messages.push(`${m.type()}: ${m.text()}`));
  page.on('pageerror', e => messages.push(`pageerror: ${e.message}`));
  return {browser, page, messages};
}
