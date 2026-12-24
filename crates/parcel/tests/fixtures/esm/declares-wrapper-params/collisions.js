import value from './names.js';

const module1 = 1;
const module = 2;
const require = 3;

function nested() {
  function module() {}
  return module.name;
}

export default {value, module1, module, require, nested: nested()};
