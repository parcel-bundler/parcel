export function create(fn) {
  return () => fn();
}
export function wrap(value) {
  return 'unused import' + value;
}
