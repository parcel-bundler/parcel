import client from './client.js' with {type: 'assets', env: 'browser'};
output = client.scripts.map(script => script.url);
