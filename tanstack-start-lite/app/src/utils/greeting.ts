import {createServerFn} from '@tanstack/react-start';
import {serverGreeting} from '../server/db';

// A GET server function: the loader calls it directly on the server, and over HTTP in browsers.
export const getGreeting = createServerFn({method: 'GET'}).handler(async () => {
  return serverGreeting();
});
