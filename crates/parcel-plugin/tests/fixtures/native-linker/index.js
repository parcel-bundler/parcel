import {add} from './math.server.js';
import {sum, half} from './barrel.js';
import {pages} from 'virtual:pages';

output = import('./pages/about.js').then(page => ({
  sum: add.call(2, 3),
  // The linker replaces symbols of server modules, wherever they're imported from.
  reexported: sum.call(2, 3) === 5 && sum.name === 'add' && sum.id === add.id && half(4) === 2,
  name: add.name,
  hasId: typeof add.id === 'string' && add.id.length > 0,
  url: page.url.startsWith('/') && page.url.endsWith('.js'),
  preload: page.preload === `<link rel="modulepreload" href="${page.url}">`,
  pages: pages.length === 1 && pages[0] === page.url,
}));
