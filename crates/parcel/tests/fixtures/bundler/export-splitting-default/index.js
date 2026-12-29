output = (async () => {
  const load = await import('./load');
  const page = await import('./page');
  return [load.default, page.default, globalThis.log];
})();
