import {log, once} from './utils.js';
export const name = 'effects';
function effect(value) {
  sideEffect(value);
  return () => value;
}
// The annotation is only for the call, not its arguments.
export const argument = /* @__PURE__ */ once(effect('argument'));
export const unannotated = once(effect('unannotated'));
export const nested = [/* @__PURE__ */ once(log('nested'))];
