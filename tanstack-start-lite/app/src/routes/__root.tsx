import {HeadContent, Link, Outlet, Scripts, createRootRoute} from '@tanstack/react-router';
import type {ReactNode} from 'react';
import '../styles.css';

export const Route = createRootRoute({
  head: () => ({
    meta: [
      {charSet: 'utf-8'},
      {name: 'viewport', content: 'width=device-width, initial-scale=1'},
      {title: 'tanstack-start-lite'},
    ],
    // No favicon, rather than a request for one that 404s.
    links: [{rel: 'icon', href: 'data:,'}],
  }),
  shellComponent: RootDocument,
  notFoundComponent: () => <p>Not found</p>,
});

function RootDocument({children}: {children: ReactNode}) {
  return (
    <html lang="en">
      <head>
        <HeadContent />
      </head>
      <body>
        <nav>
          <Link to="/" activeOptions={{exact: true}}>Home</Link>
          <Link to="/posts">Posts</Link>
          <Link to="/todos">Todos</Link>
        </nav>
        <main>{children}</main>
        <Scripts />
      </body>
    </html>
  );
}
