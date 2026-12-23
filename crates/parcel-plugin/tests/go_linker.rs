mod common;

#[path = "common/linker.rs"]
mod linker;

use std::path::Path;

#[cfg(target_os = "macos")]
const LIB_EXT: &str = "dylib";
#[cfg(target_os = "linux")]
const LIB_EXT: &str = "so";
#[cfg(target_os = "windows")]
const LIB_EXT: &str = "dll";

/// Builds the Go server-function-linker plugin from source and returns the path to the
/// compiled shared library. Returns `None` if Go is not installed.
/// Built once, since the tests run concurrently and would otherwise write the
/// same library at the same time.
fn build_go_linker_plugin() -> Option<std::path::PathBuf> {
  static BUILT: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
  BUILT.get_or_init(build).clone()
}

fn build() -> Option<std::path::PathBuf> {
  if !common::go_available() {
    return None;
  }

  let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
  let plugin_src = manifest_dir.join("../../plugin-go/examples/server-function-linker");

  let tmp = std::env::temp_dir().join("parcel-go-linker-test");
  std::fs::create_dir_all(&tmp).expect("create tmp dir");
  let lib_path = tmp.join(format!("server-function-linker.{}", LIB_EXT));

  let result = std::process::Command::new("go")
    .args([
      "build",
      "-buildmode=c-shared",
      "-o",
      lib_path.to_str().unwrap(),
      ".",
    ])
    .current_dir(&plugin_src)
    .output()
    .expect("spawn go build");

  assert!(
    result.status.success(),
    "go build failed:\nstdout: {}\nstderr: {}",
    String::from_utf8_lossy(&result.stdout),
    String::from_utf8_lossy(&result.stderr),
  );

  Some(lib_path)
}

#[test]
fn test_go_linker_plugin() {
  if let Some(plugin) = build_go_linker_plugin() {
    linker::check_linker(&plugin);
  }
}

#[test]
fn test_go_entry_resolver() {
  if let Some(plugin) = build_go_linker_plugin() {
    linker::check_entry_resolver(&plugin);
  }
}
