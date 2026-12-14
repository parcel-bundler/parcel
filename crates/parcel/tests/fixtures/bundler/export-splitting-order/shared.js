globalThis.events = ['shared'];
const state = {count: 1};
function read() { return state.count; }
const snapshot = /*#__PURE__*/ read();
state.count++;
export function first() { return 'both'; }
export function second() { return snapshot; }
