import * as core from './core/index.js';

// `this` is the schema the method is called on, not the exports object. It happens to share a
// name with an export, which must not stop the dependencies from being tree shaken.
export const Schema = core.make({
  check() {
    return this.check === Schema.check ? 'checked' : 'wrong';
  },
});
export function check() {
  return 'unused-check';
}
