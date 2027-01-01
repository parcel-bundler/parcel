//! Regression test for https://github.com/parcel-bundler/parcel/issues/10417
//!
//! Retargeting a symlinked import between incremental builds must not serve a stale bundle.

#![cfg(unix)]

use std::{
  collections::HashMap,
  fs,
  path::{Path, PathBuf},
  sync::Arc,
  thread,
  time::Duration,
};

use parcel::make_parcel;
use parcel_core::{BuildMode, BuildOptions, LogLevel, OsFileSystem, PathId};

fn setup_project() -> PathBuf {
  let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
    .parent()
    .unwrap()
    .parent()
    .unwrap();
  let dir = std::env::temp_dir().join(format!(
    "parcel-symlink-cache-{}-{}",
    std::process::id(),
    std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .unwrap()
      .as_nanos()
  ));
  let _ = fs::remove_dir_all(&dir);
  fs::create_dir_all(dir.join("src")).unwrap();
  fs::create_dir_all(dir.join("ext")).unwrap();
  std::os::unix::fs::symlink(workspace.join("node_modules"), dir.join("node_modules")).unwrap();
  fs::write(
    dir.join("package.json"),
    r#"{
  "name": "parcel-symlink-cache-test",
  "private": true,
  "targets": {
    "default": { "context": "node" }
  }
}"#,
  )
  .unwrap();
  fs::write(dir.join("ext/a.js"), "module.exports = 'A';").unwrap();
  fs::write(dir.join("ext/b.js"), "module.exports = 'B_LONGER_PAYLOAD';").unwrap();
  fs::write(dir.join("src/index.js"), "console.log(require('./link'));").unwrap();
  std::os::unix::fs::symlink("../ext/a.js", dir.join("src/link.js")).unwrap();
  dir
}

fn build_options(cwd: &Path) -> BuildOptions {
  BuildOptions {
    mode: BuildMode::Production,
    optimize: Some(false),
    content_hash: None,
    source_map: None,
    env: HashMap::from([("NODE_ENV".into(), "test".into())]),
    log_level: LogLevel::Error,
    input_fs: Arc::new(OsFileSystem {}),
    output_fs: Arc::new(OsFileSystem {}),
    config: None,
    cwd: PathId::new(cwd),
    dist_dir: None,
    public_url: Default::default(),
    hmr: None,
    reporters: Vec::new(),
  }
}

fn entry_bundle_output(graph: &parcel_core::BundleGraph<'_>) -> String {
  let bundle = graph
    .bundles
    .iter()
    .find(|bundle| bundle.flags.contains(parcel_core::BundleFlags::ENTRY))
    .expect("no entry bundle");
  let path = bundle.dist_path();
  path.with_path(|p| {
    fs::read_to_string(p).unwrap_or_else(|e| panic!("failed to read bundle at {:?}: {e}", p))
  })
}

#[test]
fn retargeting_symlinked_import_rebuilds_between_cached_builds() {
  let dir = setup_project();
  let options = build_options(&dir);
  let entries = vec!["src/index.js".to_string()];

  let mut parcel = make_parcel(&entries, options).expect("Parcel::new failed");
  let graph = parcel.build().expect("first build failed");
  let first = entry_bundle_output(&graph);
  assert!(
    first.contains("'A'"),
    "first build should resolve symlink to a.js, got: {first}"
  );

  // Simulate the reproducer: wait, then replace the symlink with a new target.
  thread::sleep(Duration::from_millis(1200));
  fs::remove_file(dir.join("src/link.js")).unwrap();
  std::os::unix::fs::symlink("../ext/b.js", dir.join("src/link.js")).unwrap();

  // Second build reuses the same Parcel and its warm metadata / asset graph cache,
  // like a subsequent `parcel build` with `.parcel-cache` and no config invalidation.
  let graph = parcel.build().expect("second cached build should succeed");
  let second = entry_bundle_output(&graph);
  assert!(
    second.contains("B_LONGER_PAYLOAD"),
    "cached build after retargeting symlink must resolve to b.js, got: {second}"
  );

  let _ = fs::remove_dir_all(&dir);
}
