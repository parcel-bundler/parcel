//! Tests that run built files with Node itself, for what depends on how it loads each of them.
#![cfg(unix)]
use std::{fs, path::Path, process::Command};

/// A CommonJS server loads React client bundles, which are ES modules, to render them. The first
/// bundle to load provides the runtime for the rest, so a client bundle's must be able to require
/// built-in modules, and other bundles, for server code.
#[test]
fn commonjs_servers_load_client_bundles_first() {
  for optimize in ["--optimize", "--no-optimize"] {
    let dir = std::env::temp_dir().join(format!(
      "parcel-node-output-{}{optimize}",
      std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    // For `@parcel/rsc`.
    let node_modules = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../node_modules");
    std::os::unix::fs::symlink(node_modules, dir.join("node_modules")).unwrap();
    for (file, code) in [
      (
        "package.json",
        r#"{"private": true, "targets": {"default": {"context": "node", "conditions": ["react-server"]}}}"#,
      ),
      (
        "index.js",
        "import {client} from './client' with {env: 'react-client'};
import {basename} from 'node:path';
import('./lazy').then(async ({server}) => console.log(client, basename('/a/b'), await server()));",
      ),
      ("client.js", "export const client = 'client';"),
      (
        "lazy.js",
        "export const server = () => import('./nested').then(({name}) => name);",
      ),
      (
        "nested.js",
        "import {posix} from 'node:path'; export const name = posix.basename('/c/d');",
      ),
    ] {
      fs::write(dir.join(file), code).unwrap();
    }

    let output = Command::new(env!("CARGO_BIN_EXE_parcel"))
      .args(["build", "index.js", optimize])
      .current_dir(&dir)
      .output()
      .unwrap();
    assert!(output.status.success(), "{output:?}");

    let output = Command::new("node")
      .arg("dist/index.js")
      .current_dir(&dir)
      .output()
      .unwrap();
    assert_eq!(
      String::from_utf8_lossy(&output.stdout).trim(),
      "client b d",
      "{}",
      String::from_utf8_lossy(&output.stderr)
    );
    let _ = fs::remove_dir_all(&dir);
  }
}
