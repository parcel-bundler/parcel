//! Modules that linkers and resolvers generate once the bundle graph is complete.
//!
//! Their code refers to assets and bundles whose final ids and names Parcel only knows when it
//! packages the importer. Build it with [`GeneratedCode`], which keeps those references as parts of
//! the code rather than text, and Parcel fills them in:
//!
//! ```rust,ignore
//! use std::fmt::Write;
//!
//! let mut code = GeneratedCode::new();
//! write!(code, "exports[{name:?}] = ")?;
//! code.asset_id(asset).push_str(";\n");
//! code.push_str("exports.url = ").bundle_url(bundle).push_str(";\n");
//! ```

use std::{collections::BTreeMap, fmt};

use crate::{AssetIndex, BundleIndex, ffi};

/// A dependency to link (see [`Plugin::link`](crate::Plugin::link)). The symbols it requests, and the
/// assets they come from, are
/// [`BundleGraph::dependency_symbols`](crate::BundleGraph::dependency_symbols).
#[derive(Debug, Clone, Copy)]
pub struct LinkDependency {
  /// The asset whose dependency it is.
  pub importer: AssetIndex,
  /// The index of the dependency among the importer's.
  pub dependency_index: usize,
  /// The bundle the dependency loads, when it resolved to an asset in another bundle.
  pub bundle: Option<BundleIndex>,
}

impl LinkDependency {
  pub(crate) fn from_raw(raw: &ffi::LinkDependency) -> Self {
    LinkDependency {
      importer: raw.importer,
      dependency_index: raw.dependency_index,
      bundle: (raw.bundle != BundleIndex::MAX).then_some(raw.bundle),
    }
  }
}

/// A dependency the plugin resolved as [`ResolveResult::Generated`](crate::ResolveResult::Generated),
/// for [`Plugin::generate`](crate::Plugin::generate) to generate a module for. It has no target.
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

/// A symbol that a dependency requests. See
/// [`BundleGraph::dependency_symbols`](crate::BundleGraph::dependency_symbols).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencySymbol {
  /// The name the importer requests, or `*` for the whole module.
  pub name: String,
  /// The asset that provides the symbol, and its name in that asset's exports, which differs from
  /// `name` if it was renamed. `None` if nothing in the graph provides it.
  pub resolved: Option<(AssetIndex, String)>,
}

/// A module a linker or resolver generated from the bundle graph.
#[derive(Debug, Clone, Default)]
pub struct GeneratedModule {
  /// The module's code. It runs before `exports` are evaluated, e.g. to define something they share,
  /// or may assign its own `exports`.
  pub code: GeneratedCode,
  /// An expression for each of the module's exports. An export named `*` is the whole exports object.
  /// These should include every symbol the dependency requests: use
  /// [`GeneratedCode::import_symbol`] alone to pass one through. For `import()`, the importer gets a
  /// promise for them.
  ///
  /// An expression that imports a symbol is evaluated when the export is first read.
  pub exports: BTreeMap<String, GeneratedCode>,
  /// The module's id in the output, which must be unique and stable between builds. `None` for
  /// one Parcel derives from the plugin and what the module was generated for.
  pub id: Option<String>,
}

impl GeneratedModule {
  pub fn new(code: GeneratedCode) -> Self {
    GeneratedModule {
      code,
      ..Default::default()
    }
  }

  /// A module with `exports`.
  pub fn from_exports(exports: BTreeMap<String, GeneratedCode>) -> Self {
    GeneratedModule {
      exports,
      ..Default::default()
    }
  }

  pub fn with_id(mut self, id: impl Into<String>) -> Self {
    self.id = Some(id.into());
    self
  }
}

impl From<GeneratedCode> for GeneratedModule {
  fn from(code: GeneratedCode) -> Self {
    GeneratedModule::new(code)
  }
}

/// The code of a module a linker or resolver generates, in CommonJS form. Text is code, and the parts that
/// refer to assets and bundles are filled in by Parcel when it packages the module. It also
/// implements [`fmt::Write`], so `write!` appends formatted text.
#[derive(Debug, Clone, Default)]
pub struct GeneratedCode {
  /// The parts so far, encoded for the ABI (see `GeneratedModule::code` in plugin.h).
  encoded: Vec<u8>,
  /// Text not encoded yet, so consecutive text becomes one part.
  text: String,
}

impl GeneratedCode {
  pub fn new() -> Self {
    Self::default()
  }

  /// Appends code.
  pub fn push_str(&mut self, code: &str) -> &mut Self {
    self.text.push_str(code);
    self
  }

  /// Appends an expression for the asset's export `name`, e.g. a symbol from
  /// [`BundleGraph::dependency_symbols`](crate::BundleGraph::dependency_symbols), or its whole
  /// exports object for `*`. Like an import, it evaluates the asset before the generated module,
  /// however many symbols are imported from it, and loads the asset's bundle first.
  pub fn import_symbol(&mut self, asset: AssetIndex, name: &str) -> &mut Self {
    self.part(ffi::PARCEL_CODE_IMPORT_SYMBOL);
    self.encoded.extend_from_slice(&asset.to_le_bytes());
    push_text(&mut self.encoded, name);
    self
  }

  /// Appends an expression that evaluates the asset where it's written, for its exports object, e.g.
  /// for a registry that loads modules when they're needed. Use
  /// [`import_symbol`](Self::import_symbol) to use an export. The object only has exports that
  /// something else in the graph uses.
  ///
  /// Parcel makes sure the asset's bundle is loaded before the module runs. An asset that uses
  /// top-level await is evaluated first too, but only a module that replaces a static import can
  /// require one.
  pub fn require(&mut self, asset: AssetIndex) -> &mut Self {
    self.part(ffi::PARCEL_CODE_REQUIRE);
    self.encoded.extend_from_slice(&asset.to_le_bytes());
    self
  }

  /// Appends a string literal of the asset's id, which it keeps in the output, e.g. to load it by
  /// id later.
  pub fn asset_id(&mut self, asset: AssetIndex) -> &mut Self {
    self.part(ffi::PARCEL_CODE_ASSET_ID);
    self.encoded.extend_from_slice(&asset.to_le_bytes());
    self
  }

  /// Appends a string literal of the bundle's final name, relative to its target's dist directory.
  pub fn bundle_name(&mut self, bundle: BundleIndex) -> &mut Self {
    self.part(ffi::PARCEL_CODE_BUNDLE_NAME);
    self
      .encoded
      .extend_from_slice(&(bundle as u64).to_le_bytes());
    self
  }

  /// Appends a string literal of the bundle's final URL.
  pub fn bundle_url(&mut self, bundle: BundleIndex) -> &mut Self {
    self.part(ffi::PARCEL_CODE_BUNDLE_URL);
    self
      .encoded
      .extend_from_slice(&(bundle as u64).to_le_bytes());
    self
  }

  /// Appends an object literal mapping the stable keys of the bundles whose final names differ
  /// from them (i.e. content hashed ones) to their final names.
  pub fn import_map(&mut self, bundles: impl IntoIterator<Item = BundleIndex>) -> &mut Self {
    let bundles: Vec<BundleIndex> = bundles.into_iter().collect();
    self.part(ffi::PARCEL_CODE_IMPORT_MAP);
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
  pub fn quote(&mut self, code: &GeneratedCode) -> &mut Self {
    self.part(ffi::PARCEL_CODE_QUOTE_START);
    self.extend(code);
    self.part(ffi::PARCEL_CODE_QUOTE_END);
    self
  }

  /// Appends `code`.
  pub fn extend(&mut self, code: &GeneratedCode) -> &mut Self {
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
      self.encoded.push(ffi::PARCEL_CODE_TEXT as u8);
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

/// Appends `text` after its byte length.
fn push_text(encoded: &mut Vec<u8>, text: &str) {
  encoded.extend_from_slice(&(text.len() as u32).to_le_bytes());
  encoded.extend_from_slice(text.as_bytes());
}

/// A module's exports, encoded for the ABI.
pub(crate) fn encode_exports(exports: BTreeMap<String, GeneratedCode>) -> Vec<u8> {
  let mut encoded = Vec::new();
  for (name, code) in exports {
    push_text(&mut encoded, &name);
    let code = code.into_encoded();
    encoded.extend_from_slice(&(code.len() as u32).to_le_bytes());
    encoded.extend_from_slice(&code);
  }
  encoded
}

impl fmt::Write for GeneratedCode {
  fn write_str(&mut self, text: &str) -> fmt::Result {
    self.push_str(text);
    Ok(())
  }
}
