//! Modules plugins generate from the bundle graph, as linkers or resolvers, and how their code
//! crosses the ABI.
//!
//! Their code refers to assets and bundles whose final ids and names Parcel only knows when it
//! packages the importer. So the code isn't a string with placeholders in it: it is a sequence of
//! parts, text and references, encoded into a `Buffer` (see `GeneratedModule::code`). Every part says
//! what it is and how long it is, so nothing is ever searched for in the text.

use std::hash::{Hash, Hasher};

use parcel_core::{
  AssetIndex as CoreAssetIndex, BundleGraph as CoreBundleGraph, CodePart,
  Diagnostic as CoreDiagnostic, DiagnosticList, GenerateDependency as CoreGenerateDependency,
  GeneratedCode, GeneratedFor, GeneratedModule as CoreGeneratedModule,
  LinkDependency as CoreLinkDependency, ParcelOptions, SymbolName,
};

use crate::{
  AssetIndex, Buffer, BundleGraph, BundleIndex, CPlugin, OptionsContext, parcel_buffer_free,
  trusted_str,
};

/// A run of UTF-8 text: a `uint32_t` byte length, then the bytes.
pub const PARCEL_CODE_TEXT: u8 = 0;
/// An expression that evaluates an asset where it's written, for its exports object: a `uint32_t`
/// asset index. It only has the exports something else uses, and the build fails if the asset isn't
/// in a bundle. Parcel makes sure the asset's bundle is loaded before the module runs. An asset that
/// uses top-level await is evaluated first too, but only a module that replaces a static import can
/// require one.
pub const PARCEL_CODE_REQUIRE: u8 = 1;
/// A string literal of an asset's id, which it keeps in the output: a `uint32_t` asset index.
pub const PARCEL_CODE_ASSET_ID: u8 = 2;
/// A string literal of a bundle's final name, relative to its target's dist directory: a
/// `uint64_t` bundle index.
pub const PARCEL_CODE_BUNDLE_NAME: u8 = 3;
/// A string literal of a bundle's final URL: a `uint64_t` bundle index.
pub const PARCEL_CODE_BUNDLE_URL: u8 = 4;
/// An object literal mapping the stable keys of the bundles whose final names differ from them
/// to their final names: a `uint32_t` count, then that many `uint64_t` bundle indices.
pub const PARCEL_CODE_IMPORT_MAP: u8 = 5;
/// Starts a string literal of the parts up to the matching `PARCEL_CODE_QUOTE_END`, once the
/// ids and names they refer to are filled in. Quotes may nest.
pub const PARCEL_CODE_QUOTE_START: u8 = 6;
/// Ends the string literal the last unmatched `PARCEL_CODE_QUOTE_START` started.
pub const PARCEL_CODE_QUOTE_END: u8 = 7;
/// An expression for an export of an asset, e.g. a symbol from
/// `parcel_bundle_graph_get_dependency_symbols()`: a `uint32_t` asset index, then the export's name
/// as a `uint32_t` byte length and UTF-8. `*` is the whole exports object. Like an import, it
/// evaluates the asset before the module, and loads its bundle first.
pub const PARCEL_CODE_IMPORT_SYMBOL: u8 = 8;

/// The dependency `parcel_plugin_link()` links. The symbols it requests, and the assets they come
/// from, are `parcel_bundle_graph_get_dependency_symbols()`. Parcel allocates it and sets `size`.
/// Check fields after the first layout with `PARCEL_HAS_FIELD()`.
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct LinkDependency {
  /// `sizeof(LinkDependency)` as Parcel was built. Always the first member.
  pub size: usize,
  /// The asset whose dependency it is.
  pub importer: AssetIndex,
  /// The index of the dependency among the importer's.
  pub dependency_index: usize,
  /// The bundle the dependency loads, when it resolved to an asset in another bundle, or
  /// `PARCEL_INVALID_BUNDLE_INDEX`.
  pub bundle: BundleIndex,
}

impl_extensible!(
  LinkDependency,
  min_size = std::mem::offset_of!(LinkDependency, bundle) + size_of::<BundleIndex>()
);

/// The dependency `parcel_plugin_generate()` generates a module for: one the plugin
/// resolved with `PARCEL_RESOLUTION_GENERATED`, which has no target. Parcel allocates it and sets `size`.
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

/// A module a plugin generated, filled in by `parcel_plugin_link()`, `parcel_plugin_link_entry()`
/// or `parcel_plugin_generate()`. Parcel zero-initializes it, apart from `size`, so leaving it
/// alone generates nothing.
#[repr(C)]
pub struct GeneratedModule {
  /// `sizeof(GeneratedModule)` as Parcel was built. Always the first member.
  pub size: usize,
  /// Whether the plugin generated a module. When false, everything else is ignored, and a linker
  /// leaves the dependency to the next one.
  pub generated: bool,
  /// The module's code, in CommonJS form, as a sequence of parts written with
  /// `parcel_buffer_write()`. Each part is a `PARCEL_CODE_*` byte followed by its payload, with
  /// integers in little-endian byte order. It runs before `exports` are evaluated, or may assign its
  /// own.
  pub code: Buffer,
  /// The module's exports, written with `parcel_buffer_write()`: for each, its name as a `uint32_t`
  /// byte length and UTF-8, then an expression for it as a `uint32_t` byte length and parts, like
  /// `code`. An export named `*` is the whole exports object. These should include every symbol the
  /// dependency requests. An expression that uses `PARCEL_CODE_IMPORT_SYMBOL` is evaluated when the
  /// export is first read.
  pub exports: Buffer,
  /// The module's id in the output, which must be unique and stable between builds. Leave empty
  /// for one Parcel derives from the plugin and what the module was generated for.
  pub id: Buffer,
}

impl_extensible!(
  GeneratedModule,
  min_size = std::mem::offset_of!(GeneratedModule, id) + size_of::<Buffer>()
);

impl Drop for GeneratedModule {
  fn drop(&mut self) {
    parcel_buffer_free(&mut self.code);
    parcel_buffer_free(&mut self.exports);
    parcel_buffer_free(&mut self.id);
  }
}

/// Decodes a generated module's code, checking that every asset and bundle it refers to is in a graph with
/// `asset_count` assets and `bundle_count` bundles.
fn decode_code(
  bytes: &[u8],
  asset_count: usize,
  bundle_count: usize,
) -> Result<GeneratedCode, String> {
  let mut reader = Reader { bytes, offset: 0 };
  // The code being built, and those the open quotes will contain.
  let mut stack = vec![GeneratedCode::default()];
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
      PARCEL_CODE_TEXT => CodePart::Text(reader.text()?.to_owned()),
      PARCEL_CODE_IMPORT_SYMBOL => CodePart::ImportSymbol {
        asset: asset(&mut reader)?,
        name: reader.text()?.into(),
      },
      PARCEL_CODE_REQUIRE => CodePart::Require(asset(&mut reader)?),
      PARCEL_CODE_ASSET_ID => CodePart::AssetId(asset(&mut reader)?),
      PARCEL_CODE_BUNDLE_NAME => CodePart::BundleName(bundle(&mut reader)?),
      PARCEL_CODE_BUNDLE_URL => CodePart::BundleUrl(bundle(&mut reader)?),
      PARCEL_CODE_IMPORT_MAP => {
        let count = reader.u32()?;
        let bundles = (0..count)
          .map(|_| bundle(&mut reader))
          .collect::<Result<Vec<_>, _>>()?;
        CodePart::ImportMap {
          bundles: bundles.into(),
          omit_empty_after: None,
        }
      }
      PARCEL_CODE_QUOTE_START => {
        stack.push(GeneratedCode::default());
        continue;
      }
      PARCEL_CODE_QUOTE_END => {
        if stack.len() < 2 {
          return Err("ends a quote it never started".to_owned());
        }
        CodePart::Quoted(stack.pop().unwrap())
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

/// Decodes a generated module's exports, checking their code like `decode_code`.
fn decode_exports(
  bytes: &[u8],
  asset_count: usize,
  bundle_count: usize,
) -> Result<Vec<(SymbolName, GeneratedCode)>, String> {
  let mut reader = Reader { bytes, offset: 0 };
  let mut exports = Vec::new();
  while !reader.done() {
    let name = reader.text()?;
    let len = reader.u32()? as usize;
    let code = decode_code(reader.bytes(len)?, asset_count, bundle_count)?;
    exports.push((name.into(), code));
  }
  Ok(exports)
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

  /// A byte length, then UTF-8.
  fn text(&mut self) -> Result<&'a str, String> {
    let len = self.u32()? as usize;
    std::str::from_utf8(self.bytes(len)?)
      .map_err(|_| "contains text that isn't valid UTF-8".to_owned())
  }

  fn u64(&mut self) -> Result<u64, String> {
    Ok(u64::from_le_bytes(self.bytes(8)?.try_into().unwrap()))
  }
}

impl CPlugin {
  /// A prefix for the ids of the modules this plugin generates, so two plugins' ids can't collide.
  fn link_id_prefix(&self) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    self.origin.hash(&mut hasher);
    format!("l{:06x}", hasher.finish() & 0xffffff)
  }

  /// Reads what an entry point that generates a module wrote into `result`.
  fn generated_module(
    &self,
    result: &GeneratedModule,
    graph: &CoreBundleGraph,
    generated_for: GeneratedFor,
    default_id: impl FnOnce() -> String,
  ) -> Result<Option<CoreGeneratedModule>, DiagnosticList> {
    if !result.generated {
      return Ok(None);
    }
    let error = |message: String| -> DiagnosticList {
      CoreDiagnostic {
        origin: Some(self.origin.clone()),
        ..CoreDiagnostic::from_message(message)
      }
      .into()
    };
    let bytes = |buffer: &Buffer| {
      if buffer.data.is_null() {
        &[][..]
      } else {
        unsafe { std::slice::from_raw_parts(buffer.data, buffer.len) }
      }
    };
    let asset_count = graph.asset_graph.assets.len();
    let bundle_count = graph.bundles.len();
    let malformed = |message| error(format!("The code {} generated {message}.", self.origin));
    let code = decode_code(bytes(&result.code), asset_count, bundle_count).map_err(malformed)?;
    let exports =
      decode_exports(bytes(&result.exports), asset_count, bundle_count).map_err(malformed)?;
    let id = if result.id.data.is_null() || result.id.len == 0 {
      default_id()
    } else {
      let bytes = unsafe { std::slice::from_raw_parts(result.id.data, result.id.len) };
      if result.id.is_utf8 {
        unsafe { trusted_str(bytes, "A generated module's id") }.to_owned()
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
    Ok(Some(CoreGeneratedModule::from_code(
      id,
      code,
      exports,
      generated_for,
      graph,
    )))
  }

  /// `Resolver::generate`, for a plugin configured as a resolver.
  pub(crate) fn generate_module(
    &self,
    dependency: &CoreGenerateDependency,
    bundle_graph: &CoreBundleGraph,
    options: &ParcelOptions,
  ) -> Result<Option<CoreGeneratedModule>, DiagnosticList> {
    let Some(generate) = self.entry_points.generate else {
      return Ok(None);
    };
    let fs = options.bundle_fs();
    let plugin_context = parcel_core::PluginContext::new(options, &fs);
    let context = OptionsContext::with_plugin(&plugin_context);
    let raw = GenerateDependency {
      size: size_of::<GenerateDependency>(),
      importer: dependency.importer_index.0,
      dependency_index: dependency.dependency_index,
    };
    let mut result = GeneratedModule::default();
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
    self.generated_module(
      &result,
      bundle_graph,
      GeneratedFor::Importer(dependency.importer_index),
      || {
        format!(
          "{}_{}_{}",
          self.link_id_prefix(),
          bundle_graph.asset_id(dependency.importer_index),
          dependency.dependency_index
        )
      },
    )
  }
}

impl parcel_core::Linker for CPlugin {
  fn link(
    &self,
    dependency: &CoreLinkDependency,
    bundle_graph: &CoreBundleGraph,
    options: &ParcelOptions,
  ) -> Result<Option<CoreGeneratedModule>, DiagnosticList> {
    let Some(link) = self.entry_points.link else {
      return Ok(None);
    };
    let fs = options.bundle_fs();
    let plugin_context = parcel_core::PluginContext::new(options, &fs);
    let context = OptionsContext::with_plugin(&plugin_context);
    let raw = LinkDependency {
      size: size_of::<LinkDependency>(),
      importer: dependency.importer_index.0,
      dependency_index: dependency.dependency_index,
      bundle: dependency
        .bundle_index
        .map_or(crate::PARCEL_INVALID_BUNDLE_INDEX, |index| index as usize),
    };
    let mut result = GeneratedModule::default();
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
    self.generated_module(
      &result,
      bundle_graph,
      GeneratedFor::Importer(dependency.importer_index),
      || {
        format!(
          "{}_{}_{}",
          self.link_id_prefix(),
          bundle_graph.asset_id(dependency.importer_index),
          dependency.dependency_index
        )
      },
    )
  }

  fn link_entry(
    &self,
    bundle_index: usize,
    bundle_graph: &CoreBundleGraph,
    options: &ParcelOptions,
  ) -> Result<Option<CoreGeneratedModule>, DiagnosticList> {
    let Some(link_entry) = self.entry_points.link_entry else {
      return Ok(None);
    };
    let fs = options.bundle_fs();
    let plugin_context = parcel_core::PluginContext::new(options, &fs);
    let context = OptionsContext::with_plugin(&plugin_context);
    let mut result = GeneratedModule::default();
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
    self.generated_module(
      &result,
      bundle_graph,
      GeneratedFor::Bundle(bundle_index),
      || {
        format!(
          "{}_e{:x}",
          self.link_id_prefix(),
          bundle_graph.bundles[bundle_index].id
        )
      },
    )
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn text(text: &str) -> Vec<u8> {
    let mut bytes = vec![PARCEL_CODE_TEXT];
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
      asset(PARCEL_CODE_REQUIRE, 1),
      text(";x("),
      vec![PARCEL_CODE_QUOTE_START],
      text("<a href="),
      bundle(PARCEL_CODE_BUNDLE_URL, 2),
      vec![PARCEL_CODE_QUOTE_START],
      asset(PARCEL_CODE_ASSET_ID, 0),
      vec![PARCEL_CODE_QUOTE_END],
      vec![PARCEL_CODE_QUOTE_END],
      text(");"),
    ]
    .concat();
    let code = decode_code(&bytes, 2, 3).unwrap();
    let mut inner = GeneratedCode::default();
    inner.push(CodePart::AssetId(CoreAssetIndex(0)));
    let mut quoted = GeneratedCode::default();
    quoted.push_str("<a href=");
    quoted.push(CodePart::BundleUrl(2));
    quoted.push(CodePart::Quoted(inner));
    let mut expected = GeneratedCode::default();
    expected.push_str("let a=");
    expected.push(CodePart::Require(CoreAssetIndex(1)));
    expected.push_str(";x(");
    expected.push(CodePart::Quoted(quoted));
    expected.push_str(");");
    assert_eq!(code, expected);
  }

  #[test]
  fn decodes_exports() {
    let mut symbol = asset(PARCEL_CODE_IMPORT_SYMBOL, 1);
    symbol.extend_from_slice(&text("add")[1..]);
    let value = [text("log("), symbol, text(")")].concat();
    let mut bytes = text("a-b")[1..].to_vec();
    bytes.extend_from_slice(&(value.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&value);
    let mut expected = GeneratedCode::default();
    expected.push_str("log(");
    expected.push(CodePart::ImportSymbol {
      asset: CoreAssetIndex(1),
      name: "add".into(),
    });
    expected.push_str(")");
    assert_eq!(
      decode_exports(&bytes, 2, 0),
      Ok(vec![("a-b".into(), expected)])
    );
    assert_eq!(decode_exports(&[], 0, 0), Ok(Vec::new()));
    // The export's code is checked, and can't run past its length.
    assert!(decode_exports(&bytes, 1, 0).is_err());
    assert!(decode_exports(&bytes[..bytes.len() - 1], 2, 0).is_err());
  }

  #[test]
  fn decodes_import_maps() {
    let mut bytes = vec![PARCEL_CODE_IMPORT_MAP];
    bytes.extend_from_slice(&2u32.to_le_bytes());
    bytes.extend_from_slice(&0u64.to_le_bytes());
    bytes.extend_from_slice(&1u64.to_le_bytes());
    let code = decode_code(&bytes, 0, 2).unwrap();
    assert_eq!(
      code.parts(),
      &[CodePart::ImportMap {
        bundles: [0, 1].into(),
        omit_empty_after: None
      }]
    );
  }

  #[test]
  fn rejects_malformed_code() {
    let cases: [(&str, Vec<u8>, &str); 7] = [
      (
        "out of range asset",
        asset(PARCEL_CODE_REQUIRE, 5),
        "asset 5",
      ),
      (
        "out of range bundle",
        bundle(PARCEL_CODE_BUNDLE_NAME, 9),
        "bundle 9",
      ),
      (
        "truncated text",
        text("abc")[..6].to_vec(),
        "middle of a part",
      ),
      (
        "truncated index",
        vec![PARCEL_CODE_ASSET_ID, 0],
        "middle of a part",
      ),
      (
        "unbalanced quote",
        vec![PARCEL_CODE_QUOTE_START],
        "never ends",
      ),
      (
        "stray quote end",
        vec![PARCEL_CODE_QUOTE_END],
        "never started",
      ),
      ("unknown kind", vec![200], "kind 200"),
    ];
    for (name, bytes, message) in cases {
      let error = decode_code(&bytes, 2, 2).expect_err(name);
      assert!(error.contains(message), "{name}: {error}");
    }
    let mut invalid_utf8 = vec![PARCEL_CODE_TEXT];
    invalid_utf8.extend_from_slice(&1u32.to_le_bytes());
    invalid_utf8.push(0xff);
    assert!(
      decode_code(&invalid_utf8, 0, 0)
        .unwrap_err()
        .contains("UTF-8")
    );
  }
}
