export function add(a, b) {
  return 'add ' + (a + b);
}

export function sub(a, b) {
  return 'sub ' + (a - b);
}

globalThis.loads = (globalThis.loads ?? 0) + 1;
