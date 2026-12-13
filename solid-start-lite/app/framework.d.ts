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
// `with {type: 'assets', env: 'browser'}`: the files that load it in a page.
declare module 'framework:entry-client' {
  const assets: {
    /** The entry's script. */
    scripts: {url: string; type?: 'module'}[];
    /** The other files it loads, to preload. */
    preloads: {url: string; as: 'script' | 'image' | 'font'; type?: 'module'}[];
    /** Its stylesheets, in cascade order. */
    styles: {url: string}[];
  };
  export default assets;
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

// The app's request handler: its `server.tsx`, or the framework's default. Each platform's server
// entry serves the browser's files, and passes it every other request.
declare module 'framework:server' {
  export default function handle(request: Request): Promise<Response>;
}
