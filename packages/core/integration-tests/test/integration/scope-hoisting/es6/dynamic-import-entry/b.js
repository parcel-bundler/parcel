export function load() {
  return import('./a').then(ns => ns.foo);
}
