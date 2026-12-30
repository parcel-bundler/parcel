export function server() { return 'server value'; }
export function lazy() { return ['lazy value', import('./data')]; }
export function view() { return 'client value'; }
