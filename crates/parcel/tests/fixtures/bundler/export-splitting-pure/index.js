import {View} from './route';
output = (async () => {
  const view = new View().render();
  const page = await import('./page');
  return [view, await page.invoke(), globalThis.log];
})();
