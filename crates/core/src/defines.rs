use std::{
  collections::BTreeMap,
  hash::{Hash, Hasher},
  sync::{Arc, LazyLock},
};

use xxhash_rust::xxh3::Xxh3;

/// What a target's code has replaced at build time, like the `define` options of esbuild, Oxc and
/// Vite: each global name or member path (`__DEV__`, `process.env.API_URL`,
/// `import.meta.env.API_URL`) maps to the JavaScript expression that replaces it, as source code:
/// `"true"`, `"\"1.2.3\""` or `"globalThis.config"`. Part of a target's identity, so targets with
/// different defines build their code separately.
///
/// Shared by reference: targets without any share one.
#[derive(Debug, Default)]
pub struct Defines {
  defines: BTreeMap<String, String>,
  /// A hash of `defines`, computed once: targets are hashed often.
  hash: u64,
}

static EMPTY: LazyLock<Arc<Defines>> = LazyLock::new(|| Arc::new(Defines::default()));

impl Defines {
  pub fn new(defines: impl IntoIterator<Item = (String, String)>) -> Arc<Defines> {
    let defines: BTreeMap<String, String> = defines.into_iter().collect();
    if defines.is_empty() {
      return Defines::empty();
    }
    let mut hasher = Xxh3::new();
    defines.hash(&mut hasher);
    Arc::new(Defines {
      hash: hasher.finish(),
      defines,
    })
  }

  /// None.
  pub fn empty() -> Arc<Defines> {
    EMPTY.clone()
  }

  /// The expressions, by name or member path.
  pub fn iter(&self) -> impl Iterator<Item = (&String, &String)> {
    self.defines.iter()
  }

  pub fn is_empty(&self) -> bool {
    self.defines.is_empty()
  }

  /// Hashes these into a stable hash, such as an asset's id: nothing when there are none, so that
  /// targets without defines keep the ids they had before targets could have them.
  pub(crate) fn stable_hash<H: Hasher>(&self, state: &mut H) {
    if !self.is_empty() {
      self.hash.hash(state);
    }
  }
}

impl PartialEq for Defines {
  fn eq(&self, other: &Self) -> bool {
    std::ptr::eq(self, other) || (self.hash == other.hash && self.defines == other.defines)
  }
}

impl Eq for Defines {}

impl Hash for Defines {
  fn hash<H: Hasher>(&self, state: &mut H) {
    self.hash.hash(state);
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn equal_defines_compare_and_hash_equal() {
    let a = Defines::new([("__DEV__".into(), "true".into())]);
    let b = Defines::new([("__DEV__".into(), "true".into())]);
    let c = Defines::new([("__DEV__".into(), "false".into())]);
    assert_eq!(a, b);
    assert_ne!(a, c);
    let hash = |d: &Defines| {
      let mut hasher = Xxh3::new();
      d.hash(&mut hasher);
      hasher.finish()
    };
    assert_eq!(hash(&a), hash(&b));
    assert!(Arc::ptr_eq(&Defines::new([]), &Defines::empty()));
  }
}
