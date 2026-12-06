// The app: Solid Router over the file routes, with the layout every page shares.
import {createRouter} from '@solidjs/router';
import {fileRoutes} from '@solidjs/router/fs';
import {pageRoutes} from 'framework:routes';
import Nav from './components/nav';

export const Router = createRouter({routes: fileRoutes(pageRoutes)});

/** `url` is the page to render on the server; in browsers, the router follows the location. */
export default function App(props: {url?: string}) {
  return (
    <Router url={props.url}>
      {page => (
        <>
          <Nav />
          {page.children}
        </>
      )}
    </Router>
  );
}
