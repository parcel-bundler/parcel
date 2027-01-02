use std::{
  hash::{Hash, Hasher},
  path::Path,
  sync::Arc,
};

use bitflags::bitflags;
use serde::{Deserialize, Serialize};

use crate::{
  AssetGraph, AssetIndex, BundleBehavior, Content, Dependency, PathId, SourceLocation, SourceUrl,
  Target, impl_bitflags_serde,
};

#[derive(Debug, Clone)]
pub struct Asset {
  pub loc: SourceLocation,
  pub ty: AssetType,
  pub content: Arc<dyn Content>,
  pub target: Arc<Target>,
  pub pipeline: Option<hstr::Atom>,
  pub bundle_behavior: BundleBehavior,
  pub flags: AssetFlags,
  pub unique_key: Option<Arc<str>>,
  pub dependencies: Vec<Dependency>,
  pub symbols: AssetSymbols,
  /// Markers plugins put on the asset, e.g. that a module registers server functions, for a
  /// linker to find in the bundle graph.
  pub tags: AssetTags,
}

/// A marker a plugin put on an asset, for plugins to find it by later, e.g. a linker looking for
/// the modules a transformer marked. An id hashed from the name of the package of the plugin that
/// set it and the tag's name (see [`AssetTag::new`]), so plugins never collide by accident.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct AssetTag(pub [u8; 16]);

impl AssetTag {
  /// The tag `name` of the package `owner`. Plugin SDKs derive the same id.
  pub const fn new(owner: &str, name: &str) -> AssetTag {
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
    AssetTag(id)
  }
}

impl std::fmt::Debug for AssetTag {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    for byte in self.0 {
      write!(f, "{byte:02x}")?;
    }
    Ok(())
  }
}

impl Serialize for AssetTag {
  fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(&format_args!("{self:?}"))
  }
}

/// An asset's tags. Few assets have any, and those have few, so it is a list.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct AssetTags(Vec<AssetTag>);

impl AssetTags {
  pub fn is_empty(&self) -> bool {
    self.0.is_empty()
  }

  pub fn iter(&self) -> impl Iterator<Item = &AssetTag> {
    self.0.iter()
  }

  pub fn contains(&self, tag: &AssetTag) -> bool {
    self.0.contains(tag)
  }

  pub fn insert(&mut self, tag: AssetTag) {
    if !self.contains(&tag) {
      self.0.push(tag);
    }
  }

  pub fn remove(&mut self, tag: &AssetTag) {
    self.0.retain(|existing| existing != tag);
  }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetKey {
  pub loc: SourceLocation,
  pub ty: AssetType,
  pub target: Arc<Target>,
  pub pipeline: Option<hstr::Atom>,
  pub bundle_behavior: BundleBehavior,
  pub unique_key: Option<Arc<str>>,
}

impl std::hash::Hash for AssetKey {
  fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
    // The target is left out: hashing one is far more expensive than the rest of the key, and
    // very few assets differ only by target, so it is left to the equality check.
    self.loc.hash(state);
    self.ty.hash(state);
    self.pipeline.hash(state);
    self.bundle_behavior.hash(state);
    self.unique_key.hash(state);
  }
}

impl Asset {
  pub fn id(&self, project_root: &PathId) -> String {
    format!("{:016x}", self.id_u64(project_root))
  }

  pub fn id_u64(&self, project_root: &PathId) -> u64 {
    let mut hasher = xxhash_rust::xxh3::Xxh3Default::new();
    self.stable_hash(project_root, &mut hasher);
    hasher.digest()
  }

  pub fn stable_hash<H: Hasher>(&self, project_root: &PathId, state: &mut H) {
    self.loc.stable_hash(project_root, state);
    self.ty.hash(state);
    self.target.stable_hash(project_root, state);
    self.pipeline.hash(state);
    self.bundle_behavior.hash(state);
    self.unique_key.hash(state);
  }

  pub fn key(&self) -> AssetKey {
    AssetKey {
      loc: self.loc.clone(),
      ty: self.ty.clone(),
      target: self.target.clone(),
      pipeline: self.pipeline.clone(),
      bundle_behavior: self.bundle_behavior.clone(),
      unique_key: self.unique_key.clone(),
    }
  }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AssetType {
  Js,
  Jsx,
  Ts,
  Tsx,
  Mdx,
  Css,
  StyleAttribute,
  Sass,
  Scss,
  Html,
  Xhtml,
  Svg,
  Json,
  Jsonld,
  Toml,
  Yaml,
  Png,
  Jpeg,
  Gif,
  WebP,
  Tiff,
  Bmp,
  Ico,
  Avif,
  Other(hstr::Atom),
  // Append new variants so existing asset hashes keep their discriminants.
  Xml,
  Rss,
  Atom,
  Woff,
  Woff2,
  Ttf,
  Otf,
  Eot,
}

impl Default for AssetType {
  fn default() -> Self {
    AssetType::Js
  }
}

impl Serialize for AssetType {
  fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
  where
    S: serde::Serializer,
  {
    self.extension().serialize(serializer)
  }
}

impl<'de> Deserialize<'de> for AssetType {
  fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
  where
    D: serde::Deserializer<'de>,
  {
    let ext: String = Deserialize::deserialize(deserializer)?;
    Ok(Self::from_extension(&ext))
  }
}

impl AssetType {
  pub fn is_xml(&self) -> bool {
    matches!(self, AssetType::Xml | AssetType::Rss | AssetType::Atom)
  }

  pub fn extension(&self) -> &str {
    match self {
      AssetType::Js => "js",
      AssetType::Jsx => "jsx",
      AssetType::Ts => "ts",
      AssetType::Tsx => "tsx",
      AssetType::Mdx => "mdx",
      AssetType::Css => "css",
      AssetType::StyleAttribute => "style", // ???
      AssetType::Sass => "sass",
      AssetType::Scss => "scss",
      AssetType::Html => "html",
      AssetType::Xhtml => "xhtml",
      AssetType::Xml => "xml",
      AssetType::Rss => "rss",
      AssetType::Atom => "atom",
      AssetType::Svg => "svg",
      AssetType::Json => "json",
      AssetType::Jsonld => "jsonld",
      AssetType::Yaml => "yaml",
      AssetType::Toml => "toml",
      AssetType::Png => "png",
      AssetType::Jpeg => "jpg",
      AssetType::Gif => "gif",
      AssetType::WebP => "webp",
      AssetType::Tiff => "tiff",
      AssetType::Bmp => "bmp",
      AssetType::Ico => "ico",
      AssetType::Avif => "avif",
      AssetType::Woff => "woff",
      AssetType::Woff2 => "woff2",
      AssetType::Ttf => "ttf",
      AssetType::Otf => "otf",
      AssetType::Eot => "eot",
      AssetType::Other(s) => s,
    }
  }

  pub fn from_extension(ext: &str) -> AssetType {
    match ext {
      "js" => AssetType::Js,
      "jsx" => AssetType::Jsx,
      "mjs" => AssetType::Js,
      "cjs" => AssetType::Js,
      "ts" | "mts" | "cts" => AssetType::Ts,
      "tsx" => AssetType::Tsx,
      "mdx" => AssetType::Mdx,
      "css" => AssetType::Css,
      "style" => AssetType::StyleAttribute,
      "sass" => AssetType::Sass,
      "scss" => AssetType::Scss,
      "html" | "htm" => AssetType::Html,
      "xhtml" => AssetType::Xhtml,
      "xml" => AssetType::Xml,
      "rss" => AssetType::Rss,
      "atom" => AssetType::Atom,
      "svg" => AssetType::Svg,
      "json" => AssetType::Json,
      "jsonld" => AssetType::Jsonld,
      "yaml" => AssetType::Yaml,
      "yml" => AssetType::Yaml,
      "toml" => AssetType::Toml,
      "png" => AssetType::Png,
      "jpeg" => AssetType::Jpeg,
      "jpg" => AssetType::Jpeg,
      "gif" => AssetType::Gif,
      "webp" => AssetType::WebP,
      "tiff" => AssetType::Tiff,
      "bmp" => AssetType::Bmp,
      "ico" => AssetType::Ico,
      "avif" => AssetType::Avif,
      "woff" => AssetType::Woff,
      "woff2" => AssetType::Woff2,
      "ttf" => AssetType::Ttf,
      "otf" => AssetType::Otf,
      "eot" => AssetType::Eot,
      ext => AssetType::Other(ext.into()),
    }
  }

  pub fn from_path(path: &Path) -> AssetType {
    if let Some(ext) = path.extension().and_then(|ext| ext.to_str()) {
      AssetType::from_extension(ext)
    } else {
      AssetType::Other("".into())
    }
  }

  pub fn from_url(url: &SourceUrl) -> AssetType {
    AssetType::from_extension(url.extension())
  }

  pub fn from_mime(mime: &str) -> AssetType {
    match mime {
      // https://mimesniff.spec.whatwg.org/#javascript-mime-type
      "application/ecmascript" => AssetType::Js,
      "application/javascript" => AssetType::Js,
      "application/x-ecmascript" => AssetType::Js,
      "application/x-javascript" => AssetType::Js,
      "text/ecmascript" => AssetType::Js,
      "text/javascript" => AssetType::Js,
      "text/javascript1.0" => AssetType::Js,
      "text/javascript1.1" => AssetType::Js,
      "text/javascript1.2" => AssetType::Js,
      "text/javascript1.3" => AssetType::Js,
      "text/javascript1.4" => AssetType::Js,
      "text/javascript1.5" => AssetType::Js,
      "text/jscript" => AssetType::Js,
      "text/livescript" => AssetType::Js,
      "text/x-ecmascript" => AssetType::Js,
      "text/x-javascript" => AssetType::Js,
      "module" => AssetType::Js,
      "application/json" => AssetType::Json,
      "application/ld+json" => AssetType::Jsonld,
      "application/yaml" => AssetType::Yaml,
      "application/toml" => AssetType::Toml,
      "text/css" => AssetType::Css,
      "text/sass" => AssetType::Sass,
      "text/scss" => AssetType::Scss,
      "text/html" => AssetType::Html,
      "application/xhtml+xml" => AssetType::Xhtml,
      "application/xml" | "text/xml" => AssetType::Xml,
      "application/rss+xml" => AssetType::Rss,
      "application/atom+xml" => AssetType::Atom,
      "image/svg+xml" => AssetType::Svg,
      "image/png" => AssetType::Png,
      "image/jpeg" => AssetType::Jpeg,
      "image/gif" => AssetType::Gif,
      "image/webp" => AssetType::WebP,
      "image/tiff" => AssetType::Tiff,
      "image/bmp" => AssetType::Bmp,
      "image/x-icon" | "image/vnd.microsoft.icon" => AssetType::Ico,
      "image/avif" => AssetType::Avif,
      "font/woff" => AssetType::Woff,
      "font/woff2" => AssetType::Woff2,
      "font/ttf" => AssetType::Ttf,
      "application/x-font-ttf" => AssetType::Ttf,
      "application/x-font-truetype" => AssetType::Ttf,
      "font/otf" => AssetType::Otf,
      "application/vnd.ms-opentype" => AssetType::Otf,
      "application/x-font-opentype" => AssetType::Otf,
      "application/x-font-otf" => AssetType::Otf,
      "application/vnd.ms-fontobject" => AssetType::Eot,
      mime => AssetType::Other(
        mime
          .split('/')
          .nth(1)
          .map(|m| m.into())
          .unwrap_or_else(|| mime.into()),
      ),
    }
  }

  pub fn mime(&self) -> &'static str {
    match self {
      AssetType::Js => "application/javascript",
      AssetType::Jsx => "application/javascript",
      AssetType::Ts => "application/javascript",
      AssetType::Tsx => "application/javascript",
      AssetType::Mdx => "application/javascript",
      AssetType::Css => "text/css",
      AssetType::StyleAttribute => todo!(),
      AssetType::Sass => "text/sass",
      AssetType::Scss => "text/scss",
      AssetType::Html => "text/html",
      AssetType::Xhtml => "application/xhtml+xml",
      AssetType::Xml => "application/xml",
      AssetType::Rss => "application/rss+xml",
      AssetType::Atom => "application/atom+xml",
      AssetType::Svg => "image/svg+xml",
      AssetType::Json => "application/json",
      AssetType::Jsonld => "application/json",
      AssetType::Yaml => "application/yaml",
      AssetType::Toml => "application/toml",
      AssetType::Png => "image/png",
      AssetType::Jpeg => "image/jpeg",
      AssetType::Gif => "image/gif",
      AssetType::WebP => "image/webp",
      AssetType::Tiff => "image/tiff",
      AssetType::Bmp => "image/bmp",
      AssetType::Ico => "image/x-icon",
      AssetType::Avif => "image/avif",
      AssetType::Woff => "font/woff",
      AssetType::Woff2 => "font/woff2",
      AssetType::Ttf => "font/ttf",
      AssetType::Otf => "font/otf",
      AssetType::Eot => "application/vnd.ms-fontobject",
      AssetType::Other(_) => "application/octet-stream",
    }
  }

  pub fn is_binary(&self) -> bool {
    use AssetType::*;
    matches!(self, Png | Jpeg | Gif | WebP | Bmp | Ico | Avif | Other(..))
  }
}

bitflags! {
  #[derive(Debug, Clone, Copy, Hash, PartialEq, Eq, Default)]
  pub struct AssetFlags: u32 {
    const IS_SOURCE = 1 << 0;
    const SIDE_EFFECTS = 1 << 1;
    const IS_BUNDLE_SPLITTABLE = 1 << 2;
    const LARGE_BLOB = 1 << 3;
    const HAS_CJS_EXPORTS = 1 << 4;
    const STATIC_EXPORTS = 1 << 5;
    const SHOULD_WRAP = 1 << 6;
    const IS_CONSTANT_MODULE = 1 << 7;
    const HAS_NODE_REPLACEMENTS = 1 << 8;
    const HAS_SYMBOLS = 1 << 9;
    const IS_HTML_ATTR = 1 << 10;
    const IS_HTML_TAG = 1 << 11;
    const IS_ESM = 1 << 12;
    const AUTOMATIC_JSX_RUNTIME = 1 << 13;
    /// The module contains top-level await, so it evaluates asynchronously.
    const HAS_TOP_LEVEL_AWAIT = 1 << 14;
    /// Importers get symbols the module re-exports from it, rather than from where they're declared,
    /// because it does more than re-export them, e.g. a "use server" module makes them actions.
    const KEEPS_REEXPORTS = 1 << 15;
    /// The bundler replaced this module with independent parts. Its original dependency
    /// edges still describe the source graph, but only resolved symbols load code.
    const SPLIT = 1 << 16;
    /// Some imports resolve to synthetic parts with no source dependency of their own.
    const HAS_SPLIT_IMPORTS = 1 << 17;
    /// An acyclic part of a split module, with immutable export bindings.
    const SPLIT_PART = 1 << 18;
  }
}

impl_bitflags_serde!(AssetFlags);

#[derive(Debug, Clone, Default, Serialize)]
pub struct AssetSymbols {
  pub used_namespace: bool,
  /// Whether something may read the asset's exports object itself, rather than the exports it
  /// requests: code outside the build, as the asset is an entry, CommonJS, or code given its
  /// namespace object. Packagers keep the `__esModule` flag of an ES module whose exports object
  /// is used, and drop it otherwise, since nothing else reads it.
  pub exports_object_used: bool,
  /// Sorted by `dep_index`.
  pub imports: Vec<ImportedSymbol>,
  pub exports: Vec<LocalSymbol>,
  /// Sorted by `dep_index`.
  pub indirect: Vec<IndirectSymbol>,
  /// Sorted by `dep_index`.
  pub star: Vec<StarSymbol>,
  /// Exports that use other exports of the same asset, e.g. a CommonJS function reading
  /// `exports.foo`, a CSS module class that composes another, or an SVG element that uses another.
  /// Sorted by `from`.
  pub local_references: Vec<LocalReference>,
}

/// Export `to` must be kept whenever export `from` is requested. Both are indices into
/// `AssetSymbols::exports`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct LocalReference {
  pub from: u32,
  pub to: u32,
}

impl AssetSymbols {
  /// Marks exports as requested, along with the exports they reference, recursively. Returns the
  /// imports that are needed now and weren't before: those only these exports use, of the
  /// requested ones.
  pub fn request_exports(&mut self, exports: impl IntoIterator<Item = u32>) -> Vec<usize> {
    debug_assert!(
      self
        .local_references
        .is_sorted_by_key(|reference| reference.from)
    );
    let mut requested = Vec::new();
    for export_index in exports {
      if let Some(export) = self.exports.get_mut(export_index as usize)
        && !std::mem::replace(&mut export.requested, true)
      {
        requested.push(export_index);
      }
    }
    // An export that is already requested had its references requested along with it.
    let mut stack = requested.clone();
    while let Some(from) = stack.pop() {
      let start = self
        .local_references
        .partition_point(|reference| reference.from < from);
      for reference in &self.local_references[start..] {
        if reference.from != from {
          break;
        }
        if let Some(export) = self.exports.get_mut(reference.to as usize)
          && !std::mem::replace(&mut export.requested, true)
        {
          requested.push(reference.to);
          stack.push(reference.to);
        }
      }
    }

    if requested.is_empty() {
      return Vec::new();
    }
    requested.sort_unstable();
    self
      .imports
      .iter()
      .enumerate()
      .filter(|(_, import)| {
        let mut needed_now = false;
        for owner in &import.owners {
          if requested.binary_search(owner).is_ok() {
            needed_now = true;
          } else if self.is_owner_requested(*owner) {
            // Needed before.
            return false;
          }
        }
        needed_now
      })
      .map(|(index, _)| index)
      .collect()
  }

  /// Whether an import is needed: the asset uses it unconditionally, or one of the exports that
  /// use it is requested.
  pub fn is_import_needed(&self, import: &ImportedSymbol) -> bool {
    import.owners.is_empty()
      || import
        .owners
        .iter()
        .any(|&owner| self.is_owner_requested(owner))
  }

  /// Whether an import owner is requested. An owner the asset doesn't export always is.
  pub fn is_owner_requested(&self, owner: u32) -> bool {
    self
      .exports
      .get(owner as usize)
      .is_none_or(|export| export.requested)
  }

  /// Resets every requested flag, except those of the exports the asset references itself (and
  /// the exports they reference), which are requested regardless of importers.
  pub fn reset_requested(&mut self) {
    self.used_namespace = false;
    self.exports_object_used = false;
    let mut self_referenced = Vec::new();
    for (index, export) in self.exports.iter_mut().enumerate() {
      export.requested = false;
      if export.self_referenced {
        self_referenced.push(index as u32);
      }
    }
    for indirect in &mut self.indirect {
      indirect.requested = false;
    }
    for star in &mut self.star {
      star.requested = false;
    }
    self.request_exports(self_referenced);
  }
}

#[derive(Debug, Clone, Serialize)]
pub struct ImportedSymbol {
  pub dep_index: u32,
  pub symbol: SymbolName,
  pub resolved: SymbolResolution,
  /// The exports (indices into `AssetSymbols::exports`) whose code is the only code that uses this
  /// import, e.g. an exported function calling an imported one. The import is only needed when one
  /// of them is requested, which packagers rely on removing the code of the others. Empty if the
  /// asset uses the import otherwise, e.g. at the top level, so it is always needed.
  pub owners: Vec<u32>,
  /// The properties the asset reads from the imported value, if that is all it does with it
  /// (e.g. `z.string` for `import {z} from 'zod'`). When the import resolves to a namespace
  /// (e.g. `import * as z from './z'; export {z}`), only these exports of it are requested
  /// rather than all of them. None if the value is used otherwise, so it may be anything.
  pub members: Option<Box<[SymbolName]>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub enum SymbolResolution {
  None,
  Ambiguous,
  Export {
    asset_index: AssetIndex,
    export_index: u32,
    /// The export's name, which outlives `export_index` if the asset is re-transformed.
    name: SymbolName,
  },
  Namespace {
    asset_index: AssetIndex,
  },
  Runtime {
    asset_index: AssetIndex,
    name: SymbolName,
  },
}

impl SymbolResolution {
  pub fn asset_index(&self) -> Option<AssetIndex> {
    match self {
      SymbolResolution::None | SymbolResolution::Ambiguous => None,
      SymbolResolution::Export { asset_index, .. }
      | SymbolResolution::Namespace { asset_index }
      | SymbolResolution::Runtime { asset_index, .. } => Some(*asset_index),
    }
  }

  pub fn name(&self) -> Option<&SymbolName> {
    match self {
      SymbolResolution::None | SymbolResolution::Ambiguous => None,
      SymbolResolution::Namespace { .. } => Some(&SymbolName::Namespace),
      SymbolResolution::Export { name, .. } | SymbolResolution::Runtime { name, .. } => Some(name),
    }
  }

  /// The asset and name the symbol is read from, which is what packagers emit for it, regardless
  /// of how it resolved there (e.g. through an export that moved, or at runtime).
  pub fn target(&self) -> Option<(AssetIndex, &SymbolName)> {
    Some((self.asset_index()?, self.name()?))
  }

  pub fn is_used(&self, asset_graph: &AssetGraph) -> bool {
    match self {
      SymbolResolution::Export {
        asset_index,
        export_index,
        ..
      } => asset_graph.asset(*asset_index).symbols.exports[*export_index as usize].requested,
      SymbolResolution::Runtime { asset_index, name } => {
        let symbols = &asset_graph.asset(*asset_index).symbols;
        symbols.used_namespace
          || symbols
            .exports
            .iter()
            .find(|export| export.exported == *name)
            .map(|export| export.requested)
            .or_else(|| {
              symbols
                .indirect
                .iter()
                .find(|export| export.exported == *name)
                .map(|export| export.requested)
            })
            .unwrap_or(true)
      }
      SymbolResolution::Namespace { asset_index } => {
        let symbols = &asset_graph.asset(*asset_index).symbols;
        symbols.used_namespace
      }
      _ => true,
    }
  }
}

#[derive(Debug, Clone, Serialize)]
pub struct LocalSymbol {
  pub exported: SymbolName,
  pub requested: bool,
  /// Whether the asset uses this export itself outside of other exports, e.g. a CommonJS module
  /// reading `exports.foo` at the top level, so that it is requested even if no importer uses it.
  pub self_referenced: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct IndirectSymbol {
  pub exported: SymbolName,
  pub dep_index: u32,
  pub imported: SymbolName,
  pub requested: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct StarSymbol {
  pub dep_index: u32,
  pub requested: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub enum SymbolName {
  Namespace,
  // AllButDefault,
  Default,
  Name(hstr::Atom),
  /// A rendered SVG document, as opposed to the elements it exports by id. See [`UrlReference`].
  ///
  /// [`UrlReference`]: crate::UrlReference
  Document,
}

impl From<&str> for SymbolName {
  fn from(value: &str) -> Self {
    match value {
      "*" => SymbolName::Namespace,
      "default" => SymbolName::Default,
      _ => SymbolName::Name(value.into()),
    }
  }
}

impl From<String> for SymbolName {
  fn from(value: String) -> Self {
    match value.as_str() {
      "*" => SymbolName::Namespace,
      "default" => SymbolName::Default,
      _ => SymbolName::Name(value.into()),
    }
  }
}

impl From<hstr::Atom> for SymbolName {
  fn from(value: hstr::Atom) -> Self {
    match &*value {
      "*" => SymbolName::Namespace,
      "default" => SymbolName::Default,
      _ => SymbolName::Name(value),
    }
  }
}

impl SymbolName {
  pub fn as_str(&self) -> &str {
    match self {
      SymbolName::Namespace => "*",
      SymbolName::Default => "default",
      SymbolName::Name(name) => &*name,
      SymbolName::Document => "#document",
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Symbols exporting `names`, with `references` between them by index.
  fn symbols(names: &[&str], self_referenced: &[usize], references: &[(u32, u32)]) -> AssetSymbols {
    AssetSymbols {
      exports: names
        .iter()
        .enumerate()
        .map(|(index, name)| LocalSymbol {
          exported: SymbolName::from(*name),
          requested: false,
          self_referenced: self_referenced.contains(&index),
        })
        .collect(),
      local_references: references
        .iter()
        .map(|&(from, to)| LocalReference { from, to })
        .collect(),
      ..Default::default()
    }
  }

  fn requested(symbols: &AssetSymbols) -> Vec<&str> {
    symbols
      .exports
      .iter()
      .filter(|export| export.requested)
      .map(|export| export.exported.as_str())
      .collect()
  }

  #[test]
  fn requesting_an_export_requests_what_it_references() {
    let mut symbols = symbols(&["a", "b", "c", "d"], &[], &[(0, 1), (1, 2), (2, 0)]);
    symbols.request_exports([0]);
    assert_eq!(requested(&symbols), ["a", "b", "c"]);
  }

  #[test]
  fn imports_are_needed_by_their_owners() {
    let mut symbols = symbols(&["a", "b", "c"], &[], &[]);
    symbols.imports = [vec![], vec![0], vec![0, 1]]
      .into_iter()
      .map(|owners| ImportedSymbol {
        dep_index: 0,
        symbol: SymbolName::from("x"),
        resolved: SymbolResolution::None,
        owners,
        members: None,
      })
      .collect();
    let needed = |symbols: &AssetSymbols| {
      symbols
        .imports
        .iter()
        .map(|import| symbols.is_import_needed(import))
        .collect::<Vec<_>>()
    };
    assert_eq!(needed(&symbols), [true, false, false]);

    assert_eq!(symbols.request_exports([1]), [2]);
    assert_eq!(needed(&symbols), [true, false, true]);

    // The last import was already needed because of `b`.
    assert_eq!(symbols.request_exports([0]), [1]);
    assert_eq!(needed(&symbols), [true, true, true]);
    assert_eq!(symbols.request_exports([0, 1, 2]), Vec::<usize>::new());
  }

  #[test]
  fn imports_owned_by_exports_requested_together_are_needed() {
    let mut symbols = symbols(&["a", "b", "c"], &[], &[(1, 2)]);
    symbols.imports = [vec![0, 1], vec![2], vec![]]
      .into_iter()
      .map(|owners| ImportedSymbol {
        dep_index: 0,
        symbol: SymbolName::from("x"),
        resolved: SymbolResolution::None,
        owners,
        members: None,
      })
      .collect();
    // `c` is requested through `b`'s reference to it.
    assert_eq!(symbols.request_exports([0, 1]), [0, 1]);
    assert_eq!(requested(&symbols), ["a", "b", "c"]);
  }

  #[test]
  fn resetting_keeps_self_referenced_exports_and_what_they_reference() {
    let mut symbols = symbols(&["a", "b", "c", "d"], &[1], &[(1, 2), (3, 0)]);
    symbols.request_exports([3]);
    symbols.used_namespace = true;
    symbols.reset_requested();
    assert!(!symbols.used_namespace);
    assert_eq!(requested(&symbols), ["b", "c"]);
  }
}
