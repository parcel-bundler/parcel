// Called through the namespace, `foo` gets the exports object as `this`.
export function foo() {
  return this.bar();
}
export function bar() {
  return 'bar';
}
export const unused = 'unused-sentinel';
