//! A framework distributed as a preset: a config in its package naming its plugins, which an app
//! extends with options, `"extends": {"preset": "my-preset", "config": {...options}}`.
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
            {"plugin": "parcel-preset-framework/transformer", "config": {"glob": "*.js", "routes": "src/routes"}, "configBindings": {"/routes": "/routes", "/prerender": "/prerender"}},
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
  build_with(parcelrc, "{}")
}

/// Builds with `wrapper` as the config of another preset, `parcel-preset-wrapper`.
fn build_with(parcelrc: &str, wrapper: &str) -> Result<String, DiagnosticList> {
  let input = Arc::new(MemoryFileSystem::new());
  let mut files = files(parcelrc);
  files.extend([
    (
      "node_modules/parcel-preset-wrapper/package.json",
      r#"{"name": "parcel-preset-wrapper", "version": "1.0.0", "exports": {"./*": "./*"}}"#.into(),
    ),
    (
      "node_modules/parcel-preset-wrapper/parcelrc.json",
      wrapper.into(),
    ),
    (
      "node_modules/parcel-preset-wrapper/own.js",
      transformer("own"),
    ),
  ]);
  for (file, code) in files {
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
fn a_preset_s_plugins_only_get_the_options_bound_to_them() {
  let output = build(
    r#"{"extends": {"preset": "parcel-preset-framework/parcelrc", "config": {"routes": "app/routes", "prerender": true}}}"#,
  )
  .unwrap();
  assert_eq!(
    comments(&output),
    [
      // Over the entry's own config.
      r#"own: {"glob":"*.js","routes":"app/routes","prerender":true}"#,
      // Even one from the preset's own package.
      "local: null",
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

const OTHER: &str = r#"{
  "extends": "@parcel/config-default",
  "transformers": {
    "*.js": [
      {
        "plugin": "parcel-transformer-other",
        "config": {"literal": "/level", "level": "default", "nested": {"kept": 1}},
        "configBindings": {"/level": "/level", "/nested/value": "/a~1b/0", "/new/field": "/flag"}
      },
      "..."
    ]
  }
}"#;

#[test]
fn bindings_give_options_to_another_package_s_plugin() {
  let output = build_with(
    r#"{"extends": {"preset": "parcel-preset-wrapper/parcelrc.json", "config": {"level": "high", "a/b": ["first"], "flag": false, "unbound": 1}}}"#,
    OTHER,
  )
  .unwrap();
  assert_eq!(
    comments(&output),
    [
      r#"other: {"literal":"/level","level":"high","nested":{"kept":1,"value":"first"},"new":{"field":false}}"#
    ]
  );
}

#[test]
fn a_binding_to_a_missing_option_keeps_the_default() {
  let expected = r#"other: {"literal":"/level","level":"default","nested":{"kept":1}}"#;
  for parcelrc in [
    r#"{"extends": "parcel-preset-wrapper/parcelrc.json"}"#,
    r#"{"extends": {"preset": "parcel-preset-wrapper/parcelrc.json", "config": {}}}"#,
  ] {
    assert_eq!(comments(&build_with(parcelrc, OTHER).unwrap()), [expected]);
  }
}

#[test]
fn a_preset_binds_options_of_a_preset_it_extends() {
  let output = build_with(
    r#"{"extends": {"preset": "parcel-preset-wrapper/parcelrc.json", "config": {"app": {"dir": "pages"}}}}"#,
    r#"{
      "extends": {
        "preset": "parcel-preset-framework/parcelrc",
        "config": {"prerender": true},
        "configBindings": {"/routes": "/app/dir"}
      }
    }"#,
  )
  .unwrap();
  assert_eq!(
    comments(&output),
    [
      r#"own: {"glob":"*.js","routes":"pages","prerender":true}"#,
      "local: null",
      "other: null",
    ]
  );
}

#[test]
fn a_preset_passes_all_of_its_options_to_a_preset_it_extends() {
  let output = build_with(
    r#"{"extends": {"preset": "parcel-preset-wrapper/parcelrc.json", "config": {"routes": "pages", "prerender": true}}}"#,
    r#"{
      "extends": [
        {"preset": "parcel-preset-framework/parcelrc", "configBindings": {"": ""}}
      ]
    }"#,
  )
  .unwrap();
  assert_eq!(
    comments(&output),
    [
      r#"own: {"glob":"*.js","routes":"pages","prerender":true}"#,
      "local: null",
      "other: null",
    ]
  );
}

#[test]
fn a_binding_can_give_a_plugin_all_of_the_options() {
  let build = |bindings: &str| {
    let wrapper = format!(
      r#"{{
        "extends": "@parcel/config-default",
        "transformers": {{"*.js": [{{"plugin": "./own.js", "configBindings": {bindings}}}, "..."]}}
      }}"#
    );
    build_with(
      r#"{"extends": {"preset": "parcel-preset-wrapper/parcelrc.json", "config": {"a": 1, "b": 2}}}"#,
      &wrapper,
    )
    .unwrap()
  };
  assert_eq!(
    comments(&build(r#"{"/only": "/a"}"#)),
    [r#"own: {"only":1}"#]
  );
  assert_eq!(comments(&build(r#"{"": ""}"#)), [r#"own: {"a":1,"b":2}"#]);
}

#[test]
fn invalid_bindings_are_errors() {
  for (binding, message) in [
    (
      r#""level": "/level""#,
      r#"Invalid binding "level" in `configBindings` of parcel-transformer-other: expected a JSON Pointer, e.g. "/level""#,
    ),
    (
      r#""/name/field": "/level""#,
      r#"Cannot bind "/name/field": `config` has no such field"#,
    ),
  ] {
    let wrapper = format!(
      r#"{{
        "extends": "@parcel/config-default",
        "transformers": {{
          "*.js": [{{"plugin": "parcel-transformer-other", "config": {{"name": "x"}}, "configBindings": {{{binding}}}}}, "..."]
        }}
      }}"#
    );
    let errors = build_with(
      r#"{"extends": {"preset": "parcel-preset-wrapper/parcelrc.json", "config": {"level": 1}}}"#,
      &wrapper,
    )
    .unwrap_err();
    assert_eq!(errors.0.len(), 1);
    assert_eq!(errors.0[0].message, message);
  }
}
