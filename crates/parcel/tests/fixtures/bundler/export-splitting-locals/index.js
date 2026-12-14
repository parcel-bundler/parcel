import {state, even} from './values';

output = (async () => {
  const page = await import('./page');
  return [state === page.state, even === page.even, page.value, state.calls];
})();
