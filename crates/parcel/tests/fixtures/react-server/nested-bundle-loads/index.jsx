import {load} from './server.js' with {env: 'bun'};
load().then(value => {
  output = value;
});
