import {log} from './utils.js';
output = import('./async.js').then(({name}) => {
  log(name);
  return name;
});
