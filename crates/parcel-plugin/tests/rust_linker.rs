#[path = "common/linker.rs"]
mod linker;

use std::path::Path;

#[cfg(target_os = "macos")]
const LIB_EXT: &str = "dylib";
#[cfg(target_os = "linux")]
const LIB_EXT: &str = "so";
#[cfg(target_os = "windows")]
const LIB_EXT: &str = "dll";

const LIB_PREFIX: &str = std::env::consts::DLL_PREFIX;

fn build_rust_linker_plugin() -> std::path::PathBuf {
  let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
  let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
  let plugin_manifest =
    manifest_dir.join("../../plugin-rs/examples/server-function-linker/Cargo.toml");
  let target_dir = std::env::temp_dir()
    .join("parcel-rust-linker-test")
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
    .join(format!("{LIB_PREFIX}server_function_linker_rs.{LIB_EXT}"))
}

#[test]
fn test_rust_linker_plugin() {
  linker::check_linker(&build_rust_linker_plugin());
}

#[test]
fn test_rust_entry_resolver() {
  linker::check_entry_resolver(&build_rust_linker_plugin());
}
