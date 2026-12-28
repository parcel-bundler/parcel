import {log} from './log';

// Runs with the module, so it's in the part every bundle needs.
log('route');
export const Route = Object({
  component: () => import('./route-component').then(m => m.component),
});
globalThis.ready = import('./ready').then(() => log('ready'));

function Component() {
  return ['component only', typeof Route.component];
}
export {Component as component};

const shared = () => import('./lazy-shared').then(m => m.value);

export async function left() {
  const both = await import('./lazy-both').then(m => m.a);
  return ['left only', await shared(), (await import('./lazy-left')).value, both];
}

export async function right() {
  const {value} = await import('./lazy-right');
  const both = await import('./lazy-both').then(m => m.b);
  return ['right only', await shared(), value, both];
}

// Never called, so nothing needs what it loads.
const dead = () => import('./lazy-unused').then(m => m.value);

export const unused = () => import('./lazy-unused').then(m => m.value);
