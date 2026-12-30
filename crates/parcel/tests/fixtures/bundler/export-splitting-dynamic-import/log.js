globalThis.log ??= [];
export function log(value) {
  globalThis.log.push(value);
  return value;
}
