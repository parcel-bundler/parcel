import {load} from './server.js' with {env: 'react-server'};
load().then(value => {
  output = value;
});
