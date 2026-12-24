use std::{any::Any, borrow::Cow, hash::Hash, sync::Arc};

use xxhash_rust::xxh3::{Xxh3, xxh3_128};

use crate::{
  AssetIndex, Bundle, BundleGraph, Diagnostic, DiagnosticList, FileSystem, ParcelOptions, PathId,
};

#[derive(Hash, PartialEq, Eq, Clone, Debug)]
pub struct ContentType(u128);

impl ContentType {
  pub const fn new(name: &str) -> Self {
    let digest = sha2_const_stable::Sha256::new()
      .update(name.as_bytes())
      .finalize();
    ContentType::from_bytes([
      digest[0], digest[1], digest[3], digest[4], digest[5], digest[6], digest[7], digest[8],
      digest[9], digest[10], digest[11], digest[12], digest[13], digest[14], digest[15],
      digest[16],
    ])
  }

  pub const fn from_bytes(bytes: [u8; 16]) -> Self {
    let id = u128::from_le_bytes(bytes);
    ContentType(id)
  }
}

/// Builds a stable content type id by prefixing the plugin crate's package name.
#[macro_export]
macro_rules! content_type {
  ($name:literal) => {
    const {
      $crate::ContentType::new(concat!(
        "parcel-core.content.v1\0",
        env!("CARGO_PKG_NAME"),
        "\0",
        $name
      ))
    }
  };
}

// Deliberately NOT `std::fmt::Debug`: a Debug supertrait puts every content
// type's full Debug impl in the `dyn Content` vtable, which retains the Debug
// code for the entire embedded AST (the swc AST for JsContent, the
// lightningcss StyleSheet for CssContent — several hundred KiB of formatting
// code the linker otherwise strips).
pub trait Content: Any + Send + Sync {
  /// Reads the content as a byte vector.
  fn read(&self) -> Result<Vec<u8>, Diagnostic>;

  /// Estimates the size in bytes before packaging, minification, and compression.
  /// Buffered content should use its byte length; ASTs should retain the size of
  /// their parser input. Override this fallback to avoid serializing the content.
  fn estimate_size(&self) -> Result<usize, Diagnostic> {
    Ok(self.read()?.len())
  }

  fn read_string(&self) -> Result<Cow<'_, str>, Diagnostic> {
    Ok(Cow::Owned(String::from_utf8(self.read()?)?))
  }

  /// Writes the content to a file.
  fn write(&self, fs: &dyn FileSystem, path: PathId) -> Result<(), Diagnostic> {
    Ok(fs.write(path, &self.read()?)?)
  }

  /// A hash of everything written for this content, used to name content hashed bundles. It must
  /// change whenever any written byte changes, including the source map.
  fn content_hash(&self) -> Result<u128, Diagnostic> {
    Ok(xxh3_128(&self.read()?))
  }

  fn eq(&self, other: &dyn Content) -> bool {
    let a = self.read();
    let b = other.read();
    a == b
  }

  /// Stable id for this content type.
  fn ty(&self) -> ContentType;

  /// Bundles whose names (`Bundle::relative_url` etc.) or inline content
  /// (`get_inline_bundle_content`) `package` may access for `bundle`. Called before packaging,
  /// to order it after the bundles it depends on. This is a contract: it may over-approximate, but
  /// accessing a bundle that isn't listed is an error. Content that overrides `package` must
  /// override this too. The default `package` accesses nothing.
  #[allow(unused_variables)]
  fn bundle_dependencies(&self, bundle_graph: &BundleGraph, bundle: &Bundle) -> Vec<usize> {
    Vec::new()
  }

  /// Inline bundles whose content `package` embeds in `bundle`, through `get_inline_bundle_content`.
  /// These are packaged ahead of `bundle` (once for each directory they're embedded in), so it can
  /// read them without waiting. Unlike `bundle_dependencies`, this shouldn't over-approximate, since
  /// a bundle listed but not embedded is packaged for nothing. Inline bundles not listed are
  /// packaged when `package` asks for them, and only those also in `bundle_dependencies` (which
  /// `package` may access at all) are scheduled.
  ///
  /// Defaults to every inline bundle that the bundle's dependencies resolve to, which is what most
  /// packagers embed.
  fn embedded_bundles(&self, bundle_graph: &BundleGraph, bundle: &Bundle) -> Vec<usize> {
    bundle_graph
      .inline_bundle_dependency_targets(bundle)
      .collect()
  }

  /// Assets outside `bundle` whose content or symbols `package` reads for it, e.g. the class
  /// names of a CSS module that a JS bundle imports. Incremental builds re-package `bundle` when
  /// they change. It may over-approximate, at the cost of re-packaging more often.
  #[allow(unused_variables)]
  fn embedded_assets(&self, bundle_graph: &BundleGraph, bundle: &Bundle) -> Vec<AssetIndex> {
    Vec::new()
  }

  #[allow(unused_variables)]
  fn package(
    &self,
    bundle_graph: &BundleGraph,
    bundle: &Bundle,
    get_inline_bundle_content: &dyn Fn(usize) -> Result<Arc<dyn Content>, DiagnosticList>,
    options: &ParcelOptions,
  ) -> Result<Arc<dyn Content>, DiagnosticList> {
    if bundle.assets.len() != 1 {
      return Err(
        Diagnostic {
          message: "Raw bundles must only contain one asset".into(),
          code_frames: vec![],
          origin: Some("@parcel/package-raw".into()),
          documentation_url: None,
          hints: vec![],
          severity: crate::DiagnosticSeverity::Error,
        }
        .into(),
      );
    }

    Ok(
      bundle_graph
        .asset_graph
        .asset(bundle.assets[0])
        .content
        .clone(),
    )
  }
}

impl std::fmt::Debug for dyn Content {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("<content>")
  }
}

impl dyn Content {
  pub fn downcast_ref<T: 'static>(&self) -> Option<&T> {
    let v = self as &dyn Any;
    v.downcast_ref()
  }
}

impl serde::Serialize for dyn Content {
  fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
  where
    S: serde::Serializer,
  {
    serde_bytes::serialize(
      &self
        .read()
        .map_err(|e| serde::ser::Error::custom(e.to_string()))?,
      serializer,
    )
  }
}

pub struct FileContent {
  path: PathId,
  fs: Arc<dyn FileSystem>,
}

impl FileContent {
  pub fn new(path: PathId, fs: Arc<dyn FileSystem>) -> Self {
    FileContent { path, fs }
  }
}

impl Content for FileContent {
  fn estimate_size(&self) -> Result<usize, Diagnostic> {
    let stat = self
      .fs
      .stat(self.path)
      .ok_or_else(|| std::io::Error::other(format!("Could not stat {:?}", self.path)))?;
    usize::try_from(stat.size).map_err(|_| {
      std::io::Error::other(format!(
        "File size exceeds addressable memory: {:?}",
        self.path
      ))
      .into()
    })
  }

  fn read(&self) -> Result<Vec<u8>, Diagnostic> {
    Ok(self.fs.read(self.path)?)
  }

  fn write(&self, fs: &dyn FileSystem, path: PathId) -> Result<(), Diagnostic> {
    // Use native FS copy so we get copy on write behavior.
    if Arc::as_ptr(&self.fs) == fs {
      Ok(fs.copy(self.path, path)?)
    } else {
      Ok(fs.write(path, &self.read()?)?)
    }
  }

  fn eq(&self, other: &dyn Content) -> bool {
    if let Some(other) = other.downcast_ref::<FileContent>() {
      Arc::ptr_eq(&self.fs, &other.fs) && self.path == other.path
    } else {
      false
    }
  }

  fn content_hash(&self) -> Result<u128, Diagnostic> {
    Ok(xxh3_128(&self.fs.read(self.path)?))
  }

  fn ty(&self) -> ContentType {
    content_type!("FileContent")
  }
}

impl std::fmt::Debug for FileContent {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "FileContent {{ path: {:?} }}", self.path)
  }
}

#[derive(Debug)]
enum Buffer {
  Bytes(Vec<u8>),
  String(String),
}

impl Buffer {
  fn to_vec(&self) -> Vec<u8> {
    match self {
      Buffer::Bytes(v) => v.clone(),
      Buffer::String(v) => v.clone().into_bytes(),
    }
  }

  fn as_bytes(&self) -> &[u8] {
    match self {
      Buffer::Bytes(v) => v.as_slice(),
      Buffer::String(v) => v.as_bytes(),
    }
  }

  fn as_str(&self) -> Result<Cow<'_, str>, Diagnostic> {
    match self {
      Buffer::Bytes(v) => Ok(Cow::Borrowed(std::str::from_utf8(v)?)),
      Buffer::String(v) => Ok(Cow::Borrowed(v.as_str())),
    }
  }
}

#[derive(Debug)]
pub struct BufferContent {
  buf: Buffer,
}

impl BufferContent {
  pub fn new(buf: Vec<u8>) -> Self {
    BufferContent {
      buf: Buffer::Bytes(buf),
    }
  }

  pub fn new_string(string: String) -> Self {
    BufferContent {
      buf: Buffer::String(string),
    }
  }
}

impl Content for BufferContent {
  fn estimate_size(&self) -> Result<usize, Diagnostic> {
    Ok(self.buf.as_bytes().len())
  }

  fn read(&self) -> Result<Vec<u8>, Diagnostic> {
    Ok(self.buf.to_vec())
  }

  fn content_hash(&self) -> Result<u128, Diagnostic> {
    Ok(xxh3_128(self.buf.as_bytes()))
  }

  fn read_string(&self) -> Result<Cow<'_, str>, Diagnostic> {
    self.buf.as_str()
  }

  fn write(&self, fs: &dyn FileSystem, path: PathId) -> Result<(), Diagnostic> {
    Ok(fs.write(path, self.buf.as_bytes())?)
  }

  fn ty(&self) -> ContentType {
    content_type!("BufferContent")
  }
}

#[derive(Debug)]
pub struct ContentWithSourceMap {
  code: Buffer,
  map: Vec<u8>,
}

impl ContentWithSourceMap {
  pub fn new(code: Vec<u8>, map: Vec<u8>) -> Self {
    ContentWithSourceMap {
      code: Buffer::Bytes(code),
      map,
    }
  }

  pub fn new_string(code: String, map: Vec<u8>) -> Self {
    ContentWithSourceMap {
      code: Buffer::String(code),
      map,
    }
  }

  pub fn source_map(&self) -> &[u8] {
    &self.map
  }
}

impl Content for ContentWithSourceMap {
  fn estimate_size(&self) -> Result<usize, Diagnostic> {
    Ok(self.code.as_bytes().len())
  }

  fn read(&self) -> Result<Vec<u8>, Diagnostic> {
    Ok(self.code.to_vec())
  }

  fn content_hash(&self) -> Result<u128, Diagnostic> {
    // The map is written next to the code, so a map-only change (e.g. `sourcesContent`) must not
    // keep the same name.
    let mut hasher = Xxh3::new();
    let code = self.code.as_bytes();
    hasher.update(&(code.len() as u64).to_le_bytes());
    hasher.update(code);
    hasher.update(&self.map);
    Ok(hasher.digest128())
  }

  fn read_string(&self) -> Result<Cow<'_, str>, Diagnostic> {
    self.code.as_str()
  }

  fn write(&self, fs: &dyn FileSystem, path: PathId) -> Result<(), Diagnostic> {
    let map_path = path.add_extension("map");
    let code = self.code.as_bytes();
    match source_mapping_url_comment(path, map_path, code) {
      Some(comment) => fs.write(path, &[code, comment.as_bytes()].concat())?,
      None => fs.write(path, code)?,
    }
    fs.write(map_path, &self.map)?;
    Ok(())
  }

  fn ty(&self) -> ContentType {
    content_type!("ContentWithSourceMap")
  }
}

/// A comment linking the code written to `path` to its source map at `map_path`, if the file type
/// supports one and the code doesn't already end with one.
///
/// It's added when the content is written, after the bundle's name (and so `path`) is known. A
/// content hash can't cover it: the comment contains the name, and the name contains the hash.
pub(crate) fn source_mapping_url_comment(
  path: PathId,
  map_path: PathId,
  code: &[u8],
) -> Option<String> {
  let url = map_path.relative_url(&path);
  let comment = match path.extension()? {
    "js" | "mjs" | "cjs" => format!("//# sourceMappingURL={url}"),
    "css" => format!("/*# sourceMappingURL={url} */"),
    _ => return None,
  };
  // Look for an existing comment in the last few lines only, like tools that read them do.
  let tail = &code[code.len().saturating_sub(4096)..];
  if tail
    .windows(b"# sourceMappingURL=".len())
    .any(|window| window == b"# sourceMappingURL=")
  {
    return None;
  }
  let newline = if code.ends_with(b"\n") { "" } else { "\n" };
  Some(format!("{newline}{comment}\n"))
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::MemoryFileSystem;

  #[test]
  fn source_maps_are_linked_from_the_code_that_uses_them() {
    let fs = MemoryFileSystem::new();
    fs.create_dir(PathId::new(std::path::Path::new("/dist")))
      .unwrap();
    let js = PathId::new(std::path::Path::new("/dist/a-abcd2345.js"));
    ContentWithSourceMap::new_string("a();".into(), b"{}".to_vec())
      .write(&fs, js)
      .unwrap();
    assert_eq!(
      fs.read(js).unwrap(),
      b"a();\n//# sourceMappingURL=a-abcd2345.js.map\n"
    );
    assert_eq!(fs.read(js.add_extension("map")).unwrap(), b"{}");

    let css = PathId::new(std::path::Path::new("/dist/b c.css"));
    ContentWithSourceMap::new_string(".b{}\n".into(), b"{}".to_vec())
      .write(&fs, css)
      .unwrap();
    assert_eq!(
      fs.read(css).unwrap(),
      b".b{}\n/*# sourceMappingURL=b%20c.css.map */\n"
    );

    // An existing comment is kept as is, and other file types get none.
    let existing = PathId::new(std::path::Path::new("/dist/c.js"));
    let code = "c();\n//# sourceMappingURL=other.map\n";
    ContentWithSourceMap::new_string(code.into(), b"{}".to_vec())
      .write(&fs, existing)
      .unwrap();
    assert_eq!(fs.read(existing).unwrap(), code.as_bytes());
    let html = PathId::new(std::path::Path::new("/dist/d.html"));
    ContentWithSourceMap::new_string("<p>".into(), b"{}".to_vec())
      .write(&fs, html)
      .unwrap();
    assert_eq!(fs.read(html).unwrap(), b"<p>");
  }

  #[test]
  fn estimates_count_bytes_and_exclude_source_maps() {
    let contents: Vec<Box<dyn Content>> = vec![
      Box::new(BufferContent::new(vec![0, 255, 128])),
      Box::new(BufferContent::new_string("€".into())),
      Box::new(ContentWithSourceMap::new(vec![0, 255, 128], vec![0; 1000])),
      Box::new(ContentWithSourceMap::new_string("€".into(), vec![0; 1000])),
    ];
    for content in contents {
      assert_eq!(content.estimate_size().unwrap(), 3);
    }
    assert_eq!(BufferContent::new(vec![]).estimate_size().unwrap(), 0);
  }

  #[test]
  fn file_estimates_follow_metadata_changes_and_report_missing_files() {
    let fs = Arc::new(MemoryFileSystem::new());
    let path = PathId::new(&crate::test_utils::path("/file"));
    fs.create_dir_all(path.parent().unwrap()).unwrap();
    let content = FileContent::new(path, fs.clone());
    assert!(content.estimate_size().is_err());
    fs.write(path, b"hello").unwrap();
    assert_eq!(content.estimate_size().unwrap(), 5);
    fs.write(path, b"").unwrap();
    assert_eq!(content.estimate_size().unwrap(), 0);
  }
}
