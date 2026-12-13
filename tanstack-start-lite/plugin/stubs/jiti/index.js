// TanStack's route generator imports jiti, only to load a virtual route config written in
// TypeScript, which this framework doesn't support. jiti needs Node's `v8` module, which Parcel's
// QuickJS runtime doesn't have, so the plugin's package.json overrides it with this.
export function createJiti() {
  throw new Error('Virtual route configs are not supported');
}
