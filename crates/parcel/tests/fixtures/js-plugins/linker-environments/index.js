// The browser code isn't loaded here: it would throw, since Node has no document.
import * as client from './client.js' with {env: 'browser'};

output = client.scripts.length === 1 && client.scripts[0].endsWith('.js');
