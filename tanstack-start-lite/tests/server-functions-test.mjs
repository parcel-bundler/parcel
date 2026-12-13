// Usage: node server-functions-test.mjs <url>: a form calls a POST server function, with its input
// validated on the server, then reruns the loaders to show the new data. Also checks the server
// function endpoint directly.
import {check, open, report} from './browser.mjs';

const url = process.argv[2] ?? 'http://localhost:3200/';
const {browser, page, messages} = await open();
const results = [];
try {
  await page.goto(new URL('/todos', url).href);
  await page.waitForLoadState('networkidle');
  const before = await page.locator('#todos li').count();
  const text = `Todo ${Date.now()}`;
  const posts = [];
  page.on('request', request => {
    if (request.method() === 'POST' && new URL(request.url()).pathname.startsWith('/_serverFn/')) {
      posts.push(request.url());
    }
  });
  await page.fill('#todo-text', text);
  await page.click('#add-todo');
  await page.waitForFunction(n => document.querySelectorAll('#todos li').length === n, before + 1);
  check(results, 'the mutation added the todo', (await page.locator('#todos li').last().textContent()) === text);
  check(results, 'it was a POST to a server function', posts.length === 1, [...posts]);
  check(results, 'the form was reset', (await page.inputValue('#todo-text')) === '');

  await page.reload();
  check(results, 'the todo is on the server after a reload', (await page.locator('#todos li').last().textContent()) === text);

  // The zod validator runs on the server: an empty todo is rejected, and not added.
  const count = await page.locator('#todos li').count();
  await page.fill('#todo-text', '');
  // TanStack Start sends the validation error as the function's (serialized) result, and the
  // call rethrows it in the browser: the form doesn't catch it, so it's a page error.
  const error = page.waitForEvent('pageerror');
  await page.click('#add-todo');
  const message = (await error).message;
  check(results, 'the server rejected invalid input', message.includes('too_small'), message.slice(0, 80));
  await page.reload();
  check(results, 'and added nothing', (await page.locator('#todos li').count()) === count);
} finally {
  // The rejected todo's error is expected.
  report(results, messages.filter(m => !m.includes('too_small')));
  await browser.close();
}
