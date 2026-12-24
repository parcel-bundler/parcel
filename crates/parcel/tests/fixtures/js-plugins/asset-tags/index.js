import a from './routes/a.route.js';
import b from './routes/b.route.js';
import config from 'virtual:config';
import manifest from 'virtual:manifest';

output = {a, b, config, ...manifest};
