import {Route} from './route';
output = (async () => {
  const component = await Route.component();
  const left = await (await import('./left')).default();
  const right = await (await import('./right')).default();
  await globalThis.ready;
  return [component(), left, right, globalThis.log];
})();
