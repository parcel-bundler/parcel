import {first, second} from './shared';
import './after';

output = (async () => {
  const before = globalThis.events.slice();
  const page = await import('./page');
  return [before, first(), second(), page.value];
})();
