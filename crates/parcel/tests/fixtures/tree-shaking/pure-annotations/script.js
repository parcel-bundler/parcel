(function () {
  /*#__NO_SIDE_EFFECTS__*/
  function html(strings) {
    sideEffect(strings[0]);
    return strings[0];
  }

  const annotatedFunction = html`unused template`;
  const annotatedTemplate = /*#__PURE__*/ sideEffect`unused pure template`;
  const annotatedCall = /*@__PURE__*/ sideEffect('unused pure call');
  const annotatedNew = /*#__PURE__*/ new Set(['unused pure new']);
  const unannotated = sideEffect('unannotated');
  output = html`used`;
})();
