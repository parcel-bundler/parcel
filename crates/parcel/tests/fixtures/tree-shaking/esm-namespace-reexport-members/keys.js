import {ns} from './lib/index.js';

// Uses the whole namespace, so all of its exports are kept.
export function keys() {
  return Object.keys(ns).sort().join(',');
}
