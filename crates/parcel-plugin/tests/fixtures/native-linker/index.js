import {add} from './math.server.js';
import {pages} from 'virtual:pages';

output = import('./pages/about.js').then(page => ({
  sum: add.call(2, 3),
  name: add.name,
  hasId: typeof add.id === 'string' && add.id.length > 0,
  url: page.url.startsWith('/') && page.url.endsWith('.js'),
  preload: page.preload === `<link rel="modulepreload" href="${page.url}">`,
  pages: pages.length === 1 && pages[0] === page.url,
}));
