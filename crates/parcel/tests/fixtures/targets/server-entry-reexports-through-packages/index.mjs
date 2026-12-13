// Only a re-export: what the entry exports is used by code outside the build, so what `a.js` needs
// for it is too, even from a package without side effects.
export {format as default} from './a.js';
