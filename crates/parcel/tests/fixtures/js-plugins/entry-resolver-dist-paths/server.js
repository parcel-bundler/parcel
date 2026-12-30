import {existsSync, readFileSync} from 'fs';
import {fileURLToPath} from 'url';
import client from './client.js' with {type: 'url', env: 'browser'};

// An imported URL is for browsers, and `new URL` refers to the file itself.
const data = new URL('./data.txt', import.meta.url);

output =
  client.startsWith('/client') &&
  existsSync(__dirname + '/dist/public' + client) &&
  readFileSync(fileURLToPath(data), 'utf8').trim() === 'data';
