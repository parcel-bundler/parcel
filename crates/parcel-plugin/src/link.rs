//! Linker plugins: modules generated once the bundle graph is complete.
//!
//! A linker's code refers to assets and bundles whose final ids and names Parcel only knows when it
//! packages the importer. Build it with [`LinkedCode`], which keeps those references as parts of
//! the code rather than text, and Parcel fills them in:
//!
//! ```rust,ignore
//! use std::fmt::Write;
//!
//! let mut code = LinkedCode::new();
//! write!(code, "exports.id = ")?;
//! code.asset_id(dependency.target).push_str(";\n");
//! code.push_str("exports.url = ").bundle_url(bundle).push_str(";\n");
//! ```

use std::fmt;

use crate::{AssetIndex, BundleIndex, ffi};

/// A dependency to link, and what it resolved to (see [`Plugin::link`](crate::Plugin::link)).
#[derive(Debug, Clone, Copy)]
pub struct LinkDependency {
  /// The asset whose dependency it is.
  pub importer: AssetIndex,
  /// The index of the dependency among the importer's.
  pub dependency_index: usize,
  /// The asset the dependency resolved to.
  pub target: AssetIndex,
  /// The bundle the dependency loads, when it resolved to an asset in another bundle.
  pub bundle: Option<BundleIndex>,
}

impl LinkDependency {
  pub(crate) fn from_raw(raw: &ffi::LinkDependency) -> Self {
    LinkDependency {
      importer: raw.importer,
      dependency_index: raw.dependency_index,
      target: raw.target,
      bundle: (raw.bundle != BundleIndex::MAX).then_some(raw.bundle),
    }
  }
}

/// A dependency a resolver resolved as linked, for [`Plugin::generate`](crate::Plugin::generate)
/// to generate a module for. It has no target.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct GenerateDependency {
  /// The asset whose dependency it is.
  pub importer: AssetIndex,
  /// The index of the dependency among the importer's.
  pub dependency_index: usize,
}

impl GenerateDependency {
  pub(crate) fn from_raw(raw: &ffi::GenerateDependency) -> Self {
    GenerateDependency {
      importer: raw.importer,
      dependency_index: raw.dependency_index,
    }
  }
}

/// A generated entry (see [`EntryOptions::generated`](crate::EntryOptions::generated)), for
/// [`Plugin::generate_entry`](crate::Plugin::generate_entry) to generate the output of.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct GenerateEntry {
  /// The entry's asset, whose content is the input its entry resolver gave it.
  pub asset: AssetIndex,
  /// The bundle the output is written as.
  pub bundle: BundleIndex,
}

impl GenerateEntry {
  pub(crate) fn from_raw(raw: &ffi::GenerateEntry) -> Self {
    GenerateEntry {
      asset: raw.asset,
      bundle: raw.bundle,
    }
  }
}

/// A module a linker generated.
#[derive(Debug, Clone)]
pub struct Linked {
  pub code: LinkedCode,
  /// The module's id in the output, which must be unique and stable between builds. `None` for
  /// one Parcel derives from the linker and what the module was generated for.
  pub id: Option<String>,
}

impl Linked {
  pub fn new(code: LinkedCode) -> Self {
    Linked { code, id: None }
  }

  pub fn with_id(mut self, id: impl Into<String>) -> Self {
    self.id = Some(id.into());
    self
  }
}

impl From<LinkedCode> for Linked {
  fn from(code: LinkedCode) -> Self {
    Linked::new(code)
  }
}

/// The code of a module a linker generates, in CommonJS form. Text is code, and the parts that
/// refer to assets and bundles are filled in by Parcel when it packages the module. It also
/// implements [`fmt::Write`], so `write!` appends formatted text.
#[derive(Debug, Clone, Default)]
pub struct LinkedCode {
  /// The parts so far, encoded for the ABI (see `LinkResult::code` in plugin.h).
  encoded: Vec<u8>,
  /// Text not encoded yet, so consecutive text becomes one part.
  text: String,
}

impl LinkedCode {
  pub fn new() -> Self {
    Self::default()
  }

  /// Appends code.
  pub fn push_str(&mut self, code: &str) -> &mut Self {
    self.text.push_str(code);
    self
  }

  /// Appends an expression for the asset's exports. Parcel makes sure the asset is loaded, and
  /// evaluated if it uses top-level await, before the module runs.
  pub fn require(&mut self, asset: AssetIndex) -> &mut Self {
    self.part(ffi::PARCEL_LINK_CODE_REQUIRE);
    self.encoded.extend_from_slice(&asset.to_le_bytes());
    self
  }

  /// Appends a string literal of the asset's id, which it keeps in the output, e.g. to load it by
  /// id later.
  pub fn asset_id(&mut self, asset: AssetIndex) -> &mut Self {
    self.part(ffi::PARCEL_LINK_CODE_ASSET_ID);
    self.encoded.extend_from_slice(&asset.to_le_bytes());
    self
  }

  /// Appends a string literal of the bundle's final name, relative to its target's dist directory.
  pub fn bundle_name(&mut self, bundle: BundleIndex) -> &mut Self {
    self.part(ffi::PARCEL_LINK_CODE_BUNDLE_NAME);
    self
      .encoded
      .extend_from_slice(&(bundle as u64).to_le_bytes());
    self
  }

  /// Appends a string literal of the bundle's final URL.
  pub fn bundle_url(&mut self, bundle: BundleIndex) -> &mut Self {
    self.part(ffi::PARCEL_LINK_CODE_BUNDLE_URL);
    self
      .encoded
      .extend_from_slice(&(bundle as u64).to_le_bytes());
    self
  }

  /// Appends an object literal mapping the stable keys of the bundles whose final names differ
  /// from them (i.e. content hashed ones) to their final names.
  pub fn import_map(&mut self, bundles: impl IntoIterator<Item = BundleIndex>) -> &mut Self {
    let bundles: Vec<BundleIndex> = bundles.into_iter().collect();
    self.part(ffi::PARCEL_LINK_CODE_IMPORT_MAP);
    self
      .encoded
      .extend_from_slice(&(bundles.len() as u32).to_le_bytes());
    for bundle in bundles {
      self
        .encoded
        .extend_from_slice(&(bundle as u64).to_le_bytes());
    }
    self
  }

  /// Appends a string literal of `code`, once the ids and names it refers to are filled in.
  pub fn quote(&mut self, code: &LinkedCode) -> &mut Self {
    self.part(ffi::PARCEL_LINK_CODE_QUOTE_START);
    self.extend(code);
    self.part(ffi::PARCEL_LINK_CODE_QUOTE_END);
    self
  }

  /// Appends `code`.
  pub fn extend(&mut self, code: &LinkedCode) -> &mut Self {
    if !code.encoded.is_empty() {
      self.flush_text();
      self.encoded.extend_from_slice(&code.encoded);
    }
    self.text.push_str(&code.text);
    self
  }

  /// Starts a part of `kind`, after any text before it.
  fn part(&mut self, kind: u32) {
    self.flush_text();
    self.encoded.push(kind as u8);
  }

  fn flush_text(&mut self) {
    if self.text.is_empty() {
      return;
    }
    // A text part's length is 32 bits, so longer text is split.
    let text = std::mem::take(&mut self.text);
    let mut rest = text.as_str();
    while !rest.is_empty() {
      let mut len = rest.len().min(u32::MAX as usize);
      while !rest.is_char_boundary(len) {
        len -= 1;
      }
      self.encoded.push(ffi::PARCEL_LINK_CODE_TEXT as u8);
      self.encoded.extend_from_slice(&(len as u32).to_le_bytes());
      self.encoded.extend_from_slice(&rest.as_bytes()[..len]);
      rest = &rest[len..];
    }
  }

  /// The code, encoded for the ABI.
  pub(crate) fn into_encoded(mut self) -> Vec<u8> {
    self.flush_text();
    self.encoded
  }
}

impl fmt::Write for LinkedCode {
  fn write_str(&mut self, text: &str) -> fmt::Result {
    self.push_str(text);
    Ok(())
  }
}
