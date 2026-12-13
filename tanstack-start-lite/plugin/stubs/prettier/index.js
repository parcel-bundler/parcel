// TanStack's route generator imports Prettier, to format the route tree and the route files it
// scaffolds. Prettier needs Node's `v8` module, which Parcel's QuickJS runtime doesn't have, and
// it's several megabytes of JavaScript to parse in each thread's runtime, so the plugin's
// package.json overrides it with this, which leaves code as it is.
export async function format(source) {
  return source;
}
