export const state = {calls: 0, name: 'shared state'};
export function even(n) { return n === 0 || odd(n - 1); }
function odd(n) { return n !== 0 && even(n - 1); }

export const label = 'lazy label';
export function compute() {
  state.calls++;
  return {state, even, value: even(4) ? label : 'incorrect'};
}
