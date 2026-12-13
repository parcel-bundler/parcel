// `framework:hmr`: hot reloading in browsers, which route modules use in development. Adapted from
// React Router's Vite plugin (`refresh-utils.mjs`), for Parcel's `module.hot`.
//
// Route modules export functions other than components (`meta`, `clientLoader`), so React Refresh
// alone would reload the page when one changes. Each route module accepts its own updates, and
// hands its new exports here: the router's routes are rebuilt with them, the route's data is
// revalidated, and React Refresh updates its components in place, keeping their state.
import Refresh from '@parcel/parcel3/src/react-refresh-runtime.js';

/** The pending updates, by route id. */
const updates = new Map();
let timeout;

/**
 * Updates the routes whose module had `previous` as its exports to `next`. `info` says which
 * exports the module has, including the ones only the server gets, which `next` doesn't have.
 */
export function updateRouteModule(previous, next, info) {
  const routeModules = window.__reactRouterRouteModules;
  const manifest = window.__reactRouterManifest;
  if (!previous || !routeModules || !manifest) {
    return;
  }
  // The routes this module is for: those whose loaded module has its exports. A route module's
  // exports are the same functions whichever way it was loaded.
  for (const [id, module] of Object.entries(routeModules)) {
    if (module && Object.keys(previous).some(key => previous[key] != null && module[key] === previous[key])) {
      updates.set(id, {next, info});
    }
  }
  clearTimeout(timeout);
  timeout = setTimeout(applyUpdates, 16);
}

async function applyUpdates() {
  const router = window.__reactRouterDataRouter;
  const routeModules = window.__reactRouterRouteModules;
  const manifest = window.__reactRouterManifest;
  const needsRevalidation = new Set();
  for (const [id, {next, info}] of updates) {
    const current = routeModules[id];
    manifest.routes[id] = {...manifest.routes[id], ...info};
    routeModules[id] = {
      ...next,
      // React Refresh updates components in place: the ones the router already has keep their
      // state when it re-renders them.
      default: next.default ? (current?.default ?? next.default) : next.default,
      ErrorBoundary: next.ErrorBoundary
        ? (current?.ErrorBoundary ?? next.ErrorBoundary)
        : next.ErrorBoundary,
      HydrateFallback: next.HydrateFallback
        ? (current?.HydrateFallback ?? next.HydrateFallback)
        : next.HydrateFallback,
    };
    if (info.hasLoader || info.hasClientLoader || info.hasClientMiddleware) {
      needsRevalidation.add(id);
    }
  }
  updates.clear();
  // React Refresh first: it maps the components' new versions to their old ones, so the routes
  // rebuilt below, which render the new versions directly (the root's `Layout`), update the
  // components on the page rather than remounting them. React Router's Vite plugin refreshes
  // last, which loses the page's state when the root's `Layout` changes.
  Refresh.performReactRefresh();
  const routes = router.createRoutesForHMR(
    needsRevalidation,
    manifest.routes,
    routeModules,
    null,
    window.__reactRouterContext.ssr,
    window.__reactRouterContext.isSpaMode,
  );
  router._internalSetRoutes(routes);
  await revalidate();
}

/** Reloads the page's data from the server, as React Router's HMR does. */
async function revalidate() {
  const router = window.__reactRouterDataRouter;
  if (!router) return;
  try {
    window.__reactRouterHdrActive = true;
    await router.revalidate();
  } finally {
    window.__reactRouterHdrActive = false;
  }
}

if (typeof window !== 'undefined' && !window.__reactRouterLiteHmr) {
  window.__reactRouterLiteHmr = true;
  // Code only the server runs changed, such as a loader, or a module only loaders import. Rather
  // than reloading, the page keeps its state, and the router reloads its data, from the new code.
  window.addEventListener('parcelhmrreload', event => {
    if (window.__reactRouterDataRouter) {
      event.preventDefault();
      revalidate();
    }
  });
}
