import './route';
output = (async () => {
  const before = globalThis.events.slice();
  const right = await import('./right');
  const left = await import('./left');
  return [before, left.value, right.value, left.state === right.state, globalThis.events];
})();
