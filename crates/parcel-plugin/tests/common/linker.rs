//! What the SDKs' server-function-linker examples do in a build, so each SDK's is held to the same
//! output.

use std::{path::Path, sync::Arc};

use parcel_core::{BuildOptions, FileSystem, LogLevel, OsFileSystem, OverlayFileSystem, PathId};

/// A native linker's generated modules get asset ids, bundle URLs and quoted code filled in, with the
/// example built as the library `plugin`.
pub fn check_linker(plugin: &Path) {
  let plugin_name = plugin.file_name().unwrap().to_str().unwrap();
  let parcelrc_path = plugin.with_extension("check_linker.parcelrc");
  let parcelrc = r#"{"extends":"@parcel/config-default","resolvers":["PLUGIN", "..."],"transformers":{"*.server.js":["PLUGIN", "..."]},"linkers":["PLUGIN", "..."]}"#.replace("PLUGIN", &format!("./{plugin_name}"));
  std::fs::write(&parcelrc_path, parcelrc).expect("write parcelrc");

  let fixture_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/native-linker");
  let output_fs = Arc::new(OverlayFileSystem::new());
  let bundle_graph = parcel::build(
    &vec!["index.js".into()],
    BuildOptions {
      cwd: PathId::new(&fixture_dir),
      config: Some(parcelrc_path.to_string_lossy().into_owned()),
      input_fs: Arc::new(OsFileSystem {}),
      output_fs: output_fs.clone(),
      mode: parcel_core::BuildMode::Development,
      optimize: None,
      content_hash: None,
      env: Default::default(),
      log_level: LogLevel::Error,
      source_map: None,
      dist_dir: None,
      public_url: Default::default(),
      hmr: None,
      reporters: Vec::new(),
    },
  )
  .unwrap_or_else(|error| panic!("parcel build failed: {:?}", error));

  let entry = bundle_graph
    .bundles
    .iter()
    .find(|bundle| bundle.name() == "index.js")
    .expect("no entry bundle in output");
  let page = bundle_graph
    .bundles
    .iter()
    .find(|bundle| bundle.name().starts_with("about"))
    .expect("no page bundle in output");
  let math = bundle_graph
    .asset_graph
    .assets
    .iter()
    .position(|asset| {
      asset
        .loc
        .url
        .to_file_path()
        .is_ok_and(|path| path.to_path_buf().ends_with("math.server.js"))
    })
    .map(|index| {
      bundle_graph
        .asset_id(parcel_core::AssetIndex(index as u32))
        .to_owned()
    })
    .expect("no math.server.js asset");

  let code = output_fs
    .read_to_string(entry.dist_path())
    .expect("entry bundle was not written");
  for export in ["add", "sum"] {
    assert!(
      code.contains(&format!(
        r#"exports,"{export}",{{enumerable:true,configurable:true,get:()=>{{let value={{id: "{math}", name: "add", call: (...args) => (0,$parcel$import"#
      )),
      "server function reference {export} missing from:\n{code}"
    );
  }
  assert!(
    code.contains(r#"exports,"half",{enumerable:true,get:()=>(0,$parcel$import"#),
    "passed through symbol missing from:\n{code}"
  );
  assert!(
    !code.contains(r#"exports,"unused""#),
    "unused export was linked:\n{code}"
  );
  let url = page.absolute_url();
  assert!(
    code.contains(&format!(r#"url: "{url}","#)),
    "page URL missing from:\n{code}"
  );
  assert!(
    code.contains(&format!(
      r#"preload: "<link rel=\"modulepreload\" href=\"{url}\">","#
    )),
    "quoted preload tag missing from:\n{code}"
  );
  // A dependency the plugin resolved as generated gets the module it generated.
  assert!(
    code.contains(&format!(r#"exports.pages = ["{url}"];"#)),
    "generated pages module missing from:\n{code}"
  );
  // The transformer's tag reaches the linker: the server module is found by it.
  assert!(
    code.contains(r#"exports.serverModules = ["math"];"#),
    "tagged server modules missing from:\n{code}"
  );
}

/// A native entry resolver resolves the project directory to the entries it describes, generating
/// one the project doesn't have, with targets filled in from what it sets and the defaults.
pub fn check_entry_resolver(plugin: &Path) {
  let plugin_name = plugin.file_name().unwrap().to_str().unwrap();
  let parcelrc_path = plugin.with_extension("check_entry_resolver.parcelrc");
  let parcelrc = r#"{"extends":"@parcel/config-default","entryResolvers":["PLUGIN", "..."]}"#
    .replace("PLUGIN", &format!("./{plugin_name}"));
  std::fs::write(&parcelrc_path, parcelrc).expect("write parcelrc");

  let fixture_dir =
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/native-entry-resolver");
  let fixture_dir = PathId::new(&fixture_dir).to_path_buf();
  let output_fs = Arc::new(OverlayFileSystem::new());
  let bundle_graph = parcel::build(
    &vec![".".into()],
    BuildOptions {
      cwd: PathId::new(&fixture_dir),
      config: Some(parcelrc_path.to_string_lossy().into_owned()),
      input_fs: Arc::new(OsFileSystem {}),
      output_fs: output_fs.clone(),
      mode: parcel_core::BuildMode::Development,
      optimize: None,
      content_hash: None,
      env: Default::default(),
      log_level: LogLevel::Error,
      source_map: None,
      dist_dir: None,
      public_url: "/".into(),
      hmr: None,
      reporters: Vec::new(),
    },
  )
  .unwrap_or_else(|error| panic!("parcel build failed: {:?}", error));

  let bundle = |environment| {
    bundle_graph
      .bundles
      .iter()
      .find(|bundle| bundle.target.environment == environment)
      .unwrap_or_else(|| panic!("no {environment:?} bundle"))
  };

  let client = bundle(parcel_core::Environment::Browser);
  assert_eq!(client.target.environment, parcel_core::Environment::Browser);
  assert_eq!(client.target.public_url, "/static/");

  let server = bundle(parcel_core::Environment::Node);
  assert_eq!(server.target.environment, parcel_core::Environment::Node);
  assert_eq!(
    server.target.output_format,
    parcel_core::OutputFormat::Commonjs
  );
  assert_eq!(server.target.engines.node.map(|v| v.major()), Some(18));
  // Inherited from the build.
  assert_eq!(server.target.public_url, "/");

  let code = output_fs
    .read_to_string(server.dist_path())
    .expect("server bundle was not written");
  assert!(
    code.contains("generated server"),
    "generated server entry missing from:\n{code}"
  );

  // The plugin generated the manifest from the finished build, with the client bundle's name.
  let manifest = output_fs
    .read_to_string(client.target.dist_dir.child("manifest.json"))
    .expect("manifest was not written");
  assert_eq!(
    manifest,
    format!(r#"{{"name": "app", "client": "{}"}}"#, client.name())
  );
}
