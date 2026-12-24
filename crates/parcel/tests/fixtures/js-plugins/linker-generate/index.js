import {pages} from 'virtual:pages';

export const load = {a: () => import('./pages/a.js'), b: () => import('./pages/b.js')};
output = pages.length;
