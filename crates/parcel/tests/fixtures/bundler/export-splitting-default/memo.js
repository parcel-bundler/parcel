globalThis.log ??= [];
export function memo(component) {
  return {component};
}
export function effect(component) {
  globalThis.log.push('effect');
  return {component};
}
