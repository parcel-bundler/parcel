import {page} from './registry.js';

export const load = [() => import('./page.js'), () => import('./other.js')];
output = page.value;
