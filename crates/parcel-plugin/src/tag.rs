//! Tags: markers a plugin puts on an asset for plugins to find it by later.

use crate::api::host;

/// A marker for assets. A transformer tags an asset with
/// [`Asset::add_tag`](crate::Asset::add_tag), and a linker finds the assets that have it with
/// [`BundleGraph::assets_tagged`](crate::BundleGraph::assets_tagged), or checks one with
/// [`AssetRef::has_tag`](crate::AssetRef::has_tag). A resolver tags the module it generates with
/// [`ResolveResult::with_tag`](crate::ResolveResult::with_tag).
///
/// A tag is an id hashed from the name of the package of the plugin that sets it and the tag's
/// name, so two plugins' tags never collide, whatever they're named. Declare one for your own
/// plugin with [`tag!`](crate::tag!), and name another plugin's with [`Tag::of`]:
///
/// ```rust,ignore
/// use parcel_plugin::{Tag, tag};
///
/// /// Modules that register server functions.
/// static SERVER_FUNCTIONS: Tag = tag!("server-functions");
/// /// Modules another plugin found routes in.
/// static ROUTE: Tag = Tag::of("some-router-plugin", "route");
/// ```
///
/// To keep data on an asset for your own packager, use [`AssetContent`](crate::AssetContent)
/// instead.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Tag([u8; 16]);

impl Tag {
  /// The tag `name` of the package `owner`: a Rust plugin's crate name, or a JS plugin's package
  /// name.
  pub const fn of(owner: &str, name: &str) -> Self {
    let digest = sha2_const_stable::Sha256::new()
      .update(b"parcel.tag.v1\0")
      .update(owner.as_bytes())
      .update(b"\0")
      .update(name.as_bytes())
      .finalize();
    let mut id = [0u8; 16];
    let mut i = 0;
    while i < 16 {
      id[i] = digest[i];
      i += 1;
    }
    Tag(id)
  }

  /// The tag's id, as Parcel identifies it.
  pub const fn id(&self) -> [u8; 16] {
    self.0
  }
}

impl std::fmt::Debug for Tag {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("Tag(")?;
    for byte in self.0 {
      write!(f, "{byte:02x}")?;
    }
    f.write_str(")")
  }
}

/// Declares a [`Tag`] named `$name` in the namespace of the crate it is written in.
#[macro_export]
macro_rules! tag {
  ($name:expr) => {
    $crate::Tag::of(::core::env!("CARGO_PKG_NAME"), $name)
  };
}

pub(crate) fn has(raw: u64, tag: &Tag) -> bool {
  unsafe { host!(asset_has_tag)(raw, &tag.0) }
}

pub(crate) fn add(raw: u64, tag: &Tag) {
  unsafe { host!(asset_add_tag)(raw, &tag.0) }
}

pub(crate) fn remove(raw: u64, tag: &Tag) {
  unsafe { host!(asset_remove_tag)(raw, &tag.0) }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::ResolveResult;

  /// Parcel computes ids for JS plugins' tags, so its derivation must match this one.
  #[test]
  fn ids_match_parcels() {
    static ROUTES: Tag = crate::tag!("routes");
    assert_eq!(
      ROUTES.id(),
      parcel_core::AssetTag::new("parcel-plugin", "routes").0
    );
    assert_ne!(Tag::of("a", "bc"), Tag::of("ab", "c"));
  }

  #[test]
  fn with_tag_adds_each_once() {
    let (a, b) = (Tag::of("p", "a"), Tag::of("p", "b"));
    let result = ResolveResult::file("/routes.js")
      .with_tag(a)
      .with_tag(b)
      .with_tag(a);
    let ResolveResult::Resolved { tags, .. } = result else {
      unreachable!()
    };
    assert_eq!(tags, [a, b]);

    // Only a file has tags.
    assert_eq!(ResolveResult::External.with_tag(a), ResolveResult::External);
  }
}
