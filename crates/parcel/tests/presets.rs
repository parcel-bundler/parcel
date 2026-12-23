//! A framework distributed as a preset: a config in its package naming its plugins, which an app
//! extends with options, `"extends": {"plugin": "preset", "config": {...options}}`.
#[path = "../../core/tests/support/mod.rs"]
mod test_utils;

use std::{path::Path, sync::Arc};

use parcel_core::{
  BuildMode, BuildOptions, DiagnosticList, FileSystem, LogLevel, MemoryFileSystem, PathId,
};

fn path_id(path: &Path) -> PathId {
  PathId::new(&test_utils::path(path.to_str().unwrap()))
}

/// A transformer that appends a comment with its config, as JSON, labelled `name`.
fn transformer(name: &str) -> String {
  format!(
    r#"
    module.exports = {{[Symbol.for('parcel.plugin.v3.transformer')]: {{
      transform({{asset, config}}) {{
        asset.setCode(asset.getCode() + '\n// {name}: ' + JSON.stringify(config ?? null));
        return [asset];
      }}
    }}}};
  "#
  )
}

/// `parcel-preset-framework`, whose preset names its own transformer (with its entry's config), a
/// relative one, and another package's.
fn files(parcelrc: &str) -> Vec<(&'static str, String)> {
  vec![
    ("package.json", "{}".into()),
    ("index.js", "module.exports = 1;".into()),
    (".parcelrc", parcelrc.into()),
    (
      "node_modules/parcel-preset-framework/package.json",
      r#"{"name": "parcel-preset-framework", "version": "1.0.0", "exports": {"./parcelrc": "./parcelrc.json", "./transformer": "./transformer.js", "./local": "./local.js"}}"#.into(),
    ),
    (
      "node_modules/parcel-preset-framework/parcelrc.json",
      r#"{
        "extends": "@parcel/config-default",
        "transformers": {
          "*.js": [
            {"plugin": "parcel-preset-framework/transformer", "config": {"glob": "*.js", "routes": "src/routes"}},
            "./local.js",
            "parcel-transformer-other",
            "..."
          ]
        }
      }"#
      .into(),
    ),
    ("node_modules/parcel-preset-framework/transformer.js", transformer("own")),
    ("node_modules/parcel-preset-framework/local.js", transformer("local")),
    (
      "node_modules/parcel-transformer-other/package.json",
      r#"{"name": "parcel-transformer-other", "version": "1.0.0", "main": "index.js"}"#.into(),
    ),
    ("node_modules/parcel-transformer-other/index.js", transformer("other")),
  ]
}

/// Builds `/project/index.js` with `parcelrc`, returning the output.
fn build(parcelrc: &str) -> Result<String, DiagnosticList> {
  let input = Arc::new(MemoryFileSystem::new());
  for (file, code) in files(parcelrc) {
    let path = Path::new("/project").join(file);
    input
      .create_dir_all(path_id(path.parent().unwrap()))
      .unwrap();
    input.write(path_id(&path), &code.into_bytes()).unwrap();
  }
  let output = Arc::new(MemoryFileSystem::new());
  parcel::build(
    &vec!["/project/index.js".into()],
    BuildOptions {
      mode: BuildMode::Development,
      optimize: None,
      content_hash: None,
      source_map: None,
      env: Default::default(),
      log_level: LogLevel::Error,
      input_fs: input,
      output_fs: output.clone(),
      config: None,
      cwd: path_id(Path::new("/project")),
      dist_dir: None,
      public_url: "/".into(),
      hmr: None,
      reporters: vec![],
    },
  )?;
  Ok(
    output
      .read_to_string(path_id(Path::new("/project/dist/index.js")))
      .unwrap(),
  )
}

/// The comments the transformers appended, in order.
fn comments(output: &str) -> Vec<&str> {
  output
    .lines()
    .filter_map(|line| line.split_once("// ").map(|(_, comment)| comment))
    .filter(|line| {
      ["own:", "local:", "other:"]
        .iter()
        .any(|label| line.starts_with(label))
    })
    .collect()
}

#[test]
fn a_preset_s_own_plugins_get_the_options_it_is_extended_with() {
  let output = build(
    r#"{"extends": {"plugin": "parcel-preset-framework/parcelrc", "config": {"routes": "app/routes", "prerender": true}}}"#,
  )
  .unwrap();
  assert_eq!(
    comments(&output),
    [
      // Over the entry's own config.
      r#"own: {"glob":"*.js","routes":"app/routes","prerender":true}"#,
      r#"local: {"routes":"app/routes","prerender":true}"#,
      // Another package's plugin, which the preset names, doesn't.
      "other: null",
    ]
  );
}

#[test]
fn a_preset_extended_without_options_gives_its_entries_configs() {
  let output = build(r#"{"extends": ["parcel-preset-framework/parcelrc"]}"#).unwrap();
  assert_eq!(
    comments(&output),
    [
      r#"own: {"glob":"*.js","routes":"src/routes"}"#,
      "local: null",
      "other: null",
    ]
  );
}
