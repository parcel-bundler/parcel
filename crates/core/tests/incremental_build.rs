//! Integration tests for `parcel_core` covering full and incremental builds.
//!
//! These tests exercise the whole pipeline (`Parcel::new` → `build` → `bundle`/package)
//! against an in-memory file system using a set of reusable mock plugins defined in the
//! `mock` module. The mock plugins implement a tiny made-up "language":
//!
//! * A line `@import ./foo.js` declares a synchronous dependency.
//! * A line `@async ./foo.js` declares an async (separate-bundle) dependency.
//! * A line `@undeclared` makes the bundle's content access names it did not declare.
//! * Every other line is treated as code and passed through verbatim.
//!
//! This is enough to build interesting asset/bundle graphs and to verify that incremental
//! rebuilds re-package only the bundles affected by a changed file.

use std::{
  path::{Path, PathBuf},
  sync::Arc,
};

mod mock;

use mock::{
  MOCK_CONFIG, MockPluginFactory, MockReporter, RecordingFileSystem, build_options, write_file,
};
use parcel_core::{
  Diagnostic, FactoryBuilder, FileSystem, LogLevel, MemoryFileSystem, Parcel, PathId,
  PluginFactory, Reporter,
};

/// Builds a `Parcel` over an in-memory project containing `files`, using `entries`.
/// Returns the `Parcel`, the input file system (to mutate for incremental tests) and the
/// recording output file system (to inspect which bundles were written).
fn setup(
  files: &[(&str, &str)],
  entries: &[&str],
) -> (Parcel, Arc<MemoryFileSystem>, Arc<RecordingFileSystem>) {
  setup_with_reporter(files, entries, None)
}

/// As [`setup`], with a reporter installed. Passing `None` leaves the build with
/// no reporters at all, which is what every other test here wants.
fn setup_with_reporter(
  files: &[(&str, &str)],
  entries: &[&str],
  reporter: Option<Arc<dyn Reporter>>,
) -> (Parcel, Arc<MemoryFileSystem>, Arc<RecordingFileSystem>) {
  setup_with_options(files, entries, reporter, |_| {})
}

/// As [`setup_with_reporter`], adjusting the build options first.
fn setup_with_options(
  files: &[(&str, &str)],
  entries: &[&str],
  reporter: Option<Arc<dyn Reporter>>,
  configure: impl FnOnce(&mut parcel_core::BuildOptions),
) -> (Parcel, Arc<MemoryFileSystem>, Arc<RecordingFileSystem>) {
  let input_fs = Arc::new(MemoryFileSystem::new());
  for (path, contents) in files {
    write_file(&input_fs, path, contents);
  }

  let output_fs = Arc::new(RecordingFileSystem::new());
  let mut options = build_options(input_fs.clone(), output_fs.clone());
  configure(&mut options);

  let entries: Vec<String> = entries.iter().map(|e| e.to_string()).collect();
  let make_factory: Arc<FactoryBuilder> = Arc::new(move |_fs| {
    Box::new(MockPluginFactory {
      reporter: reporter.clone(),
    }) as Box<dyn PluginFactory>
  });
  let parcel = Parcel::new(&entries, options, make_factory).expect("Parcel::new failed");
  (parcel, input_fs, output_fs)
}

/// Reads an output bundle as a string. Bundle paths are under `/project/dist/`.
fn read_dist(output_fs: &RecordingFileSystem, name: &str) -> String {
  let path = PathBuf::from(format!("/project/dist/{}", name));
  let bytes = output_fs
    .read(mock::test_path_id(&path))
    .unwrap_or_else(|e| panic!("could not read dist/{}: {}", name, e));
  String::from_utf8(bytes).unwrap()
}

/// Sorts and returns the set of dist file names written since the last `take_writes`.
fn written_names(output_fs: &RecordingFileSystem) -> Vec<String> {
  let mut names: Vec<String> = output_fs
    .take_writes()
    .into_iter()
    .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
    .collect();
  names.sort();
  names
}

// ---------------------------------------------------------------------------
// Full build tests
// ---------------------------------------------------------------------------

#[test]
fn full_build_single_bundle() {
  let (mut parcel, _input, output) = setup(
    &[
      (
        "/project/index.js",
        "@import ./foo.js\n@import ./bar.js\nconsole.log('index')",
      ),
      ("/project/foo.js", "console.log('foo')"),
      ("/project/bar.js", "console.log('bar')"),
    ],
    &["/project/index.js"],
  );

  let bundle_graph = parcel.build().expect("build failed");

  // A single entry with only sync deps produces one bundle.
  assert_eq!(bundle_graph.bundles.len(), 1);

  // The bundle contains the entry plus both of its synchronous dependencies.
  let bundle = &bundle_graph.bundles[0];
  let name = bundle.dist_path.unwrap();
  assert_eq!(name.file_name(), "index.js");
  assert_eq!(bundle.assets.len(), 3);

  // The packaged output concatenates each asset's transformed code (directives stripped).
  let out = read_dist(&output, "index.js");
  assert!(out.contains("console.log('index')"), "got: {out}");
  assert!(out.contains("console.log('foo')"), "got: {out}");
  assert!(out.contains("console.log('bar')"), "got: {out}");
  assert!(
    !out.contains("@import"),
    "directives should be stripped: {out}"
  );

  // Exactly one file was written on the initial build.
  assert_eq!(written_names(&output), vec!["index.js"]);
}

#[test]
fn full_build_write_failure_returns_diagnostic_error() {
  // If the output file system fails to write a bundle (e.g. permissions, ENOSPC, read-only dist
  // dir), `build()` must return an `Err(DiagnosticList)` rather than panicking or reporting a
  // false success.
  let (mut parcel, _input, output) = setup(
    &[("/project/index.js", "console.log('index')")],
    &["/project/index.js"],
  );

  output.set_fail_writes(true);

  let result = parcel.build();
  assert!(
    result.is_err(),
    "build should fail when the output file system rejects a write"
  );

  // No output was actually written.
  assert!(written_names(&output).is_empty());
}

#[test]
fn full_build_async_split_into_two_bundles() {
  let (mut parcel, _input, output) = setup(
    &[
      (
        "/project/index.js",
        "@import ./foo.js\n@async ./page.js\nconsole.log('index')",
      ),
      ("/project/foo.js", "console.log('foo')"),
      (
        "/project/page.js",
        "@import ./shared.js\nconsole.log('page')",
      ),
      ("/project/shared.js", "console.log('shared')"),
    ],
    &["/project/index.js"],
  );

  let bundle_graph = parcel.build().expect("build failed");

  // The async import splits the graph into two bundles.
  assert_eq!(bundle_graph.bundles.len(), 2);

  // index bundle: index + foo (sync). page bundle: page + shared (sync).
  let index_out = read_dist(&output, "index.js");
  assert!(index_out.contains("console.log('index')"));
  assert!(index_out.contains("console.log('foo')"));
  assert!(!index_out.contains("console.log('page')"));

  let page_out = read_dist(&output, "page.js");
  assert!(page_out.contains("console.log('page')"));
  assert!(page_out.contains("console.log('shared')"));
  assert!(!page_out.contains("console.log('index')"));

  let mut written = written_names(&output);
  written.sort();
  assert_eq!(written, vec!["index.js", "page.js"]);
}

#[test]
fn full_build_shared_dependency_is_deduped() {
  // Both foo and bar import shared.js. Because asset requests are deduplicated by file,
  // there is a single shared asset node referenced by both.
  let (mut parcel, _input, output) = setup(
    &[
      ("/project/index.js", "@import ./foo.js\n@import ./bar.js"),
      ("/project/foo.js", "@import ./shared.js\nconsole.log('foo')"),
      ("/project/bar.js", "@import ./shared.js\nconsole.log('bar')"),
      ("/project/shared.js", "console.log('shared')"),
    ],
    &["/project/index.js"],
  );

  let bundle_graph = parcel.build().expect("build failed");
  assert_eq!(bundle_graph.bundles.len(), 1);

  // index, foo, bar, shared = 4 distinct asset nodes in the graph.
  let asset_count = bundle_graph.asset_graph.assets.iter().count();
  assert_eq!(asset_count, 4);

  let out = read_dist(&output, "index.js");
  assert!(out.contains("console.log('shared')"));
}

// ---------------------------------------------------------------------------
// Incremental build tests
// ---------------------------------------------------------------------------

/// Interns a project file path, matching the `PathId` keys used by invalidation tracking.
fn path_id(path: &str) -> PathId {
  mock::test_path_id(Path::new(path))
}

#[test]
fn incremental_rebuild_repackages_only_affected_bundle() {
  let (mut parcel, input, output) = setup(
    &[
      ("/project/index.js", "@import ./foo.js\n@async ./page.js"),
      ("/project/foo.js", "console.log('foo v1')"),
      ("/project/page.js", "console.log('page')"),
    ],
    &["/project/index.js"],
  );

  // Initial build writes both bundles.
  parcel.build().expect("initial build failed");
  assert_eq!(written_names(&output), vec!["index.js", "page.js"]);

  // Change foo.js (which lives in the index bundle).
  write_file(&input, "/project/foo.js", "console.log('foo v2')");
  let result = parcel
    .invalidate(&[path_id("/project/foo.js")], &[], &[])
    .unwrap();
  assert!(!result.config_changed);
  assert_eq!(
    result.affected.len(),
    1,
    "exactly one asset should be invalidated"
  );

  let result = parcel
    .build_with_changes()
    .expect("incremental build failed");
  assert!(
    !result.output_paths_changed,
    "a content-only edit should not change output paths"
  );

  // Only the index bundle is re-packaged; the page bundle is untouched.
  assert_eq!(written_names(&output), vec!["index.js"]);

  // The index bundle reflects the new content.
  let index_out = read_dist(&output, "index.js");
  assert!(
    index_out.contains("console.log('foo v2')"),
    "got: {index_out}"
  );
  assert!(
    !index_out.contains("console.log('foo v1')"),
    "got: {index_out}"
  );
}

#[test]
fn incremental_rebuild_change_inside_async_bundle() {
  let (mut parcel, input, output) = setup(
    &[
      ("/project/index.js", "@import ./foo.js\n@async ./page.js"),
      ("/project/foo.js", "console.log('foo')"),
      (
        "/project/page.js",
        "@import ./shared.js\nconsole.log('page')",
      ),
      ("/project/shared.js", "console.log('shared v1')"),
    ],
    &["/project/index.js"],
  );

  parcel.build().expect("initial build failed");
  let _ = written_names(&output);

  // Change shared.js, which only lives in the async page bundle.
  write_file(&input, "/project/shared.js", "console.log('shared v2')");
  parcel
    .invalidate(&[path_id("/project/shared.js")], &[], &[])
    .unwrap();
  parcel.build().expect("incremental build failed");

  // Only the page bundle is rewritten.
  assert_eq!(written_names(&output), vec!["page.js"]);
  let page_out = read_dist(&output, "page.js");
  assert!(
    page_out.contains("console.log('shared v2')"),
    "got: {page_out}"
  );
}

#[test]
fn incremental_rebuild_repackages_importer_when_its_link_changes() {
  let (mut parcel, input, output) = setup(
    &[
      (
        "/project/index.js",
        "@async ./page.js\nconsole.log('index')",
      ),
      ("/project/page.js", "@export v1\nconsole.log('page')"),
    ],
    &["/project/index.js"],
  );

  parcel.build().expect("initial build failed");
  let _ = written_names(&output);
  let index_out = read_dist(&output, "index.js");
  assert!(index_out.contains("@link"), "got: {index_out}");
  assert!(index_out.contains(" v1\n"), "got: {index_out}");

  // Only page.js changes, but the module index.js's dependency is linked to embeds its content,
  // so index.js must be re-packaged too.
  write_file(
    &input,
    "/project/page.js",
    "@export v2\nconsole.log('page')",
  );
  parcel
    .invalidate(&[path_id("/project/page.js")], &[], &[])
    .unwrap();
  parcel.build().expect("incremental build failed");

  assert_eq!(written_names(&output), vec!["index.js", "page.js"]);
  let index_out = read_dist(&output, "index.js");
  assert!(index_out.contains(" v2\n"), "got: {index_out}");
}

#[test]
fn incremental_rebuild_no_changes_writes_nothing() {
  let (mut parcel, _input, output) = setup(
    &[
      ("/project/index.js", "@import ./foo.js"),
      ("/project/foo.js", "console.log('foo')"),
    ],
    &["/project/index.js"],
  );

  parcel.build().expect("initial build failed");
  assert_eq!(written_names(&output), vec!["index.js"]);

  // Invalidate with an empty change set, then rebuild: nothing should be re-packaged.
  let result = parcel.invalidate(&[], &[], &[]).unwrap();
  assert!(!result.needs_rebuild());
  parcel.build().expect("no-op rebuild failed");
  assert!(
    written_names(&output).is_empty(),
    "a no-op rebuild must not write any bundles"
  );
}

#[test]
fn incremental_rebuild_adding_dependency_changes_composition() {
  let (mut parcel, input, output) = setup(
    &[
      ("/project/index.js", "@import ./foo.js"),
      ("/project/foo.js", "console.log('foo')"),
      ("/project/bar.js", "console.log('bar')"),
    ],
    &["/project/index.js"],
  );

  let bundle_graph = parcel.build().expect("initial build failed");
  assert_eq!(bundle_graph.bundles[0].assets.len(), 2); // index + foo
  let _ = written_names(&output);

  // Add a new sync import of bar.js to the entry.
  write_file(
    &input,
    "/project/index.js",
    "@import ./foo.js\n@import ./bar.js",
  );
  parcel
    .invalidate(&[path_id("/project/index.js")], &[], &[])
    .unwrap();
  let bundle_graph = parcel.build().expect("incremental build failed");

  // The index bundle's composition grew to include bar.js and was rewritten.
  assert_eq!(bundle_graph.bundles[0].assets.len(), 3);
  assert_eq!(written_names(&output), vec!["index.js"]);
  let out = read_dist(&output, "index.js");
  assert!(out.contains("console.log('bar')"), "got: {out}");
}

/// Each asset's id in packaged output, by file name.
fn asset_ids(
  bundle_graph: &parcel_core::BundleGraph,
) -> std::collections::BTreeMap<String, String> {
  (0..bundle_graph.asset_graph.assets.len())
    .map(|index| {
      let index = parcel_core::AssetIndex::from_index(index);
      let asset = bundle_graph.asset_graph.asset(index);
      let path = asset.loc.url.to_file_path().unwrap();
      (
        path.file_name().to_string(),
        bundle_graph.asset_id(index).to_string(),
      )
    })
    .collect()
}

#[test]
fn incremental_rebuild_keeps_asset_ids() {
  // Bundles that aren't re-packaged refer to assets by the ids of the build that packaged them,
  // so an asset must keep its id while new assets are added and others leave the graph.
  let (mut parcel, input, _output) = setup(
    &[
      ("/project/index.js", "@import ./foo.js"),
      ("/project/foo.js", "console.log('foo')"),
      ("/project/bar.js", "console.log('bar')"),
    ],
    &["/project/index.js"],
  );
  let bundle_graph = parcel.build().expect("initial build failed");
  assert_eq!(
    bundle_graph.asset_graph.asset_ids.len(),
    bundle_graph.asset_graph.assets.len()
  );
  let first = asset_ids(&bundle_graph);
  assert_eq!(first.len(), 2);

  write_file(&input, "/project/index.js", "@import ./bar.js");
  parcel
    .invalidate(&[path_id("/project/index.js")], &[], &[])
    .unwrap();
  let bundle_graph = parcel.build().expect("incremental build failed");
  let second = asset_ids(&bundle_graph);
  assert_eq!(second["index.js"], first["index.js"]);
  assert_ne!(second["bar.js"], first["index.js"]);
  assert_ne!(second["bar.js"], first["foo.js"]);

  write_file(
    &input,
    "/project/index.js",
    "@import ./foo.js\n@import ./bar.js",
  );
  parcel
    .invalidate(&[path_id("/project/index.js")], &[], &[])
    .unwrap();
  let bundle_graph = parcel.build().expect("incremental build failed");
  let third = asset_ids(&bundle_graph);
  assert_eq!(third["index.js"], first["index.js"]);
  assert_eq!(third["foo.js"], first["foo.js"]);
  assert_eq!(third["bar.js"], second["bar.js"]);
}

#[test]
fn incremental_rebuild_adding_async_bundle_reports_output_path_change() {
  let (mut parcel, input, output) = setup(
    &[
      ("/project/index.js", "@import ./foo.js"),
      ("/project/foo.js", "console.log('foo')"),
      ("/project/page.js", "console.log('page')"),
    ],
    &["/project/index.js"],
  );

  let bundle_graph = parcel.build().expect("initial build failed");
  assert_eq!(bundle_graph.bundles.len(), 1);
  let _ = written_names(&output);

  // Add an async import. The new page bundle changes the output-path set, so HMR must reload.
  write_file(
    &input,
    "/project/index.js",
    "@import ./foo.js\n@async ./page.js",
  );
  parcel
    .invalidate(&[path_id("/project/index.js")], &[], &[])
    .unwrap();
  let result = parcel
    .build_with_changes()
    .expect("incremental build failed");

  assert_eq!(result.bundle_graph.bundles.len(), 2);
  assert!(
    result.output_paths_changed,
    "adding an output bundle should trigger the HMR reload fallback"
  );
  assert_eq!(
    written_names(&output),
    vec!["index.js", "page.js"],
    "all output bundles should be repackaged when the output-path set changes"
  );
}

#[test]
fn incremental_rebuild_keeps_referenced_bundle_name_when_composition_changes() {
  let (mut parcel, input, output) = setup(
    &[
      (
        "/project/index.js",
        "@async ./styles.css\nconsole.log('index')",
      ),
      ("/project/styles.css", ".styles { color: red; }"),
      ("/project/theme.css", ".theme { color: blue; }"),
    ],
    &["/project/index.js"],
  );

  let bundle_graph = parcel.build().expect("initial build failed");
  let old_css_name = bundle_graph
    .bundles
    .iter()
    .find(|bundle| bundle.ty == parcel_core::AssetType::Css)
    .expect("expected a CSS bundle")
    .name();
  assert!(
    read_dist(&output, "index.js").contains(&old_css_name),
    "entry bundle should reference {old_css_name}"
  );
  let _ = written_names(&output);

  // Adding an import changes the anonymous CSS bundle's membership, but not its identity or name.
  write_file(
    &input,
    "/project/styles.css",
    "@import ./theme.css\n.styles { color: red; }",
  );
  parcel
    .invalidate(&[path_id("/project/styles.css")], &[], &[])
    .unwrap();
  let build_result = parcel
    .build_with_changes()
    .expect("incremental build failed");
  assert!(
    !build_result.output_paths_changed,
    "changing bundle composition should not change its output path or trigger an HMR reload"
  );
  let new_css_name = build_result
    .bundle_graph
    .bundles
    .iter()
    .find(|bundle| bundle.ty == parcel_core::AssetType::Css)
    .expect("expected a CSS bundle")
    .name();

  assert_eq!(old_css_name, new_css_name);
  let removed_names: Vec<String> = output
    .take_removes()
    .into_iter()
    .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
    .collect();
  assert!(removed_names.is_empty(), "no bundles should be removed");
  assert_eq!(
    written_names(&output),
    vec![new_css_name.clone()],
    "only the changed CSS bundle should be repackaged"
  );

  let entry = read_dist(&output, "index.js");
  assert!(
    entry.contains(&old_css_name),
    "entry bundle should retain its reference to {old_css_name}, got: {entry}"
  );
}

#[test]
fn config_file_change_triggers_full_rebuild() {
  // A real `.parcelrc` is read during `Parcel::new`, so editing it must rebuild from scratch
  // rather than incrementally.
  let (mut parcel, input, output) = setup(
    &[
      ("/project/.parcelrc", MOCK_CONFIG),
      ("/project/index.js", "@import ./foo.js\n@async ./page.js"),
      ("/project/foo.js", "console.log('foo v1')"),
      ("/project/page.js", "console.log('page')"),
    ],
    &["/project/index.js"],
  );

  parcel.build().expect("initial build failed");
  assert_eq!(written_names(&output), vec!["index.js", "page.js"]);

  // Editing a source file is an incremental change, not a config change.
  write_file(&input, "/project/foo.js", "console.log('foo v2')");
  let result = parcel
    .invalidate(&[path_id("/project/foo.js")], &[], &[])
    .unwrap();
  assert!(
    !result.config_changed,
    "a source edit must not be treated as a config change"
  );
  parcel.build().expect("incremental build failed");
  assert_eq!(written_names(&output), vec!["index.js"]);

  // Editing .parcelrc is a config change: the Parcel is recreated and the next build is full.
  write_file(&input, "/project/.parcelrc", MOCK_CONFIG);
  let result = parcel
    .invalidate(&[path_id("/project/.parcelrc")], &[], &[])
    .unwrap();
  assert!(
    result.config_changed,
    "editing .parcelrc should be detected as a config change"
  );
  assert!(result.affected.is_empty());

  parcel.build().expect("full rebuild failed");

  // A full rebuild re-writes every bundle, and the latest source content is reflected.
  assert_eq!(written_names(&output), vec!["index.js", "page.js"]);
  let out = read_dist(&output, "index.js");
  assert!(out.contains("console.log('foo v2')"), "got: {out}");
}

#[test]
fn dotenv_change_triggers_full_rebuild() {
  // `.env` files are read during `Parcel::new`; changing one rebuilds from scratch.
  let (mut parcel, input, output) = setup(
    &[
      ("/project/.env", "API_URL=https://v1.example.com"),
      ("/project/index.js", "console.log('index')"),
    ],
    &["/project/index.js"],
  );

  parcel.build().expect("initial build failed");
  let _ = written_names(&output);

  write_file(&input, "/project/.env", "API_URL=https://v2.example.com");
  let result = parcel
    .invalidate(&[path_id("/project/.env")], &[], &[])
    .unwrap();
  assert!(
    result.config_changed,
    "editing .env should be detected as a config change"
  );

  parcel.build().expect("full rebuild failed");
  assert_eq!(written_names(&output), vec!["index.js"]);
}

#[test]
fn new_file_matching_entry_glob_triggers_full_rebuild() {
  // A glob entry records a create-glob invalidation, so a new file matching it must rebuild and
  // pick up the new entry.
  let (mut parcel, input, output) = setup(
    &[
      ("/project/src/a.js", "console.log('a')"),
      ("/project/src/b.js", "console.log('b')"),
    ],
    &["/project/src/*.js"],
  );

  let bundle_graph = parcel.build().expect("initial build failed");
  assert_eq!(bundle_graph.bundles.len(), 2); // one bundle per matched entry
  let _ = written_names(&output);

  // Create a new file matching the entry glob.
  write_file(&input, "/project/src/c.js", "console.log('c')");
  let result = parcel
    .invalidate(&[], &[path_id("/project/src/c.js")], &[])
    .unwrap();
  assert!(
    result.config_changed,
    "a new file matching an entry glob should trigger a full rebuild"
  );

  let bundle_graph = parcel.build().expect("full rebuild failed");
  assert_eq!(bundle_graph.bundles.len(), 3);
  assert!(written_names(&output).contains(&"c.js".to_string()));
}

#[test]
fn editing_existing_glob_matched_entry_is_incremental() {
  // A file matching the entry glob already exists. Editing it is a modification, not a creation,
  // so it must rebuild incrementally rather than being mistaken for a new entry (config change).
  let (mut parcel, input, output) = setup(
    &[
      ("/project/src/a.js", "console.log('a v1')"),
      ("/project/src/b.js", "console.log('b')"),
    ],
    &["/project/src/*.js"],
  );

  parcel.build().expect("initial build failed");
  let _ = written_names(&output);

  write_file(&input, "/project/src/a.js", "console.log('a v2')");
  let result = parcel
    .invalidate(&[path_id("/project/src/a.js")], &[], &[])
    .unwrap();
  assert!(
    !result.config_changed,
    "editing an existing glob-matched file must be incremental, not a full rebuild"
  );

  parcel.build().expect("incremental build failed");
  assert_eq!(written_names(&output), vec!["a.js"]);
  let out = read_dist(&output, "a.js");
  assert!(out.contains("console.log('a v2')"), "got: {out}");
}

#[test]
fn new_package_json_above_entry_triggers_full_rebuild() {
  // `find_package` searches upward for package.json via `find_ancestor_file`, which records a
  // `file_create_above` invalidation. Creating a package.json should therefore rebuild (it can
  // change the target environment/engines).
  let (mut parcel, input, output) = setup(
    &[("/project/index.js", "console.log('index')")],
    &["/project/index.js"],
  );

  parcel.build().expect("initial build failed");
  let _ = written_names(&output);

  write_file(&input, "/project/package.json", r#"{"name": "app"}"#);
  let result = parcel
    .invalidate(&[], &[path_id("/project/package.json")], &[])
    .unwrap();
  assert!(
    result.config_changed,
    "creating a package.json above an entry should trigger a full rebuild"
  );

  parcel.build().expect("full rebuild failed");
  assert_eq!(written_names(&output), vec!["index.js"]);
}

#[test]
fn incremental_rebuild_when_transformer_read_file_changes() {
  // foo.js reads `theme.txt` through the transformer's tracking fs (`@config theme.txt`). Editing
  // that file must re-transform only foo (and re-package only its bundle), even though the file is
  // neither an entry nor a resolver dependency.
  let (mut parcel, input, output) = setup(
    &[
      ("/project/index.js", "@import ./foo.js\n@async ./page.js"),
      ("/project/foo.js", "@config theme.txt\nconsole.log('foo')"),
      ("/project/page.js", "console.log('page')"),
      ("/project/theme.txt", "// theme v1"),
    ],
    &["/project/index.js"],
  );

  parcel.build().expect("initial build failed");
  let index_out = read_dist(&output, "index.js");
  assert!(index_out.contains("// theme v1"), "got: {index_out}");
  let _ = written_names(&output);

  // Edit the file the transformer read. It is a modification of an existing file.
  write_file(&input, "/project/theme.txt", "// theme v2");
  let result = parcel
    .invalidate(&[path_id("/project/theme.txt")], &[], &[])
    .unwrap();
  assert!(
    !result.config_changed,
    "a transformer's file dependency is a per-asset invalidation, not a config change"
  );
  assert_eq!(
    result.affected.len(),
    1,
    "only foo should be re-transformed"
  );

  parcel.build().expect("incremental build failed");

  // Only the index bundle (which contains foo) is re-packaged.
  assert_eq!(written_names(&output), vec!["index.js"]);
  let index_out = read_dist(&output, "index.js");
  assert!(index_out.contains("// theme v2"), "got: {index_out}");
  assert!(!index_out.contains("// theme v1"), "got: {index_out}");
}

#[test]
fn incremental_rebuild_when_resolver_config_changes() {
  // The resolver resolves the `#dep` alias through `aliases.json`, recording that config file
  // as a dependency. Editing the config should re-resolve `#dep` and rebuild the importer.
  let (mut parcel, input, output) = setup(
    &[
      ("/project/aliases.json", r##"{"#dep": "./foo.js"}"##),
      ("/project/index.js", "@import #dep\nconsole.log('index')"),
      ("/project/foo.js", "console.log('foo')"),
      ("/project/bar.js", "console.log('bar')"),
    ],
    &["/project/index.js"],
  );

  parcel.build().expect("initial build failed");
  let out = read_dist(&output, "index.js");
  assert!(out.contains("console.log('foo')"), "got: {out}");
  assert!(!out.contains("console.log('bar')"), "got: {out}");
  let _ = written_names(&output);

  // Repoint the alias at bar.js. Only the config file changed — not index.js itself.
  write_file(&input, "/project/aliases.json", r##"{"#dep": "./bar.js"}"##);
  let result = parcel
    .invalidate(&[path_id("/project/aliases.json")], &[], &[])
    .unwrap();
  assert!(
    !result.affected.is_empty(),
    "changing the resolver's config file should invalidate the importer"
  );

  parcel.build().expect("incremental build failed");

  // The importer's bundle was re-packaged and now resolves to bar.js.
  assert_eq!(written_names(&output), vec!["index.js"]);
  let out = read_dist(&output, "index.js");
  assert!(out.contains("console.log('bar')"), "got: {out}");
  assert!(!out.contains("console.log('foo')"), "got: {out}");
}

#[test]
fn incremental_rebuild_when_resolver_config_is_created_above_importer() {
  // The resolver searches upward for the nearest aliases.json through the tracking fs. Creating a
  // closer aliases.json should invalidate only the importer and re-resolve the alias.
  let (mut parcel, input, output) = setup(
    &[
      ("/project/aliases.json", r##"{"#dep": "./foo.js"}"##),
      (
        "/project/src/index.js",
        "@import #dep\nconsole.log('index')",
      ),
      ("/project/foo.js", "console.log('foo')"),
      ("/project/src/bar.js", "console.log('bar')"),
    ],
    &["/project/src/index.js"],
  );

  parcel.build().expect("initial build failed");
  let out = read_dist(&output, "index.js");
  assert!(out.contains("console.log('foo')"), "got: {out}");
  assert!(!out.contains("console.log('bar')"), "got: {out}");
  let _ = written_names(&output);

  write_file(
    &input,
    "/project/src/bar/baz/aliases.json",
    r##"{"#dep": "./bar.js"}"##,
  );
  let result = parcel
    .invalidate(&[], &[path_id("/project/src/bar/baz/aliases.json")], &[])
    .unwrap();
  assert!(!result.needs_rebuild());

  write_file(
    &input,
    "/project/src/aliases.json",
    r##"{"#dep": "./bar.js"}"##,
  );
  let result = parcel
    .invalidate(&[], &[path_id("/project/src/aliases.json")], &[])
    .unwrap();
  assert!(
    !result.config_changed,
    "resolver create-above invalidations are per-asset, not config changes"
  );
  assert_eq!(
    result.affected.len(),
    1,
    "creating a closer resolver config should invalidate the importer"
  );

  parcel.build().expect("incremental build failed");

  assert_eq!(written_names(&output), vec!["index.js"]);
  let out = read_dist(&output, "index.js");
  assert!(out.contains("console.log('bar')"), "got: {out}");
  assert!(!out.contains("console.log('foo')"), "got: {out}");
}

#[test]
fn incremental_rebuild_when_resolver_glob_match_is_created() {
  // The resolver's `glob:` specifier resolves to the first matching file through the tracking fs.
  // Creating a new matching file should invalidate only the importer and re-resolve the glob.
  let (mut parcel, input, output) = setup(
    &[
      (
        "/project/index.js",
        "@import glob:features/*.js\nconsole.log('index')",
      ),
      ("/project/features/b.js", "console.log('b')"),
    ],
    &["/project/index.js"],
  );

  parcel.build().expect("initial build failed");
  let out = read_dist(&output, "index.js");
  assert!(out.contains("console.log('b')"), "got: {out}");
  assert!(!out.contains("console.log('a')"), "got: {out}");
  let _ = written_names(&output);

  write_file(&input, "/project/features/a.js", "console.log('a')");
  let result = parcel
    .invalidate(&[], &[path_id("/project/features/a.js")], &[])
    .unwrap();
  assert!(
    !result.config_changed,
    "resolver glob invalidations are per-asset, not config changes"
  );
  assert_eq!(
    result.affected.len(),
    1,
    "creating a matching glob file should invalidate the importer"
  );

  parcel.build().expect("incremental build failed");

  assert_eq!(written_names(&output), vec!["index.js"]);
  let out = read_dist(&output, "index.js");
  assert!(out.contains("console.log('a')"), "got: {out}");
  assert!(!out.contains("console.log('b')"), "got: {out}");
}

#[test]
fn incremental_rebuild_removing_async_bundle_reports_output_path_change() {
  let (mut parcel, input, output) = setup(
    &[
      ("/project/index.js", "@import ./foo.js\n@async ./page.js"),
      ("/project/foo.js", "console.log('foo')"),
      ("/project/page.js", "console.log('page')"),
    ],
    &["/project/index.js"],
  );

  let bundle_graph = parcel.build().expect("initial build failed");
  assert_eq!(bundle_graph.bundles.len(), 2);
  let _ = written_names(&output);

  // Remove the async import. The page bundle should disappear and its output be deleted.
  write_file(&input, "/project/index.js", "@import ./foo.js");
  parcel
    .invalidate(&[path_id("/project/index.js")], &[], &[])
    .unwrap();
  let result = parcel
    .build_with_changes()
    .expect("incremental build failed");

  assert_eq!(result.bundle_graph.bundles.len(), 1);
  assert!(
    result.output_paths_changed,
    "removing an output bundle should trigger the HMR reload fallback"
  );
  assert_eq!(
    written_names(&output),
    vec!["index.js"],
    "remaining output bundles should be repackaged when the output-path set changes"
  );

  // The stale page bundle output was removed.
  let removed = output.take_removes();
  let removed_names: Vec<String> = removed
    .iter()
    .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
    .collect();
  assert!(
    removed_names.contains(&"page.js".to_string()),
    "expected page.js to be removed, got: {removed_names:?}"
  );
}

#[test]
fn deleting_file_with_its_last_importer_edit_rebuilds_cleanly() {
  // Removing the import and deleting the imported file in one change set (e.g. a git
  // checkout) must not fail the rebuild: the deleted file is no longer referenced.
  let (mut parcel, input, output) = setup(
    &[
      (
        "/project/index.js",
        "@import ./foo.js\nconsole.log('index')",
      ),
      ("/project/foo.js", "console.log('foo')"),
    ],
    &["/project/index.js"],
  );

  parcel.build().expect("initial build failed");
  let _ = written_names(&output);

  write_file(&input, "/project/index.js", "console.log('index v2')");
  input
    .remove_file(path_id("/project/foo.js"))
    .expect("failed to delete foo.js");
  parcel
    .invalidate(
      &[path_id("/project/index.js")],
      &[],
      &[path_id("/project/foo.js")],
    )
    .unwrap();
  parcel
    .build()
    .expect("rebuild after deleting an unreferenced file should succeed");

  let out = read_dist(&output, "index.js");
  assert!(out.contains("console.log('index v2')"), "got: {out}");
  assert!(!out.contains("console.log('foo')"), "got: {out}");
}

#[test]
fn deleting_referenced_file_fails_and_restoring_recovers() {
  let (mut parcel, input, output) = setup(
    &[
      (
        "/project/index.js",
        "@import ./foo.js\nconsole.log('index')",
      ),
      ("/project/foo.js", "console.log('foo v1')"),
    ],
    &["/project/index.js"],
  );

  parcel.build().expect("initial build failed");
  let _ = written_names(&output);

  // Deleting a file that is still imported fails the rebuild.
  input
    .remove_file(path_id("/project/foo.js"))
    .expect("failed to delete foo.js");
  parcel
    .invalidate(&[], &[], &[path_id("/project/foo.js")])
    .unwrap();
  parcel
    .build()
    .expect_err("rebuild should fail while the imported file is missing");

  // Restoring the file (a create event) must trigger a rebuild that picks up the new content.
  write_file(&input, "/project/foo.js", "console.log('foo v2')");
  let result = parcel
    .invalidate(&[], &[path_id("/project/foo.js")], &[])
    .unwrap();
  assert!(
    result.needs_rebuild(),
    "restoring a deleted file must schedule a rebuild"
  );
  parcel.build().expect("rebuild after restore failed");

  let out = read_dist(&output, "index.js");
  assert!(out.contains("console.log('foo v2')"), "got: {out}");
}

#[test]
fn config_change_still_deletes_stale_outputs() {
  // A config change recreates the Parcel in place. The previous build's bundle metadata must
  // survive so output files whose bundles no longer exist are still deleted.
  let (mut parcel, input, output) = setup(
    &[
      ("/project/.parcelrc", MOCK_CONFIG),
      ("/project/index.js", "@import ./foo.js\n@async ./page.js"),
      ("/project/foo.js", "console.log('foo')"),
      ("/project/page.js", "console.log('page')"),
    ],
    &["/project/index.js"],
  );

  parcel.build().expect("initial build failed");
  assert_eq!(written_names(&output), vec!["index.js", "page.js"]);

  // Drop the async import and touch the config in the same change set.
  write_file(&input, "/project/index.js", "@import ./foo.js");
  write_file(&input, "/project/.parcelrc", MOCK_CONFIG);
  let result = parcel
    .invalidate(
      &[path_id("/project/index.js"), path_id("/project/.parcelrc")],
      &[],
      &[],
    )
    .unwrap();
  assert!(result.config_changed);

  parcel.build().expect("full rebuild failed");
  let removed: Vec<String> = output
    .take_removes()
    .into_iter()
    .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
    .collect();
  assert!(
    removed.contains(&"page.js".to_string()),
    "stale page.js should be deleted after a config change, removed: {removed:?}"
  );
}

// ---------------------------------------------------------------------------
// Reporters
// ---------------------------------------------------------------------------

#[test]
fn reports_the_build_lifecycle() {
  let (reporter, events) = MockReporter::new();
  let (mut parcel, input, _output) = setup_with_reporter(
    &[
      ("/project/index.js", "@import ./foo.js"),
      ("/project/foo.js", "console.log('foo v1')"),
    ],
    &["/project/index.js"],
    Some(reporter),
  );

  parcel.build().expect("initial build failed");

  // No flush: `build_success` does not return until every reporter has run.
  assert_eq!(
    *events.lock().unwrap(),
    ["buildStart", "buildSuccess: 1 bundles, 2 changed assets"]
  );

  write_file(&input, "/project/foo.js", "console.log('foo v2')");
  parcel
    .invalidate(&[path_id("/project/foo.js")], &[], &[])
    .unwrap();
  parcel.build().expect("incremental build failed");

  // The rebuild reports only the asset it re-transformed.
  assert_eq!(
    *events.lock().unwrap(),
    [
      "buildStart",
      "buildSuccess: 1 bundles, 2 changed assets",
      "buildStart",
      "buildSuccess: 1 bundles, 1 changed assets",
    ]
  );
}

#[test]
fn reports_a_failed_build() {
  let (reporter, events) = MockReporter::new();
  let (mut parcel, _input, _output) = setup_with_reporter(
    &[("/project/index.js", "@import #missing")],
    &["/project/index.js"],
    Some(reporter),
  );

  parcel.build().expect_err("build should have failed");

  // The exact diagnostic count belongs to the mock resolver, not to reporting.
  let events = events.lock().unwrap();
  assert_eq!(events[0], "buildStart");
  assert!(
    events[1].starts_with("buildFailure: "),
    "a failed build reports the diagnostics it returns, got: {}",
    events[1]
  );
  assert_eq!(events.len(), 2, "got: {events:?}");
}

#[test]
fn plugins_log_through_the_options() {
  let (reporter, events) = MockReporter::new();
  let (parcel, _input, _output) = setup_with_reporter(
    &[("/project/index.js", "console.log('index')")],
    &["/project/index.js"],
    Some(reporter),
  );

  parcel
    .options
    .log(LogLevel::Error, "a failure worth mentioning");
  parcel.options.log_diagnostic(
    LogLevel::Error,
    Diagnostic::from_message("something worth knowing".into()),
  );
  // `build_options` builds with LogLevel::Error, so this never reaches a
  // reporter — the threshold comes from the build, not from the reporter.
  parcel.options.log(LogLevel::Warn, "below the log level");

  assert_eq!(
    *events.lock().unwrap(),
    [
      "log error: a failure worth mentioning",
      "log error: 1 diagnostics"
    ]
  );
}

#[test]
#[should_panic(
  expected = "The packager for bundle index.js accessed the name of bundle lazy.js, which it did not declare in `Content::bundle_dependencies`."
)]
fn packaging_rejects_undeclared_name_access() {
  let (mut parcel, _input_fs, _output_fs) = setup(
    &[
      (
        "/project/index.js",
        "@undeclared\n@async ./lazy.js\nindex\n",
      ),
      ("/project/lazy.js", "lazy\n"),
    ],
    &["/project/index.js"],
  );
  let _ = parcel.build();
}

#[test]
fn bundles_that_reference_each_other_by_unhashed_names_are_packaged_independently() {
  // index.js and page.js each embed the other's name. Without content hashing their names are
  // known up front, so neither waits on the other and each is only re-packaged when it changes.
  let (mut parcel, input, output) = setup(
    &[
      ("/project/index.js", "@async ./page.js\nindex v1"),
      ("/project/page.js", "@async ./index.js\npage"),
    ],
    &["/project/index.js"],
  );

  parcel.build().expect("initial build failed");
  assert_eq!(written_names(&output), vec!["index.js", "page.js"]);
  assert_eq!(
    read_dist(&output, "index.js"),
    "@bundle-ref page.js\nindex v1\n\n"
  );
  assert_eq!(
    read_dist(&output, "page.js"),
    "@bundle-ref index.js\npage\n\n"
  );

  write_file(&input, "/project/index.js", "@async ./page.js\nindex v2");
  parcel
    .invalidate(&[path_id("/project/index.js")], &[], &[])
    .unwrap();
  parcel.build().expect("rebuild failed");
  assert_eq!(written_names(&output), vec!["index.js"]);
  assert_eq!(
    read_dist(&output, "index.js"),
    "@bundle-ref page.js\nindex v2\n\n"
  );
}

#[test]
fn bundles_that_reference_each_other_are_hashed_together() {
  // page.js and other.js embed each other's names, so their names come from one hash of both.
  let files = [
    ("/project/index.js", "@async ./page.js\nindex"),
    ("/project/page.js", "@async ./other.js\npage v1"),
    ("/project/other.js", "@async ./page.js\nother"),
  ];
  let build = |files: &[(&str, &str)]| {
    let (mut parcel, input, output) =
      setup_with_options(files, &["/project/index.js"], None, |options| {
        options.content_hash = Some(true)
      });
    parcel.build().expect("build failed");
    (parcel, input, output)
  };
  let (mut parcel, input, output) = build(&files);

  let names = written_names(&output);
  let page = names
    .iter()
    .find(|name| name.starts_with("page-"))
    .unwrap()
    .clone();
  let other = names
    .iter()
    .find(|name| name.starts_with("other-"))
    .unwrap()
    .clone();
  assert_eq!(
    names,
    vec!["index.js".to_string(), other.clone(), page.clone()]
  );
  for name in [&page, &other] {
    let hash = name.split(['-', '.']).nth(1).unwrap();
    assert_eq!(hash.len(), 8, "{name}");
  }
  // Each embeds the other's final name, from the second pass.
  assert!(read_dist(&output, &page).starts_with(&format!("@bundle-ref {other}\n")));
  assert!(read_dist(&output, &other).starts_with(&format!("@bundle-ref {page}\n")));
  assert!(read_dist(&output, "index.js").starts_with(&format!("@bundle-ref {page}\n")));

  // The same input always produces the same names.
  let (_, _, fresh_output) = build(&files);
  assert_eq!(written_names(&fresh_output), names);

  // Changing one member renames every member, and the stale outputs are removed.
  write_file(&input, "/project/page.js", "@async ./other.js\npage v2");
  parcel
    .invalidate(&[path_id("/project/page.js")], &[], &[])
    .unwrap();
  parcel.build().expect("rebuild failed");
  let renamed = written_names(&output);
  assert_eq!(renamed.len(), 3);
  assert!(!renamed.contains(&page) && !renamed.contains(&other));
  let mut removed: Vec<String> = output
    .take_removes()
    .into_iter()
    .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
    .filter(|name| !name.ends_with(".map"))
    .collect();
  removed.sort();
  assert_eq!(removed, vec![other, page]);
}

#[test]
fn context_closure_includes_what_roots_linked_modules_load_load() {
  let (mut parcel, _input, _output) = setup(
    &[
      (
        "/project/index.js",
        "@import ./marker.js\nconsole.log('index')",
      ),
      ("/project/marker.js", "@require /project/other.js"),
      (
        "/project/other.js",
        "@async ./lazy.js\nconsole.log('other')",
      ),
      ("/project/lazy.js", "console.log('lazy')"),
    ],
    &["/project/index.js", "/project/other.js"],
  );

  let bundle_graph = parcel.build().expect("build failed");
  let bundle = |name: &str| {
    bundle_graph
      .bundles
      .iter()
      .position(|bundle| bundle.dist_path().to_path_buf().ends_with(name))
      .unwrap()
  };
  let (index, other, lazy) = (bundle("index.js"), bundle("other.js"), bundle("lazy.js"));
  // other.js is a root, but runs in index.js's context, loaded by the linked module, so what it
  // loads does too.
  let mut expected = vec![other, lazy];
  expected.sort();
  assert_eq!(
    bundle_graph.context_closure(&bundle_graph.bundles[index]),
    expected
  );
  // Without index.js, other.js's closure is just what it loads.
  assert_eq!(
    bundle_graph.context_closure(&bundle_graph.bundles[other]),
    [lazy]
  );
}

#[test]
fn context_closure_includes_bundles_linked_modules_load() {
  let (mut parcel, _input, _output) = setup(
    &[
      (
        "/project/index.js",
        "@import ./marker.js\nconsole.log('index')",
      ),
      ("/project/marker.js", "@require /project/other.js"),
      ("/project/other.js", "console.log('other')"),
    ],
    &["/project/index.js", "/project/other.js"],
  );

  let bundle_graph = parcel.build().expect("build failed");
  let bundle = |name: &str| {
    bundle_graph
      .bundles
      .iter()
      .position(|bundle| bundle.dist_path().to_path_buf().ends_with(name))
      .unwrap()
  };
  let (index, other) = (bundle("index.js"), bundle("other.js"));
  // index.js only loads other.js through the module its dependency on marker.js is linked to, so
  // other.js runs in index.js's context, e.g. for HMR updates to the process running it.
  assert!(
    bundle_graph
      .links()
      .modules()
      .any(|module| module.requires_bundles == [other]),
    "the linked module loads other.js"
  );
  assert_eq!(
    bundle_graph.context_closure(&bundle_graph.bundles[index]),
    [other]
  );
}

#[test]
fn linked_modules_do_not_load_bundles_for_assets_they_run_with() {
  // The mock bundler copies synchronous imports into each entry's bundle. other.js's comes first, so
  // it's the first with dep.js.
  let (mut parcel, _input, _output) = setup(
    &[
      (
        "/project/other.js",
        "@import ./dep.js\nconsole.log('other')",
      ),
      (
        "/project/index.js",
        "@import ./marker.js\n@import ./dep.js\nconsole.log('index')",
      ),
      (
        "/project/lacks-dep.js",
        "@import ./shared.js\nconsole.log('lacks dep')",
      ),
      (
        "/project/has-dep.js",
        "@import ./shared.js\n@import ./dep.js\nconsole.log('has dep')",
      ),
      (
        "/project/shared.js",
        "@import ./marker.js\nconsole.log('shared')",
      ),
      ("/project/marker.js", "@require /project/dep.js"),
      ("/project/dep.js", "console.log('dep')"),
    ],
    &[
      "/project/other.js",
      "/project/index.js",
      "/project/lacks-dep.js",
      "/project/has-dep.js",
    ],
  );

  let bundle_graph = parcel.build().expect("build failed");
  let asset = |name: &str| {
    (0..bundle_graph.asset_graph.assets.len())
      .map(|index| parcel_core::AssetIndex(index as u32))
      .find(|&index| {
        let url = &bundle_graph.asset_graph.asset(index).loc.url;
        url.to_file_path().unwrap().to_path_buf().ends_with(name)
      })
      .unwrap()
  };
  let requires = |importer: &str| {
    let links = bundle_graph.links().for_asset(asset(importer));
    assert_eq!(links.len(), 1, "{importer} is linked");
    links[0].1.requires_bundles.clone()
  };

  let first = bundle_graph.first_bundle_containing(asset("dep.js"));
  assert_eq!(bundle_graph.bundles_containing(asset("dep.js")).len(), 3);
  assert_ne!(
    first,
    bundle_graph.first_bundle_containing(asset("index.js"))
  );
  // index.js's only bundle has its own copy.
  assert_eq!(requires("index.js"), [0; 0]);
  // One of shared.js's bundles doesn't.
  assert_eq!(requires("shared.js"), [first.unwrap()]);
}
