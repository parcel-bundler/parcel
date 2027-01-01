/*#__NO_SIDE_EFFECTS__*/
function html(strings) {
  globalThis.sideEffect(strings[0]);
  return strings[0];
}

const annotatedFunction = html`unused template`;
const annotatedTemplate = /*#__PURE__*/ globalThis.sideEffect`unused pure template`;
const annotatedCall = /*@__PURE__*/ globalThis.sideEffect('unused pure call');
const annotatedNew = /*#__PURE__*/ new Set(['unused pure new']);
const unannotated = globalThis.sideEffect('unannotated');
export const value = html`used`;
