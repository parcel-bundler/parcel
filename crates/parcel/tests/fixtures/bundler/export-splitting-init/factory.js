globalThis.events.push('factory');
export function record(value) {
  globalThis.events.push(value);
  return {value};
}
