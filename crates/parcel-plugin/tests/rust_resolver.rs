mod common;

use std::{path::Path, sync::Arc};

use parcel_core::{BuildOptions, FileSystem, LogLevel, OsFileSystem, OverlayFileSystem, PathId};

#[cfg(target_os = "macos")]
const LIB_EXT: &str = "dylib";
#[cfg(target_os = "linux")]
const LIB_EXT: &str = "so";
#[cfg(target_os = "windows")]
const LIB_EXT: &str = "dll";

const LIB_PREFIX: &str = std::env::consts::DLL_PREFIX;

/// Compiles the Rust custom-resolver example into a cdylib and returns its path. Built once per
/// run: the tests run in parallel, and one would otherwise look for the library while another's
/// build replaces it.
fn build_rust_resolver_plugin() -> std::path::PathBuf {
  static PLUGIN: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
  PLUGIN.get_or_init(build_once).clone()
}

fn build_once() -> std::path::PathBuf {
  let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());

  let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
  let plugin_manifest = manifest_dir.join("../../plugin-rs/examples/custom-resolver/Cargo.toml");

  let target_dir = std::env::temp_dir()
    .join("parcel-rust-resolver-test")
    .join("target");

  let result = std::process::Command::new(&cargo)
    .args([
      "build",
      "--manifest-path",
      plugin_manifest.to_str().unwrap(),
      "--target-dir",
      target_dir.to_str().unwrap(),
    ])
    .output()
    .expect("spawn cargo build");

  assert!(
    result.status.success(),
    "cargo build failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&result.stdout),
    String::from_utf8_lossy(&result.stderr),
  );

  target_dir
    .join("debug")
    .join(format!("{LIB_PREFIX}custom_resolver_rs.{}", LIB_EXT))
}

#[test]
fn test_rust_resolver_plugin() {
  let plugin_path = build_rust_resolver_plugin();

  assert!(
    plugin_path.exists(),
    "built plugin not found at {:?}",
    plugin_path
  );

  let tmp = std::env::temp_dir().join("parcel-rust-resolver-test");
  let parcelrc_path = tmp.join("rust-resolver.parcelrc");
  let parcelrc = format!(
    r#"{{"extends":"@parcel/config-default","resolvers":["./target/debug/{LIB_PREFIX}custom_resolver_rs.{}", "..."]}}"#,
    LIB_EXT
  );
  std::fs::write(&parcelrc_path, &parcelrc).expect("write parcelrc");

  let fixture_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/native-resolver");
  let output_fs = Arc::new(OverlayFileSystem::new());

  let bundle_graph = parcel::build(
    &vec!["index.js".into()],
    BuildOptions {
      cwd: PathId::new(&fixture_dir),
      config: Some(parcelrc_path.to_str().unwrap().to_owned()),
      input_fs: Arc::new(OsFileSystem {}),
      output_fs: output_fs.clone(),
      mode: parcel_core::BuildMode::Development,
      optimize: None,
      content_hash: None,
      env: Default::default(),
      log_level: LogLevel::Verbose,
      source_map: Some(Default::default()),
      dist_dir: None,
      public_url: Default::default(),
      hmr: None,
      reporters: Vec::new(),
    },
  )
  .unwrap_or_else(|e| panic!("parcel build failed: {:?}", e));

  let js_bundle = bundle_graph
    .bundles
    .iter()
    .find(|b| b.ty == parcel_core::AssetType::Js)
    .expect("no JS bundle in output");

  let dist_path = js_bundle.dist_path();
  let content = output_fs.read_to_string(dist_path).expect("read dist file");

  assert!(
    content.contains("Hello from native resolver!"),
    "Expected bundle to contain 'Hello from native resolver!', got:\n{}",
    content
  );
}

/// A native plugin fails with a diagnostic that has several code frames,
/// highlights and hints.
#[test]
fn test_rust_resolver_fails_with_several_code_frames() {
  common::assert_resolver_fails_with_several_code_frames(&build_rust_resolver_plugin());
}

/// A native plugin logs a warning with several code frames without failing.
#[test]
fn test_rust_resolver_logs_a_warning_with_several_code_frames() {
  common::assert_resolver_logs_a_warning_with_several_code_frames(&build_rust_resolver_plugin());
}

/// A resolver that generates a module from a glob: the module comes from its code rather than
/// the file it names, and creating or deleting a file that matches the glob resolves it again.
#[test]
fn test_rust_resolver_generates_code_from_a_glob() {
  let plugin_path = build_rust_resolver_plugin();

  let project =
    std::env::temp_dir().join(format!("parcel-rust-resolver-glob-{}", std::process::id()));
  let _ = std::fs::remove_dir_all(&project);
  std::fs::create_dir_all(project.join("items")).unwrap();
  // Anchors the project root here.
  std::fs::write(project.join("yarn.lock"), "").unwrap();
  std::fs::write(
    project.join(".parcelrc"),
    format!(
      r#"{{"extends":"@parcel/config-default","resolvers":[{:?}, "..."]}}"#,
      plugin_path.to_str().unwrap()
    ),
  )
  .unwrap();
  std::fs::write(
    project.join("index.js"),
    "import list from 'custom-list:items';\nexport default list;\n",
  )
  .unwrap();
  std::fs::write(project.join("items/a.js"), "").unwrap();

  let output_fs = Arc::new(OverlayFileSystem::new());
  let mut parcel = parcel::make_parcel(
    &vec!["index.js".into()],
    BuildOptions {
      cwd: PathId::new(&project),
      config: None,
      input_fs: Arc::new(OsFileSystem {}),
      output_fs: output_fs.clone(),
      mode: parcel_core::BuildMode::Development,
      optimize: None,
      content_hash: None,
      env: Default::default(),
      log_level: LogLevel::Verbose,
      source_map: None,
      dist_dir: None,
      public_url: Default::default(),
      hmr: None,
      reporters: Vec::new(),
    },
  )
  .unwrap_or_else(|e| panic!("could not create Parcel: {e:?}"));

  // The names the generated module lists, in the bundle's output.
  let listed = |bundle_graph: &parcel_core::BundleGraph| {
    let bundle = bundle_graph
      .bundles
      .iter()
      .find(|b| b.ty == parcel_core::AssetType::Js)
      .expect("no JS bundle in output");
    let output = output_fs.read_to_string(bundle.dist_path()).unwrap();
    ["a.js", "b.js"]
      .into_iter()
      .filter(|name| output.contains(&format!("{name:?}")))
      .collect::<Vec<_>>()
  };

  let result = parcel
    .build()
    .unwrap_or_else(|e| panic!("build failed: {e:?}"));
  assert_eq!(listed(&result), ["a.js"]);

  let b = project.join("items/b.js");
  std::fs::write(&b, "").unwrap();
  let invalidated = parcel.invalidate(&[], &[PathId::new(&b)], &[]).unwrap();
  assert!(
    invalidated.needs_rebuild(),
    "creating a match should rebuild"
  );
  let result = parcel
    .build_with_changes()
    .unwrap_or_else(|e| panic!("rebuild failed: {e:?}"));
  assert_eq!(listed(&result.bundle_graph), ["a.js", "b.js"]);

  let a = project.join("items/a.js");
  std::fs::remove_file(&a).unwrap();
  let invalidated = parcel
    .invalidate(&[PathId::new(&a)], &[], &[PathId::new(&a)])
    .unwrap();
  assert!(
    invalidated.needs_rebuild(),
    "deleting a match should rebuild"
  );
  let result = parcel
    .build_with_changes()
    .unwrap_or_else(|e| panic!("rebuild failed: {e:?}"));
  assert_eq!(listed(&result.bundle_graph), ["b.js"]);

  let _ = std::fs::remove_dir_all(&project);
}
