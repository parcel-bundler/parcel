export function log(message) {
  sideEffect(message);
}
export function once(fn) {
  let value;
  return () => (value ??= fn());
}
