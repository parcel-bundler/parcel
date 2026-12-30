// These name globals, so they're replaced as if they weren't declared.
declare const process: {env: Record<string, string>};
declare function setup(): string;
declare let __MISSING__: string | undefined;

// A real class, whose `declare namespace` only adds types.
class Real {
  value = 'real';
}
declare namespace Real {
  type Value = string;
}

function shadowed(process: {env: Record<string, string>}) {
  return process.env.TEST_VAR;
}

(globalThis as any).setup = () => 'set up';

export default [
  process.env.TEST_VAR,
  setup(),
  typeof __MISSING__,
  new Real().value,
  shadowed({env: {TEST_VAR: 'shadowed'}}),
];

// Types the module does declare are still removed, though this doesn't say it exports one.
interface Local {}
export {Local};
