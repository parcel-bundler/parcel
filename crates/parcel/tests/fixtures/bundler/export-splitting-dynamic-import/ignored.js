// What this loads has effects, so it still loads though nothing uses it. This module stays whole.
export const load = () => import('./ready').then(m => 'ignored result');
export const other = () => 'other';
