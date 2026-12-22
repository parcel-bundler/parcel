const util = require('./read.cjs');
module.exports = [
  util.start(),
  util.label,
  Object.hasOwn(util, 'debug'),
  Object.hasOwn(util, 'hook'),
];
