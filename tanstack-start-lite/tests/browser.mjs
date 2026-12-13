// Shared by the tests: launches Chrome with playwright-core. Set PLAYWRIGHT_CORE to the
// playwright-core package and CHROME to the browser to use other copies.
import {createRequire} from 'node:module';

const playwrightCore =
  process.env.PLAYWRIGHT_CORE ??
  '/Users/devongovett/dev/parcel/.claude/worktrees/bridge-cse_01JgqYLtrH2nYGf3yU9EtA3r/target/ext/pw/node_modules/playwright-core';
const executablePath =
  process.env.CHROME ??
  `${process.env.HOME}/Library/Caches/ms-playwright/chromium-1255/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing`;

const {chromium} = createRequire(import.meta.url)(playwrightCore);

/** A new page, with the console messages and errors it logs collected in `messages`. */
export async function open() {
  const browser = await chromium.launch({executablePath});
  const page = await browser.newPage();
  const messages = [];
  page.on('console', m => messages.push(`${m.type()}: ${m.text()}`));
  page.on('pageerror', e => messages.push(`pageerror: ${e.message}`));
  page.on('response', r => {
    if (r.status() >= 400) {
      messages.push(`error: ${r.status()} ${r.url()}`);
    }
  });
  return {browser, page, messages};
}

/** Fails the test with `message` unless `condition` holds. */
export function check(results, name, condition, details) {
  results.push({name, ok: !!condition, ...(details === undefined ? {} : {details})});
}

/** Prints the results, and exits with a failure if any check failed. */
export function report(results, messages) {
  for (const {name, ok, details} of results) {
    console.log(`${ok ? 'ok  ' : 'FAIL'} ${name}${details === undefined ? '' : ` ${JSON.stringify(details)}`}`);
  }
  const errors = messages.filter(m => m.startsWith('error') || m.startsWith('pageerror'));
  if (errors.length > 0) {
    console.log('FAIL browser errors:\n  ' + errors.join('\n  '));
    process.exitCode = 1;
  }
  if (results.some(result => !result.ok)) {
    process.exitCode = 1;
  }
}
