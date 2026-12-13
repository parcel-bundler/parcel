// With `parcel run`: when code only the server runs changes, such as a server function or a module
// only a loader's server function imports, Parcel tells the page with `parcelhmrreload`. Rather than
// reloading, the page keeps its state, and the router reruns its loaders, which reach the new code.
window.addEventListener('parcelhmrreload', event => {
  const router = (self as any).__TSR_ROUTER__;
  if (router) {
    event.preventDefault();
    router.invalidate();
  }
});
