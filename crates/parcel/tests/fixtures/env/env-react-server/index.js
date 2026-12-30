module.exports = function () {
  return [process.env.NODE_ENV, process.env.B_1, import.meta.env.B_1, require('foo')];
};
