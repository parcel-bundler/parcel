// ES modules don't have CommonJS's `module`, `exports` or `require`, so they may declare them.
const module = {id: 'mine'};
function require(n) {
  return n + 1;
}
class exports {
  static value = 1;
}

export default module.id + require(1) + exports.value;
