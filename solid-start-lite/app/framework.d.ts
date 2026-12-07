// Types for the modules solid-start-lite's plugin generates.
declare module 'framework:routes' {
  import type {FileRouteEntry} from '@solidjs/router/fs';

  /** Every file in `routes/`, for `fileRoutes()` from `@solidjs/router/fs`. */
  export const pageRoutes: FileRouteEntry[];
}

// The browser's scripts and stylesheets for each route in `framework:routes`, by its `src`: what
// Solid's server rendering takes as its asset manifest.
declare module 'framework:client-manifest' {
  export const assets: Record<string, {js: string[]; css: string[]} | undefined>;
}

// Registers every server function in the app (`"use server"`). Import it in the server entry.
declare module 'framework:server-functions' {}

// The app's browser entry (`entry-client.tsx`), or the framework's default, as the server imports it
// `with {env: 'browser'}`: the URLs that load it in a page.
declare module 'framework:entry-client' {
  /** The entry's script, to load as a module. */
  export const scripts: string[];
  /** The other scripts it loads, to preload. */
  export const preloads: string[];
  /** Its stylesheets, in cascade order. */
  export const styles: string[];
}

// The framework's browser runtime. Import `hydrate` in the browser entry, rather than Solid's.
declare module 'framework:client' {
  import type {JSX} from 'solid-js';

  /** Solid's `hydrate`, once the lazy routes on the page are loaded. */
  export function hydrate(code: () => JSX.Element, element: Element): Promise<() => void>;
}

declare module 'framework:app' {
  import type {JSX} from 'solid-js';
  export default function (props: { url?: string }): JSX.Element;
}
