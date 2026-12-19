//! Linker plugins: the modules they generate, and how their code crosses the ABI.
//!
//! A linker's code refers to assets and bundles whose final ids and names Parcel only knows when it
//! packages the importer. So the code isn't a string with placeholders in it: it is a sequence of
//! parts, text and references, encoded into a `Buffer` (see `LinkResult::code`). Every part says
//! what it is and how long it is, so nothing is ever searched for in the text.

use std::hash::{Hash, Hasher};

use parcel_core::{
  AssetIndex as CoreAssetIndex, BundleGraph as CoreBundleGraph, Diagnostic as CoreDiagnostic,
  DiagnosticList, GenerateDependency as CoreGenerateDependency, GenerateEntry as CoreGenerateEntry,
  LinkCode, LinkDependency as CoreLinkDependency, LinkedCode, LinkedModule, ParcelOptions,
};

use crate::{
  AssetIndex, Buffer, BundleGraph, BundleIndex, CPlugin, OptionsContext, parcel_buffer_free,
  trusted_str,
};

/// A run of UTF-8 text: a `uint32_t` byte length, then the bytes.
pub const PARCEL_LINK_CODE_TEXT: u8 = 0;
/// An expression for an asset's exports: a `uint32_t` asset index. Parcel makes sure the asset
/// is loaded, and evaluated if it uses top-level await, before the module runs.
pub const PARCEL_LINK_CODE_REQUIRE: u8 = 1;
/// A string literal of an asset's id, which it keeps in the output: a `uint32_t` asset index.
pub const PARCEL_LINK_CODE_ASSET_ID: u8 = 2;
/// A string literal of a bundle's final name, relative to its target's dist directory: a
/// `uint64_t` bundle index.
pub const PARCEL_LINK_CODE_BUNDLE_NAME: u8 = 3;
/// A string literal of a bundle's final URL: a `uint64_t` bundle index.
pub const PARCEL_LINK_CODE_BUNDLE_URL: u8 = 4;
/// An object literal mapping the stable keys of the bundles whose final names differ from them
/// to their final names: a `uint32_t` count, then that many `uint64_t` bundle indices.
pub const PARCEL_LINK_CODE_IMPORT_MAP: u8 = 5;
/// Starts a string literal of the parts up to the matching `PARCEL_LINK_CODE_QUOTE_END`, once the
/// ids and names they refer to are filled in. Quotes may nest.
pub const PARCEL_LINK_CODE_QUOTE_START: u8 = 6;
/// Ends the string literal the last unmatched `PARCEL_LINK_CODE_QUOTE_START` started.
pub const PARCEL_LINK_CODE_QUOTE_END: u8 = 7;

/// The dependency `parcel_plugin_link()` links, and what it resolved to. Parcel allocates it and
/// sets `size`. Check fields after the first layout with `PARCEL_HAS_FIELD()`.
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct LinkDependency {
  /// `sizeof(LinkDependency)` as Parcel was built. Always the first member.
  pub size: usize,
  /// The asset whose dependency it is.
  pub importer: AssetIndex,
  /// The index of the dependency among the importer's.
  pub dependency_index: usize,
  /// The asset the dependency resolved to.
  pub target: AssetIndex,
  /// The bundle the dependency loads, when it resolved to an asset in another bundle, or
  /// `PARCEL_INVALID_BUNDLE_INDEX`.
  pub bundle: BundleIndex,
}

impl_extensible!(
  LinkDependency,
  min_size = std::mem::offset_of!(LinkDependency, bundle) + size_of::<BundleIndex>()
);

/// The dependency `parcel_plugin_generate()` generates a module for: one a resolver resolved as
/// linked (`PARCEL_RESOLUTION_LINKED`), which has no target. Parcel allocates it and sets `size`.
/// Check fields after the first layout with `PARCEL_HAS_FIELD()`.
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct GenerateDependency {
  /// `sizeof(GenerateDependency)` as Parcel was built. Always the first member.
  pub size: usize,
  /// The asset whose dependency it is.
  pub importer: AssetIndex,
  /// The index of the dependency among the importer's.
  pub dependency_index: usize,
}

impl_extensible!(
  GenerateDependency,
  min_size = std::mem::offset_of!(GenerateDependency, dependency_index) + size_of::<usize>()
);

/// The generated entry `parcel_plugin_generate_entry()` generates the output of: one an entry
/// resolver added with `generated` set. Parcel allocates it and sets `size`. Check fields after the
/// first layout with `PARCEL_HAS_FIELD()`.
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct GenerateEntry {
  /// `sizeof(GenerateEntry)` as Parcel was built. Always the first member.
  pub size: usize,
  /// The entry's asset, whose content is the input its entry resolver gave it.
  pub asset: AssetIndex,
  /// The bundle the output is written as.
  pub bundle: BundleIndex,
}

impl_extensible!(
  GenerateEntry,
  min_size = std::mem::offset_of!(GenerateEntry, bundle) + size_of::<BundleIndex>()
);

/// The module a linker generated, filled in by `parcel_plugin_link()` or
/// `parcel_plugin_link_entry()`. Parcel zero-initializes it, apart from `size`, so leaving it
/// alone links nothing.
#[repr(C)]
pub struct LinkResult {
  /// `sizeof(LinkResult)` as Parcel was built. Always the first member.
  pub size: usize,
  /// Whether the linker generated a module. When false, everything else is ignored, and the
  /// dependency is left to the next linker.
  pub linked: bool,
  /// The module's code, in CommonJS form, as a sequence of parts written with
  /// `parcel_buffer_write()`. Each part is a `PARCEL_LINK_CODE_*` byte followed by its payload, with
  /// integers in little-endian byte order.
  pub code: Buffer,
  /// The module's id in the output, which must be unique and stable between builds. Leave empty
  /// for one Parcel derives from the linker and what the module was generated for.
  pub id: Buffer,
}

impl_extensible!(
  LinkResult,
  min_size = std::mem::offset_of!(LinkResult, id) + size_of::<Buffer>()
);

impl Drop for LinkResult {
  fn drop(&mut self) {
    parcel_buffer_free(&mut self.code);
    parcel_buffer_free(&mut self.id);
  }
}

/// Decodes a linker's code, checking that every asset and bundle it refers to is in a graph with
/// `asset_count` assets and `bundle_count` bundles.
fn decode_code(
  bytes: &[u8],
  asset_count: usize,
  bundle_count: usize,
) -> Result<LinkedCode, String> {
  let mut reader = Reader { bytes, offset: 0 };
  // The code being built, and those the open quotes will contain.
  let mut stack = vec![LinkedCode::default()];
  while !reader.done() {
    let kind = reader.u8()?;
    let asset = |reader: &mut Reader| -> Result<CoreAssetIndex, String> {
      let index = reader.u32()?;
      if (index as usize) < asset_count {
        Ok(CoreAssetIndex(index))
      } else {
        Err(format!("refers to asset {index}, which isn't in the graph"))
      }
    };
    let bundle = |reader: &mut Reader| -> Result<usize, String> {
      let index = reader.u64()?;
      if (index as usize) < bundle_count {
        Ok(index as usize)
      } else {
        Err(format!(
          "refers to bundle {index}, which isn't in the graph"
        ))
      }
    };
    let part = match kind {
      PARCEL_LINK_CODE_TEXT => {
        let len = reader.u32()? as usize;
        let text = std::str::from_utf8(reader.bytes(len)?)
          .map_err(|_| "contains text that isn't valid UTF-8".to_owned())?;
        LinkCode::Text(text.to_owned())
      }
      PARCEL_LINK_CODE_REQUIRE => LinkCode::Require(asset(&mut reader)?),
      PARCEL_LINK_CODE_ASSET_ID => LinkCode::AssetId(asset(&mut reader)?),
      PARCEL_LINK_CODE_BUNDLE_NAME => LinkCode::BundleName(bundle(&mut reader)?),
      PARCEL_LINK_CODE_BUNDLE_URL => LinkCode::BundleUrl(bundle(&mut reader)?),
      PARCEL_LINK_CODE_IMPORT_MAP => {
        let count = reader.u32()?;
        let bundles = (0..count)
          .map(|_| bundle(&mut reader))
          .collect::<Result<Vec<_>, _>>()?;
        LinkCode::ImportMap {
          bundles,
          omit_empty_after: None,
        }
      }
      PARCEL_LINK_CODE_QUOTE_START => {
        stack.push(LinkedCode::default());
        continue;
      }
      PARCEL_LINK_CODE_QUOTE_END => {
        if stack.len() < 2 {
          return Err("ends a quote it never started".to_owned());
        }
        LinkCode::Quoted(stack.pop().unwrap())
      }
      kind => {
        return Err(format!(
          "contains a part of kind {kind}, which this version of Parcel does not support"
        ));
      }
    };
    stack.last_mut().unwrap().push(part);
  }
  if stack.len() != 1 {
    return Err("starts a quote it never ends".to_owned());
  }
  Ok(stack.pop().unwrap())
}

struct Reader<'a> {
  bytes: &'a [u8],
  offset: usize,
}

impl<'a> Reader<'a> {
  fn done(&self) -> bool {
    self.offset >= self.bytes.len()
  }

  fn bytes(&mut self, len: usize) -> Result<&'a [u8], String> {
    let end = self
      .offset
      .checked_add(len)
      .filter(|&end| end <= self.bytes.len())
      .ok_or_else(|| "ends in the middle of a part".to_owned())?;
    let bytes = &self.bytes[self.offset..end];
    self.offset = end;
    Ok(bytes)
  }

  fn u8(&mut self) -> Result<u8, String> {
    Ok(self.bytes(1)?[0])
  }

  fn u32(&mut self) -> Result<u32, String> {
    Ok(u32::from_le_bytes(self.bytes(4)?.try_into().unwrap()))
  }

  fn u64(&mut self) -> Result<u64, String> {
    Ok(u64::from_le_bytes(self.bytes(8)?.try_into().unwrap()))
  }
}

impl CPlugin {
  /// A prefix for the ids of the modules this linker generates, so two linkers' ids can't collide.
  fn link_id_prefix(&self) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    self.origin.hash(&mut hasher);
    format!("l{:06x}", hasher.finish() & 0xffffff)
  }

  /// Reads what `parcel_plugin_link()` or `parcel_plugin_link_entry()` wrote into `result`.
  fn linked_module(
    &self,
    result: &LinkResult,
    graph: &CoreBundleGraph,
    default_id: impl FnOnce() -> String,
  ) -> Result<Option<LinkedModule>, DiagnosticList> {
    if !result.linked {
      return Ok(None);
    }
    let error = |message: String| -> DiagnosticList {
      CoreDiagnostic {
        origin: Some(self.origin.clone()),
        ..CoreDiagnostic::from_message(message)
      }
      .into()
    };
    let bytes = if result.code.data.is_null() {
      &[][..]
    } else {
      unsafe { std::slice::from_raw_parts(result.code.data, result.code.len) }
    };
    let code = decode_code(bytes, graph.asset_graph.assets.len(), graph.bundles.len())
      .map_err(|message| error(format!("The code {} linked {message}.", self.origin)))?;
    let id = if result.id.data.is_null() || result.id.len == 0 {
      default_id()
    } else {
      let bytes = unsafe { std::slice::from_raw_parts(result.id.data, result.id.len) };
      if result.id.is_utf8 {
        unsafe { trusted_str(bytes, "A linker's module id") }.to_owned()
      } else {
        std::str::from_utf8(bytes)
          .map_err(|_| {
            error(format!(
              "{} returned a module id that isn't valid UTF-8.",
              self.origin
            ))
          })?
          .to_owned()
      }
    };
    Ok(Some(LinkedModule::from_code(id, code, graph)))
  }
}

impl parcel_core::Linker for CPlugin {
  fn link(
    &self,
    dependency: &CoreLinkDependency,
    bundle_graph: &CoreBundleGraph,
    options: &ParcelOptions,
  ) -> Result<Option<LinkedModule>, DiagnosticList> {
    let Some(link) = self.entry_points.link else {
      return Ok(None);
    };
    let context = OptionsContext::new(options);
    let raw = LinkDependency {
      size: size_of::<LinkDependency>(),
      importer: dependency.importer_index.0,
      dependency_index: dependency.dependency_index,
      target: dependency.target_index.0,
      bundle: dependency
        .bundle_index
        .map_or(crate::PARCEL_INVALID_BUNDLE_INDEX, |index| index as usize),
    };
    let mut result = LinkResult::default();
    let mut diagnostic = context.out_param();
    link(
      bundle_graph as *const CoreBundleGraph as BundleGraph,
      &raw,
      context.handle(),
      &mut result,
      self.state,
      &mut diagnostic,
    );
    if let Some(diagnostics) = self.read_diagnostic(&mut diagnostic, &context) {
      return Err(diagnostics);
    }
    self.linked_module(&result, bundle_graph, || {
      format!(
        "{}_{}_{}",
        self.link_id_prefix(),
        bundle_graph.asset_id(dependency.importer_index),
        dependency.dependency_index
      )
    })
  }

  fn generate(
    &self,
    dependency: &CoreGenerateDependency,
    bundle_graph: &CoreBundleGraph,
    options: &ParcelOptions,
  ) -> Result<Option<LinkedModule>, DiagnosticList> {
    let Some(generate) = self.entry_points.generate else {
      return Ok(None);
    };
    let context = OptionsContext::new(options);
    let raw = GenerateDependency {
      size: size_of::<GenerateDependency>(),
      importer: dependency.importer_index.0,
      dependency_index: dependency.dependency_index,
    };
    let mut result = LinkResult::default();
    let mut diagnostic = context.out_param();
    generate(
      bundle_graph as *const CoreBundleGraph as BundleGraph,
      &raw,
      context.handle(),
      &mut result,
      self.state,
      &mut diagnostic,
    );
    if let Some(diagnostics) = self.read_diagnostic(&mut diagnostic, &context) {
      return Err(diagnostics);
    }
    self.linked_module(&result, bundle_graph, || {
      format!(
        "{}_{}_{}",
        self.link_id_prefix(),
        bundle_graph.asset_id(dependency.importer_index),
        dependency.dependency_index
      )
    })
  }

  fn generate_entry(
    &self,
    entry: &CoreGenerateEntry,
    bundle_graph: &CoreBundleGraph,
    options: &ParcelOptions,
  ) -> Result<Option<LinkedModule>, DiagnosticList> {
    let Some(generate_entry) = self.entry_points.generate_entry else {
      return Ok(None);
    };
    let context = OptionsContext::new(options);
    let raw = GenerateEntry {
      size: size_of::<GenerateEntry>(),
      asset: entry.asset_index.0,
      bundle: entry.bundle_index,
    };
    let mut result = LinkResult::default();
    let mut diagnostic = context.out_param();
    generate_entry(
      bundle_graph as *const CoreBundleGraph as BundleGraph,
      &raw,
      context.handle(),
      &mut result,
      self.state,
      &mut diagnostic,
    );
    if let Some(diagnostics) = self.read_diagnostic(&mut diagnostic, &context) {
      return Err(diagnostics);
    }
    self.linked_module(&result, bundle_graph, || {
      format!(
        "{}_g{}",
        self.link_id_prefix(),
        bundle_graph.asset_id(entry.asset_index)
      )
    })
  }

  fn link_entry(
    &self,
    bundle_index: usize,
    bundle_graph: &CoreBundleGraph,
    options: &ParcelOptions,
  ) -> Result<Option<LinkedModule>, DiagnosticList> {
    let Some(link_entry) = self.entry_points.link_entry else {
      return Ok(None);
    };
    let context = OptionsContext::new(options);
    let mut result = LinkResult::default();
    let mut diagnostic = context.out_param();
    link_entry(
      bundle_graph as *const CoreBundleGraph as BundleGraph,
      bundle_index,
      context.handle(),
      &mut result,
      self.state,
      &mut diagnostic,
    );
    if let Some(diagnostics) = self.read_diagnostic(&mut diagnostic, &context) {
      return Err(diagnostics);
    }
    self.linked_module(&result, bundle_graph, || {
      format!(
        "{}_e{:x}",
        self.link_id_prefix(),
        bundle_graph.bundles[bundle_index].id
      )
    })
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn text(text: &str) -> Vec<u8> {
    let mut bytes = vec![PARCEL_LINK_CODE_TEXT];
    bytes.extend_from_slice(&(text.len() as u32).to_le_bytes());
    bytes.extend_from_slice(text.as_bytes());
    bytes
  }

  fn asset(kind: u8, index: u32) -> Vec<u8> {
    let mut bytes = vec![kind];
    bytes.extend_from_slice(&index.to_le_bytes());
    bytes
  }

  fn bundle(kind: u8, index: u64) -> Vec<u8> {
    let mut bytes = vec![kind];
    bytes.extend_from_slice(&index.to_le_bytes());
    bytes
  }

  #[test]
  fn decodes_parts_and_nested_quotes() {
    let bytes = [
      text("let a="),
      asset(PARCEL_LINK_CODE_REQUIRE, 1),
      text(";x("),
      vec![PARCEL_LINK_CODE_QUOTE_START],
      text("<a href="),
      bundle(PARCEL_LINK_CODE_BUNDLE_URL, 2),
      vec![PARCEL_LINK_CODE_QUOTE_START],
      asset(PARCEL_LINK_CODE_ASSET_ID, 0),
      vec![PARCEL_LINK_CODE_QUOTE_END],
      vec![PARCEL_LINK_CODE_QUOTE_END],
      text(");"),
    ]
    .concat();
    let code = decode_code(&bytes, 2, 3).unwrap();
    let mut inner = LinkedCode::default();
    inner.push(LinkCode::AssetId(CoreAssetIndex(0)));
    let mut quoted = LinkedCode::default();
    quoted.push_str("<a href=");
    quoted.push(LinkCode::BundleUrl(2));
    quoted.push(LinkCode::Quoted(inner));
    let mut expected = LinkedCode::default();
    expected.push_str("let a=");
    expected.push(LinkCode::Require(CoreAssetIndex(1)));
    expected.push_str(";x(");
    expected.push(LinkCode::Quoted(quoted));
    expected.push_str(");");
    assert_eq!(code, expected);
  }

  #[test]
  fn decodes_import_maps() {
    let mut bytes = vec![PARCEL_LINK_CODE_IMPORT_MAP];
    bytes.extend_from_slice(&2u32.to_le_bytes());
    bytes.extend_from_slice(&0u64.to_le_bytes());
    bytes.extend_from_slice(&1u64.to_le_bytes());
    let code = decode_code(&bytes, 0, 2).unwrap();
    assert_eq!(
      code.parts(),
      &[LinkCode::ImportMap {
        bundles: vec![0, 1],
        omit_empty_after: None
      }]
    );
  }

  #[test]
  fn rejects_malformed_code() {
    let cases: [(&str, Vec<u8>, &str); 7] = [
      (
        "out of range asset",
        asset(PARCEL_LINK_CODE_REQUIRE, 5),
        "asset 5",
      ),
      (
        "out of range bundle",
        bundle(PARCEL_LINK_CODE_BUNDLE_NAME, 9),
        "bundle 9",
      ),
      (
        "truncated text",
        text("abc")[..6].to_vec(),
        "middle of a part",
      ),
      (
        "truncated index",
        vec![PARCEL_LINK_CODE_ASSET_ID, 0],
        "middle of a part",
      ),
      (
        "unbalanced quote",
        vec![PARCEL_LINK_CODE_QUOTE_START],
        "never ends",
      ),
      (
        "stray quote end",
        vec![PARCEL_LINK_CODE_QUOTE_END],
        "never started",
      ),
      ("unknown kind", vec![200], "kind 200"),
    ];
    for (name, bytes, message) in cases {
      let error = decode_code(&bytes, 2, 2).expect_err(name);
      assert!(error.contains(message), "{name}: {error}");
    }
    let mut invalid_utf8 = vec![PARCEL_LINK_CODE_TEXT];
    invalid_utf8.extend_from_slice(&1u32.to_le_bytes());
    invalid_utf8.push(0xff);
    assert!(
      decode_code(&invalid_utf8, 0, 0)
        .unwrap_err()
        .contains("UTF-8")
    );
  }
}
