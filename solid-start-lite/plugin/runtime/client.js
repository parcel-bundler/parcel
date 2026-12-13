// `framework:client`: the browser's side of the framework.
import {hydrate as solidHydrate} from '@solidjs/web';
import {revalidate} from '@solidjs/router';
import {pageRoutes} from 'framework:routes';
import {assets} from 'framework:client-manifest';

// Each lazy route's import(), by the script the asset manifest gives for it.
const imports = new Map();
function collect(routes) {
  for (const route of routes) {
    const component = route.$component;
    const script = component && assets[component.src]?.js[0];
    if (script) {
      imports.set(script, component.import);
    }
    if (route.children) {
      collect(route.children);
    }
  }
}
collect(pageRoutes);

/**
 * Hydrates the page the server rendered. Solid hydrates the lazy routes on it with the modules it
 * preloads, by a native import() of the scripts the server's asset manifest maps them to. Parcel's
 * scripts don't export their modules, so this preloads them through the routes' own import()
 * first, under the same hydration keys, which Solid then uses rather than importing them.
 */
export async function hydrate(code, element) {
  if (module.hot) {
    // Code only the server runs changed, such as a server function. Rather than reloading, the
    // page keeps its state, and the router refetches its queries, which reach the new code.
    window.addEventListener('parcelhmrreload', event => {
      event.preventDefault();
      revalidate();
    });
  }

  const hy = globalThis._$HY;
  const mapping = hy?.r._assets;
  if (mapping) {
    hy.modules ||= {};
    await Promise.all(
      Object.entries(mapping).map(async ([key, script]) => {
        const load = imports.get(script);
        if (load && !hy.modules[key]) {
          hy.modules[key] = await load();
        }
      }),
    );
  }
  return solidHydrate(code, element);
}
