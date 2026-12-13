// Launches Chrome with playwright-core, from the directory `PLAYWRIGHT_DIR` names.
const dir =
  process.env.PLAYWRIGHT_DIR ??
  new URL('../../../bridge-cse_01JgqYLtrH2nYGf3yU9EtA3r/target/ext/pw', import.meta.url).pathname;
const {chromium} = await import(`${dir}/node_modules/playwright-core/index.mjs`);
const executablePath = `${process.env.HOME}/Library/Caches/ms-playwright/chromium-1255/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing`;

export async function launch() {
  const browser = await chromium.launch({executablePath});
  const page = await browser.newPage();
  const messages = [];
  page.on('console', m => messages.push(`${m.type()}: ${m.text()}`));
  page.on('pageerror', e => messages.push(`pageerror: ${e.message}`));
  return {browser, page, messages};
}
