export function tag(strings) {
  return sideEffect(strings[0]);
}
const unused = /*#__PURE__*/ tag`unused pure template in dependency`;
sideEffect('dep');
