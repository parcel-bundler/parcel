#[path = "../../core/tests/support/mod.rs"]
mod test_utils;

use std::{borrow::Cow, collections::HashMap, ffi::c_void, ptr, sync::Arc};

use parcel_core::{
  Asset as CoreAsset, AssetFlags as CoreAssetFlags, AssetGraph, AssetIndex as CoreAssetIndex,
  AssetNode, AssetNodeIndex, AssetRequest, AssetType, Browsers, BufferContent,
  Bundle as CoreBundle, BundleBehavior as CoreBundleBehavior, BundleFlags as CoreBundleFlags,
  BundleGraph as CoreBundleGraph, Conditions as CoreConditions, Content, ContentWithSourceMap,
  Dependency as CoreDependency, DependencyFlags as CoreDependencyFlags, DependencyId,
  DependencyResolution, DiagnosticList, Engines as CoreEngines, Environment as CoreEnvironment,
  EnvironmentFlags as CoreEnvironmentFlags, ExportsCondition as CoreExportsCondition, FileSystem,
  ImportType, LoadContent, MemoryFileSystem, OutputFormat as CoreOutputFormat, ParcelOptions,
  PathId, PluginContext, Priority as CorePriority, Resolver, SourceLocation,
  SourceType as CoreSourceType, SourceUrl, SpecifierType as CoreSpecifierType,
  Target as CoreTarget, TrackingFileSystem,
};

use super::*;

fn path(value: &str) -> PathId {
  PathId::new(&test_utils::path(value))
}

fn target_fixture() -> Arc<CoreTarget> {
  Arc::new(CoreTarget {
    environment: CoreEnvironment::Node,
    output_format: CoreOutputFormat::Esmodule,
    source_type: CoreSourceType::Script,
    flags: CoreEnvironmentFlags::IS_LIBRARY | CoreEnvironmentFlags::SHOULD_OPTIMIZE,
    dist_dir: path("/project/dist"),
    public_url: "/assets".into(),
    engines: CoreEngines {
      browsers: Browsers {
        chrome: Some("100".parse().unwrap()),
        safari: Some("15.4".parse().unwrap()),
        ..Default::default()
      },
      node: Some("18.2".parse().unwrap()),
      ..Default::default()
    },
    ..Default::default()
  })
}

fn dependency_fixture(target: Arc<CoreTarget>) -> CoreDependency {
  CoreDependency {
    specifier: "./dependency.js".into(),
    specifier_type: CoreSpecifierType::Esm,
    priority: CorePriority::Sync,
    bundle_behavior: CoreBundleBehavior::None,
    import_type: ImportType::JavaScript, // TODO
    flags: CoreDependencyFlags::OPTIONAL | CoreDependencyFlags::SIDE_EFFECTS,
    target,
    loc: Some(SourceLocation {
      url: SourceUrl::from_path(&path("/project/src/source.js")),
      ..Default::default()
    }),
    placeholder: None,
    resolve_from: Some(SourceUrl::from_path(&path("/project/src/resolve-from.js"))),
    range: None,
    conditions: CoreConditions::from_names(["import", "browser", "custom"]),
    resolution: DependencyResolution::None,
    concurrent_group: 0,
  }
}

fn asset_fixture(target: Arc<CoreTarget>) -> CoreAsset {
  CoreAsset {
    loc: SourceLocation {
      url: SourceUrl::from_path_and_query(
        &path("/project/src/index.css"),
        Some("transform=true&lang=en"),
      ),
      ..Default::default()
    },
    ty: AssetType::Css,
    content: Arc::new(BufferContent::new_string("hello ABI".into())),
    target,
    pipeline: Some("test-pipeline".into()),
    bundle_behavior: CoreBundleBehavior::Isolated,
    flags: CoreAssetFlags::IS_SOURCE | CoreAssetFlags::SIDE_EFFECTS,
    unique_key: Some("asset-key".into()),
    tags: Default::default(),
    dependencies: Vec::new(),
    symbols: Default::default(),
  }
}

fn bundle_fixture(target: Arc<CoreTarget>, dist_path: Option<&str>) -> CoreBundle {
  CoreBundle {
    id: 0,
    ty: AssetType::Js,
    target,
    bundle_behavior: CoreBundleBehavior::Inline,
    flags: CoreBundleFlags::ENTRY | CoreBundleFlags::NEEDS_STABLE_NAME,
    dist_path: dist_path.map(path),
    assets: vec![CoreAssetIndex(2), CoreAssetIndex(5)],
    entry_assets: vec![CoreAssetIndex(5)],
    main_entry_asset: Some(CoreAssetIndex(5)),
    referenced_bundles: Vec::new(),
    name_state: Default::default(),
  }
}

fn asset_handle(asset: &CoreAsset) -> Asset {
  asset as *const CoreAsset as Asset
}

fn asset_mut_handle(asset: &mut CoreAsset) -> Asset {
  asset as *mut CoreAsset as Asset
}

fn dependency_handle(dependency: &CoreDependency) -> Dependency {
  dependency as *const CoreDependency as Dependency
}

fn target_handle(target: &CoreTarget) -> Target {
  target as *const CoreTarget as Target
}

fn bundle_handle(bundle: &CoreBundle) -> Bundle {
  bundle as *const CoreBundle as Bundle
}

/// Runs `call` with a fresh buffer and takes what it wrote. Whatever `call`
/// returns, such as a getter's success flag, is ignored.
fn buffer_output<R>(call: impl FnOnce(*mut Buffer) -> R) -> Option<(Vec<u8>, bool)> {
  let mut buffer = Buffer::default();
  call(&mut buffer);
  if buffer.data.is_null() {
    return None;
  }

  let bytes = unsafe { std::slice::from_raw_parts(buffer.data, buffer.len).to_vec() };
  let is_utf8 = buffer.is_utf8;
  parcel_buffer_free(&mut buffer);
  Some((bytes, is_utf8))
}

fn string_output<R>(call: impl FnOnce(*mut Buffer) -> R) -> Option<String> {
  buffer_output(call).map(|(bytes, _)| String::from_utf8(bytes).unwrap())
}

#[test]
fn buffer_ownership_functions_allocate_replace_and_clear() {
  let original = b"original";
  let mut buffer = parcel_buffer_alloc(original.as_ptr(), original.len());
  assert_eq!(
    unsafe { std::slice::from_raw_parts(buffer.data, buffer.len) },
    original
  );
  assert!(!buffer.is_utf8);

  let replacement = b"replacement";
  parcel_buffer_write_utf8(&mut buffer, replacement.as_ptr(), replacement.len());
  assert_eq!(
    unsafe { std::slice::from_raw_parts(buffer.data, buffer.len) },
    replacement
  );
  assert!(buffer.is_utf8);

  parcel_buffer_write(&mut buffer, replacement.as_ptr(), 0);
  assert!(buffer.data.is_null());
  assert_eq!(buffer.len, 0);
  assert_eq!(buffer.cap, 0);
  assert!(!buffer.is_utf8);

  let empty = parcel_buffer_alloc(ptr::null(), 0);
  assert!(empty.data.is_null());
  parcel_buffer_free(ptr::null_mut());
}

#[test]
fn asset_content_setters_attach_source_maps() {
  let mut asset = asset_fixture(target_fixture());
  let handle = &mut asset as *mut CoreAsset as Asset;
  let map = br#"{"version":3,"sources":["a.scss"],"mappings":"AAAA"}"#;

  let code = b".a{}";
  parcel_asset_set_content_utf8(handle, code.as_ptr(), code.len(), map.as_ptr(), map.len());
  let content = asset
    .content
    .downcast_ref::<ContentWithSourceMap>()
    .expect("content with a source map");
  assert_eq!(content.read().unwrap(), code);
  assert_eq!(content.source_map(), map);
  // Still readable as UTF-8 without a copy, like BufferContent::new_string.
  assert_eq!(
    string_output(|buffer| parcel_asset_get_content_utf8(buffer, handle, 0, ptr::null_mut()))
      .as_deref(),
    Some(".a{}")
  );

  let bytes = [0u8, 159, 146, 150];
  parcel_asset_set_content(handle, bytes.as_ptr(), bytes.len(), map.as_ptr(), map.len());
  let content = asset
    .content
    .downcast_ref::<ContentWithSourceMap>()
    .expect("content with a source map");
  assert_eq!(content.read().unwrap(), bytes);

  // Without a map they replace the content without one, dropping the previous map.
  parcel_asset_set_content_utf8(handle, code.as_ptr(), code.len(), ptr::null(), 0);
  assert!(
    asset
      .content
      .downcast_ref::<ContentWithSourceMap>()
      .is_none()
  );
  assert_eq!(asset.content.read().unwrap(), code);
  parcel_asset_set_content(handle, bytes.as_ptr(), bytes.len(), map.as_ptr(), 0);
  assert!(
    asset
      .content
      .downcast_ref::<ContentWithSourceMap>()
      .is_none()
  );
}

#[test]
fn asset_map_getter_returns_the_map_set_with_the_content() {
  let mut asset = asset_fixture(target_fixture());
  let handle = &mut asset as *mut CoreAsset as Asset;
  let map = br#"{"version":3,"sources":["a.ts"],"mappings":"AAAA"}"#;

  // Plain content has no map, and the buffer is left untouched.
  assert_eq!(
    buffer_output(|buffer| parcel_asset_get_map(buffer, handle)),
    None
  );

  let code = b"a();";
  parcel_asset_set_content_utf8(handle, code.as_ptr(), code.len(), map.as_ptr(), map.len());
  // Exactly as set, sources and all. Not marked UTF-8: native setters don't validate the map.
  assert_eq!(
    buffer_output(|buffer| parcel_asset_get_map(buffer, handle)),
    Some((map.to_vec(), false))
  );

  // Content set by other plugins (e.g. a JS transformer's `setCode(code, map)`) reads the same way.
  asset.content = Arc::new(ContentWithSourceMap::new(code.to_vec(), map.to_vec()));
  assert_eq!(
    string_output(|buffer| parcel_asset_get_map(buffer, handle)).as_deref(),
    Some(std::str::from_utf8(map).unwrap())
  );

  // Replacing the content without a map drops it.
  parcel_asset_set_content_utf8(handle, code.as_ptr(), code.len(), ptr::null(), 0);
  assert_eq!(
    buffer_output(|buffer| parcel_asset_get_map(buffer, handle)),
    None
  );

  // An empty map is no map, like the setters treat it.
  asset.content = Arc::new(ContentWithSourceMap::new(code.to_vec(), Vec::new()));
  assert_eq!(
    buffer_output(|buffer| parcel_asset_get_map(buffer, handle)),
    None
  );

  parcel_asset_get_map(ptr::null_mut(), handle);
  assert_eq!(
    buffer_output(|buffer| parcel_asset_get_map(buffer, 0)),
    None
  );
}

#[test]
fn asset_accessors_return_content_metadata_and_optional_values() {
  let target = target_fixture();
  let mut asset = asset_fixture(target.clone());
  let handle = asset_handle(&asset);

  let (content, is_utf8) =
    buffer_output(|buffer| parcel_asset_get_content(buffer, handle, 0, ptr::null_mut())).unwrap();
  assert_eq!(content, b"hello ABI");
  assert!(!is_utf8);

  let (content, is_utf8) =
    buffer_output(|buffer| parcel_asset_get_content_utf8(buffer, handle, 0, ptr::null_mut()))
      .unwrap();
  assert_eq!(content, b"hello ABI");
  assert!(is_utf8);

  assert_eq!(
    string_output(|buffer| parcel_asset_get_type(buffer, handle)).as_deref(),
    Some("css")
  );
  assert_eq!(
    string_output(|buffer| parcel_asset_get_file_path(buffer, handle, 0)).as_deref(),
    Some(test_utils::path("/project/src/index.css").to_str().unwrap())
  );
  assert_eq!(
    string_output(|buffer| parcel_asset_get_query(buffer, handle)).as_deref(),
    Some("transform=true&lang=en")
  );
  assert_eq!(
    string_output(|buffer| parcel_asset_get_pipeline(buffer, handle)).as_deref(),
    Some("test-pipeline")
  );
  assert_eq!(
    parcel_asset_get_bundle_behavior(handle),
    BundleBehavior::PARCEL_BUNDLE_BEHAVIOR_ISOLATED
  );
  assert_eq!(parcel_asset_get_flags(handle), asset.flags.bits());
  assert_eq!(
    string_output(|buffer| parcel_asset_get_unique_key(buffer, handle)).as_deref(),
    Some("asset-key")
  );
  assert_eq!(
    parcel_asset_get_target(handle),
    Arc::as_ptr(&target) as Target
  );

  let behavior_cases = [
    (
      CoreBundleBehavior::None,
      BundleBehavior::PARCEL_BUNDLE_BEHAVIOR_NONE,
    ),
    (
      CoreBundleBehavior::Inline,
      BundleBehavior::PARCEL_BUNDLE_BEHAVIOR_INLINE,
    ),
    (
      CoreBundleBehavior::Isolated,
      BundleBehavior::PARCEL_BUNDLE_BEHAVIOR_ISOLATED,
    ),
  ];
  for (core, abi) in behavior_cases {
    asset.bundle_behavior = core;
    assert_eq!(parcel_asset_get_bundle_behavior(asset_handle(&asset)), abi);
    assert_eq!(CoreBundleBehavior::from(abi), core);
  }

  asset.pipeline = None;
  asset.unique_key = None;
  asset.loc.url = SourceUrl::from_path(&path("/project/src/index.css"));
  let handle = asset_handle(&asset);
  assert!(string_output(|buffer| parcel_asset_get_query(buffer, handle)).is_none());
  assert!(string_output(|buffer| parcel_asset_get_pipeline(buffer, handle)).is_none());
  assert!(string_output(|buffer| parcel_asset_get_unique_key(buffer, handle)).is_none());

  parcel_asset_get_content(ptr::null_mut(), handle, 0, ptr::null_mut());
  parcel_asset_get_type(ptr::null_mut(), handle);
  parcel_asset_get_file_path(ptr::null_mut(), handle, 0);
  parcel_asset_get_query(ptr::null_mut(), handle);
  parcel_asset_get_pipeline(ptr::null_mut(), handle);
  parcel_asset_get_unique_key(ptr::null_mut(), handle);
}

extern "C" fn read_custom_content(
  content: *const c_void,
  buffer: *mut Buffer,
  _diagnostic: *mut DiagnosticOptions,
) {
  let value = unsafe { &*(content as *const String) };
  parcel_buffer_write_utf8(buffer, value.as_ptr(), value.len());
}

extern "C" fn free_custom_content(content: *mut c_void) {
  drop(unsafe { Box::from_raw(content as *mut String) });
}

#[test]
fn custom_content_accessor_distinguishes_and_returns_custom_content() {
  let target = target_fixture();
  let regular_asset = asset_fixture(target.clone());
  let mut ty = [0; 16];
  let mut content = ptr::null_mut();
  assert!(!parcel_asset_get_custom_content(
    &mut ty,
    &mut content,
    asset_handle(&regular_asset),
  ));
  assert!(!parcel_asset_get_custom_content(
    ptr::null_mut(),
    &mut content,
    asset_handle(&regular_asset),
  ));

  let mut asset = asset_fixture(target);
  let expected_ty = *b"parcel-test-type";
  let boxed = Box::new(String::from("custom value"));
  let expected_content = Box::into_raw(boxed) as *mut c_void;
  parcel_asset_set_custom_content(
    asset_mut_handle(&mut asset),
    &expected_ty,
    expected_content,
    Some(read_custom_content),
    None,
    Some(free_custom_content),
  );

  assert!(parcel_asset_get_custom_content(
    &mut ty,
    &mut content,
    asset_handle(&asset),
  ));
  assert_eq!(ty, expected_ty);
  assert_eq!(content, expected_content);
  // Opaque content keeps the input estimate, even when its printed size differs.
  assert_eq!(asset.content.estimate_size().unwrap(), b"hello ABI".len());
  assert_eq!(
    string_output(|buffer| parcel_asset_get_content_utf8(
      buffer,
      asset_handle(&asset),
      0,
      ptr::null_mut()
    ))
    .as_deref(),
    Some("custom value")
  );
}

#[test]
fn target_accessors_map_every_enum_variant_and_return_fields() {
  let environment_cases = [
    (CoreEnvironment::Browser, Environment::PARCEL_ENV_BROWSER),
    (
      CoreEnvironment::WebWorker,
      Environment::PARCEL_ENV_WEB_WORKER,
    ),
    (
      CoreEnvironment::ServiceWorker,
      Environment::PARCEL_ENV_SERVICE_WORKER,
    ),
    (CoreEnvironment::Worklet, Environment::PARCEL_ENV_WORKLET),
    (CoreEnvironment::Node, Environment::PARCEL_ENV_NODE),
    (
      CoreEnvironment::ElectronMain,
      Environment::PARCEL_ENV_ELECTRON_MAIN,
    ),
    (
      CoreEnvironment::ElectronRenderer,
      Environment::PARCEL_ENV_ELECTRON_RENDERER,
    ),
  ];
  for (core, abi) in environment_cases {
    let target = CoreTarget {
      environment: core,
      ..Default::default()
    };
    assert_eq!(parcel_target_get_environment(target_handle(&target)), abi);
    assert_eq!(CoreEnvironment::from(abi), core);
  }
  // Deprecated values plugins may still pass.
  assert_eq!(
    CoreEnvironment::from(Environment::PARCEL_ENV_REACT_CLIENT),
    CoreEnvironment::Browser
  );
  assert_eq!(
    CoreEnvironment::from(Environment::PARCEL_ENV_REACT_SERVER),
    CoreEnvironment::Node
  );

  let output_format_cases = [
    (
      CoreOutputFormat::Global,
      OutputFormat::PARCEL_OUTPUT_FORMAT_GLOBAL,
    ),
    (
      CoreOutputFormat::Commonjs,
      OutputFormat::PARCEL_OUTPUT_FORMAT_COMMONJS,
    ),
    (
      CoreOutputFormat::Esmodule,
      OutputFormat::PARCEL_OUTPUT_FORMAT_ESMODULE,
    ),
  ];
  for (core, abi) in output_format_cases {
    let target = CoreTarget {
      output_format: core,
      ..Default::default()
    };
    assert_eq!(parcel_target_get_output_format(target_handle(&target)), abi);
    assert_eq!(CoreOutputFormat::from(abi), core);
  }

  let source_type_cases = [
    (
      CoreSourceType::Module,
      SourceType::PARCEL_SOURCE_TYPE_MODULE,
    ),
    (
      CoreSourceType::Script,
      SourceType::PARCEL_SOURCE_TYPE_SCRIPT,
    ),
  ];
  for (core, abi) in source_type_cases {
    let target = CoreTarget {
      source_type: core,
      ..Default::default()
    };
    assert_eq!(parcel_target_get_source_type(target_handle(&target)), abi);
    assert_eq!(CoreSourceType::from(abi), core);
  }

  let target = target_fixture();
  let handle = target_handle(&target);
  assert_eq!(parcel_target_get_env_flags(handle), target.flags.bits());
  assert_eq!(
    string_output(|buffer| parcel_target_get_public_url(buffer, handle)).as_deref(),
    Some("/assets")
  );
  assert_eq!(
    string_output(|buffer| parcel_target_get_dist_dir(buffer, handle, 0)).as_deref(),
    Some(test_utils::path("/project/dist").to_str().unwrap())
  );
  parcel_target_get_public_url(ptr::null_mut(), handle);
  parcel_target_get_dist_dir(ptr::null_mut(), handle, 0);
}

#[test]
fn target_engines_pack_versions_and_leave_unset_ones_zero() {
  let target = target_fixture();
  let mut engines = Engines {
    size: size_of::<Engines>(),
    ..Default::default()
  };
  parcel_target_get_engines(&mut engines, target_handle(&target));
  assert_eq!(
    engines,
    Engines {
      chrome: 100 << 8,
      safari: 15 << 8 | 4,
      node: 18 << 8 | 2,
      ..Default::default()
    }
  );

  // A null target leaves every engine unset.
  let mut engines = Engines {
    chrome: 1,
    ..Default::default()
  };
  parcel_target_get_engines(&mut engines, 0);
  assert_eq!(engines, Engines::default());
  parcel_target_get_engines(ptr::null_mut(), target_handle(&target));

  // A caller that forgot to set `size` gets nothing written.
  let mut engines = Engines {
    size: 0,
    ..Default::default()
  };
  parcel_target_get_engines(&mut engines, target_handle(&target));
  assert_eq!(engines.chrome, 0);
}

#[test]
fn dependency_accessors_return_values_and_map_every_enum_variant() {
  let target = target_fixture();
  let dependency = dependency_fixture(target.clone());
  let handle = dependency_handle(&dependency);

  assert_eq!(
    string_output(|buffer| parcel_dep_get_specifier(buffer, handle)).as_deref(),
    Some("./dependency.js")
  );
  assert_eq!(
    parcel_dep_get_flags(handle),
    u16::from(dependency.flags.bits())
  );
  assert_eq!(
    parcel_dep_get_conditions(handle),
    (CoreExportsCondition::IMPORT | CoreExportsCondition::BROWSER).bits()
  );
  assert_eq!(parcel_dep_get_custom_condition_count(handle), 1);
  assert_eq!(
    string_output(|buffer| parcel_dep_get_custom_condition(buffer, handle, 0)).as_deref(),
    Some("custom")
  );
  assert_eq!(
    string_output(|buffer| parcel_dep_get_custom_condition(buffer, handle, 1)),
    None
  );
  assert_eq!(parcel_dep_get_custom_condition_count(0), 0);
  for (core, abi) in [
    (
      ImportType::JavaScript,
      crate::ImportType::PARCEL_IMPORT_TYPE_JAVASCRIPT,
    ),
    (
      ImportType::StyleSheet,
      crate::ImportType::PARCEL_IMPORT_TYPE_STYLESHEET,
    ),
    (ImportType::Url, crate::ImportType::PARCEL_IMPORT_TYPE_URL),
    (ImportType::Text, crate::ImportType::PARCEL_IMPORT_TYPE_TEXT),
    (
      ImportType::Bytes,
      crate::ImportType::PARCEL_IMPORT_TYPE_BYTES,
    ),
    (ImportType::None, crate::ImportType::PARCEL_IMPORT_TYPE_NONE),
  ] {
    let dependency = CoreDependency {
      import_type: core,
      ..dependency.clone()
    };
    assert_eq!(
      parcel_dep_get_import_type(dependency_handle(&dependency)),
      abi
    );
  }
  assert_eq!(
    string_output(|buffer| parcel_dep_get_source_path(buffer, handle, 0)).as_deref(),
    Some(test_utils::path("/project/src/source.js").to_str().unwrap())
  );
  assert_eq!(
    string_output(|buffer| parcel_dep_get_resolve_from(buffer, handle, 0)).as_deref(),
    Some(
      test_utils::path("/project/src/resolve-from.js")
        .to_str()
        .unwrap()
    )
  );
  assert_eq!(
    parcel_dep_get_target(handle),
    Arc::as_ptr(&target) as Target
  );

  let specifier_cases = [
    (CoreSpecifierType::Esm, SpecifierType::PARCEL_SPECIFIER_ESM),
    (
      CoreSpecifierType::Commonjs,
      SpecifierType::PARCEL_SPECIFIER_COMMONJS,
    ),
    (CoreSpecifierType::Url, SpecifierType::PARCEL_SPECIFIER_URL),
    (
      CoreSpecifierType::Custom,
      SpecifierType::PARCEL_SPECIFIER_CUSTOM,
    ),
  ];
  for (core, abi) in specifier_cases {
    let mut dependency = dependency_fixture(target.clone());
    dependency.specifier_type = core;
    assert_eq!(
      parcel_dep_get_specifier_type(dependency_handle(&dependency)),
      abi
    );
    assert_eq!(CoreSpecifierType::from(abi), core);
  }

  let priority_cases = [
    (CorePriority::Sync, Priority::PARCEL_PRIORITY_SYNC),
    (CorePriority::Parallel, Priority::PARCEL_PRIORITY_PARALLEL),
    (CorePriority::Lazy, Priority::PARCEL_PRIORITY_LAZY),
  ];
  for (core, abi) in priority_cases {
    let mut dependency = dependency_fixture(target.clone());
    dependency.priority = core;
    assert_eq!(parcel_dep_get_priority(dependency_handle(&dependency)), abi);
    assert_eq!(CorePriority::from(abi), core);
  }

  let behavior_cases = [
    (
      CoreBundleBehavior::None,
      BundleBehavior::PARCEL_BUNDLE_BEHAVIOR_NONE,
    ),
    (
      CoreBundleBehavior::Inline,
      BundleBehavior::PARCEL_BUNDLE_BEHAVIOR_INLINE,
    ),
    (
      CoreBundleBehavior::Isolated,
      BundleBehavior::PARCEL_BUNDLE_BEHAVIOR_ISOLATED,
    ),
  ];
  for (core, abi) in behavior_cases {
    let mut dependency = dependency_fixture(target.clone());
    dependency.bundle_behavior = core;
    assert_eq!(
      parcel_dep_get_bundle_behavior(dependency_handle(&dependency)),
      abi
    );
    assert_eq!(CoreBundleBehavior::from(abi), core);
  }

  let mut fallback = dependency_fixture(target.clone());
  fallback.resolve_from = None;
  assert_eq!(
    string_output(|buffer| parcel_dep_get_resolve_from(buffer, dependency_handle(&fallback), 0))
      .as_deref(),
    Some(test_utils::path("/project/src/source.js").to_str().unwrap())
  );
  fallback.loc = None;
  assert!(
    string_output(|buffer| parcel_dep_get_source_path(buffer, dependency_handle(&fallback), 0))
      .is_none()
  );
  assert!(
    string_output(|buffer| parcel_dep_get_resolve_from(buffer, dependency_handle(&fallback), 0))
      .is_none()
  );

  let mut asset = asset_fixture(target);
  asset.dependencies.push(dependency);
  let asset_handle = asset_handle(&asset);
  assert_eq!(parcel_asset_get_dependency_count(asset_handle), 1);
  assert_eq!(
    parcel_asset_get_dependency(asset_handle, 0),
    dependency_handle(&asset.dependencies[0])
  );
  assert_eq!(parcel_asset_get_dependency(asset_handle, 1), 0);
  assert_eq!(parcel_asset_get_dependency_count(0), 0);
  assert_eq!(parcel_asset_get_dependency(0, 0), 0);
  parcel_dep_get_specifier(ptr::null_mut(), handle);
  parcel_dep_get_source_path(ptr::null_mut(), handle, 0);
  parcel_dep_get_resolve_from(ptr::null_mut(), handle, 0);
}

#[test]
fn bundle_accessors_return_fields_urls_indices_and_fallbacks() {
  let target = target_fixture();
  let bundle = bundle_fixture(
    target.clone(),
    Some(
      test_utils::path("/project/dist/chunks/app.js")
        .to_str()
        .unwrap(),
    ),
  );
  let mut from = bundle_fixture(
    target.clone(),
    Some(test_utils::path("/project/dist/index.js").to_str().unwrap()),
  );
  from.id = 1;
  let handle = bundle_handle(&bundle);
  let from_handle = bundle_handle(&from);

  assert_eq!(
    string_output(|buffer| parcel_bundle_get_type(buffer, handle)).as_deref(),
    Some("js")
  );
  assert_eq!(
    parcel_bundle_get_target(handle),
    Arc::as_ptr(&target) as Target
  );
  assert_eq!(
    parcel_bundle_get_bundle_behavior(handle),
    BundleBehavior::PARCEL_BUNDLE_BEHAVIOR_INLINE
  );
  assert_eq!(parcel_bundle_get_flags(handle), bundle.flags.bits());
  assert_eq!(
    string_output(|buffer| parcel_bundle_get_dist_path(buffer, handle)).as_deref(),
    Some(
      test_utils::path("/project/dist/chunks/app.js")
        .to_str()
        .unwrap()
    )
  );
  assert_eq!(parcel_bundle_get_asset_count(handle), 2);
  assert_eq!(parcel_bundle_get_asset(handle, 0), 2);
  assert_eq!(parcel_bundle_get_asset(handle, 1), 5);
  assert_eq!(
    parcel_bundle_get_asset(handle, 2),
    PARCEL_INVALID_ASSET_INDEX
  );
  assert_eq!(parcel_bundle_get_entry_asset_count(handle), 1);
  assert_eq!(parcel_bundle_get_entry_asset(handle, 0), 5);
  assert_eq!(
    parcel_bundle_get_entry_asset(handle, 1),
    PARCEL_INVALID_ASSET_INDEX
  );
  assert_eq!(parcel_bundle_get_main_entry_asset(handle), 5);
  assert_eq!(
    string_output(|buffer| parcel_bundle_get_name(buffer, handle)).as_deref(),
    Some(bundle.name().as_str())
  );
  assert_eq!(
    string_output(|buffer| parcel_bundle_get_absolute_url(buffer, handle)).as_deref(),
    Some(bundle.absolute_url().as_str())
  );
  assert_eq!(
    string_output(|buffer| parcel_bundle_get_relative_url(buffer, handle, from_handle)).as_deref(),
    bundle.relative_url(&from).as_deref()
  );
  assert_eq!(
    string_output(|buffer| parcel_bundle_get_relative_specifier(buffer, handle, from_handle))
      .as_deref(),
    bundle.relative_specifier(&from).as_deref()
  );
  assert_eq!(
    string_output(|buffer| parcel_bundle_get_stable_key(buffer, handle)).as_deref(),
    Some("chunks/app.js")
  );
  assert_eq!(
    string_output(|buffer| parcel_bundle_get_hash_reference(buffer, handle)),
    Some(bundle.hash_reference())
  );

  // While `from` is being packaged, only the bundles it declared are available.
  from.begin_packaging(vec![]);
  assert!(
    string_output(|buffer| parcel_bundle_get_relative_url(buffer, handle, from_handle)).is_none()
  );
  assert!(
    string_output(|buffer| parcel_bundle_get_relative_specifier(buffer, handle, from_handle))
      .is_none()
  );
  from.begin_packaging(vec![bundle.id]);
  assert_eq!(
    string_output(|buffer| parcel_bundle_get_relative_url(buffer, handle, from_handle)).as_deref(),
    Some("chunks/app.js")
  );
  from.end_packaging();

  // A pending bundle's name is unavailable until its final path is set.
  let pending = bundle_fixture(
    target.clone(),
    Some(
      test_utils::path("/project/dist/pending-template.js")
        .to_str()
        .unwrap(),
    ),
  );
  let pending_handle = bundle_handle(&pending);
  pending.name_state.mark_pending();
  assert!(string_output(|buffer| parcel_bundle_get_name(buffer, pending_handle)).is_none());
  assert!(string_output(|buffer| parcel_bundle_get_absolute_url(buffer, pending_handle)).is_none());
  assert!(
    string_output(|buffer| parcel_bundle_get_relative_url(buffer, pending_handle, from_handle))
      .is_none()
  );
  assert_eq!(
    string_output(|buffer| parcel_bundle_get_stable_key(buffer, pending_handle)).as_deref(),
    Some("pending-template.js")
  );
  pending.set_final_path(path("/project/dist/pending-final.js"));
  assert_eq!(
    string_output(|buffer| parcel_bundle_get_name(buffer, pending_handle)).as_deref(),
    Some("pending-final.js")
  );
  assert_eq!(
    string_output(|buffer| parcel_bundle_get_dist_path(buffer, pending_handle)).as_deref(),
    Some(
      test_utils::path("/project/dist/pending-final.js")
        .to_str()
        .unwrap()
    )
  );

  let behavior_cases = [
    (
      CoreBundleBehavior::None,
      BundleBehavior::PARCEL_BUNDLE_BEHAVIOR_NONE,
    ),
    (
      CoreBundleBehavior::Inline,
      BundleBehavior::PARCEL_BUNDLE_BEHAVIOR_INLINE,
    ),
    (
      CoreBundleBehavior::Isolated,
      BundleBehavior::PARCEL_BUNDLE_BEHAVIOR_ISOLATED,
    ),
  ];
  for (core, abi) in behavior_cases {
    let mut bundle = bundle_fixture(target.clone(), None);
    bundle.bundle_behavior = core;
    assert_eq!(
      parcel_bundle_get_bundle_behavior(bundle_handle(&bundle)),
      abi
    );
    assert_eq!(CoreBundleBehavior::from(abi), core);
  }

  let mut unnamed = bundle_fixture(target, None);
  unnamed.main_entry_asset = None;
  let unnamed_handle = bundle_handle(&unnamed);
  assert!(string_output(|buffer| parcel_bundle_get_dist_path(buffer, unnamed_handle)).is_none());
  assert!(string_output(|buffer| parcel_bundle_get_name(buffer, unnamed_handle)).is_none());
  assert!(string_output(|buffer| parcel_bundle_get_absolute_url(buffer, unnamed_handle)).is_none());
  assert!(string_output(|buffer| parcel_bundle_get_stable_key(buffer, unnamed_handle)).is_none());
  assert!(
    string_output(|buffer| parcel_bundle_get_relative_url(buffer, unnamed_handle, from_handle))
      .is_none()
  );
  assert!(
    string_output(|buffer| {
      parcel_bundle_get_relative_specifier(buffer, handle, unnamed_handle)
    })
    .is_none()
  );
  assert_eq!(
    parcel_bundle_get_main_entry_asset(unnamed_handle),
    PARCEL_INVALID_ASSET_INDEX
  );

  assert_eq!(parcel_bundle_get_target(0), 0);
  assert_eq!(
    parcel_bundle_get_bundle_behavior(0),
    BundleBehavior::PARCEL_BUNDLE_BEHAVIOR_NONE
  );
  assert_eq!(parcel_bundle_get_flags(0), 0);
  assert_eq!(parcel_bundle_get_asset_count(0), 0);
  assert_eq!(parcel_bundle_get_entry_asset_count(0), 0);
  assert_eq!(parcel_bundle_get_asset(0, 0), PARCEL_INVALID_ASSET_INDEX);
  assert_eq!(
    parcel_bundle_get_entry_asset(0, 0),
    PARCEL_INVALID_ASSET_INDEX
  );
  assert_eq!(
    parcel_bundle_get_main_entry_asset(0),
    PARCEL_INVALID_ASSET_INDEX
  );
  assert!(string_output(|buffer| parcel_bundle_get_type(buffer, 0)).is_none());
  assert!(string_output(|buffer| parcel_bundle_get_dist_path(buffer, 0)).is_none());
  assert!(string_output(|buffer| parcel_bundle_get_name(buffer, 0)).is_none());
  assert!(string_output(|buffer| parcel_bundle_get_absolute_url(buffer, 0)).is_none());
  assert!(string_output(|buffer| parcel_bundle_get_stable_key(buffer, 0)).is_none());
  assert!(string_output(|buffer| parcel_bundle_get_hash_reference(buffer, 0)).is_none());
  assert!(string_output(|buffer| parcel_bundle_get_relative_url(buffer, 0, from_handle)).is_none());
  assert!(
    string_output(|buffer| parcel_bundle_get_relative_specifier(buffer, handle, 0)).is_none()
  );
}

#[test]
fn bundle_graph_accessors_cover_every_dependency_resolution() {
  let target = target_fixture();
  let mut source = asset_fixture(target.clone());
  let mut resolved = asset_fixture(target.clone());
  resolved.loc.url = SourceUrl::from_path(&path("/project/src/resolved.js"));

  let deferred_request = Arc::new(AssetRequest {
    loc: SourceLocation {
      url: SourceUrl::from_path(&path("/project/src/deferred.js")),
      ..Default::default()
    },
    ty: AssetType::Js,
    pipeline: None,
    target: target.clone(),
    content: Arc::new(BufferContent::new(Vec::new())),
    side_effects: true,
    unique_key: None,
    tags: Default::default(),
  });

  for resolution in [
    DependencyResolution::None,
    DependencyResolution::Deferred(deferred_request),
    DependencyResolution::External,
    DependencyResolution::Excluded,
    DependencyResolution::Asset(AssetNodeIndex::from_index(1)),
    DependencyResolution::None,
  ] {
    let mut dependency = dependency_fixture(target.clone());
    dependency.resolution = resolution;
    source.dependencies.push(dependency);
  }

  let assets = vec![source, resolved];
  let bundle = bundle_fixture(
    target,
    Some(test_utils::path("/project/dist/app.js").to_str().unwrap()),
  );
  let mut bundle_resolutions = HashMap::new();
  bundle_resolutions.insert(
    DependencyId {
      asset: CoreAssetIndex(0),
      dependency: 5,
    },
    parcel_core::BundleGraphDependencyResolution::Bundle {
      bundle_index: 0,
      asset_index: CoreAssetIndex(0),
    },
  );
  let graph = CoreBundleGraph::new(
    AssetGraph {
      asset_nodes: Cow::Owned(
        assets
          .iter()
          .enumerate()
          .map(|(index, asset)| AssetNode::from_asset(CoreAssetIndex::from_index(index), asset))
          .collect(),
      ),
      assets: Cow::Owned(assets),
      entries: Cow::Owned(Vec::new()),
      asset_ids: Default::default(),
    },
    vec![bundle],
    bundle_resolutions,
    path("/project"),
  );
  let handle = &graph as *const CoreBundleGraph as BundleGraph;

  assert_eq!(parcel_bundle_graph_get_asset_count(handle), 2);
  assert_eq!(
    parcel_bundle_graph_get_asset(handle, 0),
    &graph.asset_graph.assets[0] as *const CoreAsset as Asset
  );
  assert_eq!(parcel_bundle_graph_get_asset(handle, 2), 0);
  assert_eq!(parcel_bundle_graph_get_bundle_count(handle), 1);
  assert_eq!(
    parcel_bundle_graph_get_bundle(handle, 0),
    &graph.bundles[0] as *const CoreBundle as Bundle
  );
  assert_eq!(parcel_bundle_graph_get_bundle(handle, 1), 0);

  let expected = [
    BundleGraphResolutionType::PARCEL_BUNDLE_GRAPH_RESOLUTION_NONE,
    BundleGraphResolutionType::PARCEL_BUNDLE_GRAPH_RESOLUTION_DEFERRED,
    BundleGraphResolutionType::PARCEL_BUNDLE_GRAPH_RESOLUTION_EXTERNAL,
    BundleGraphResolutionType::PARCEL_BUNDLE_GRAPH_RESOLUTION_EXCLUDED,
    BundleGraphResolutionType::PARCEL_BUNDLE_GRAPH_RESOLUTION_ASSET,
    BundleGraphResolutionType::PARCEL_BUNDLE_GRAPH_RESOLUTION_BUNDLE,
  ];
  for (dependency_index, resolution_type) in expected.into_iter().enumerate() {
    let result = dependency_resolution(handle, 0, dependency_index);
    assert_eq!(result.resolution_type, resolution_type);
    if dependency_index == 4 {
      assert_eq!(result.asset, 1);
    }
    if dependency_index == 5 {
      assert_eq!(result.bundle, 0);
    }
  }

  assert_eq!(parcel_bundle_graph_get_asset_count(0), 0);
  assert_eq!(parcel_bundle_graph_get_asset(0, 0), 0);
  assert_eq!(parcel_bundle_graph_get_bundle_count(0), 0);
  assert_eq!(parcel_bundle_graph_get_bundle(0, 0), 0);
  assert_eq!(
    dependency_resolution(0, 0, 0).resolution_type,
    BundleGraphResolutionType::PARCEL_BUNDLE_GRAPH_RESOLUTION_INVALID
  );
  assert_eq!(
    dependency_resolution(handle, 2, 0).resolution_type,
    BundleGraphResolutionType::PARCEL_BUNDLE_GRAPH_RESOLUTION_INVALID
  );
  assert_eq!(
    dependency_resolution(handle, 0, 6).resolution_type,
    BundleGraphResolutionType::PARCEL_BUNDLE_GRAPH_RESOLUTION_INVALID
  );

  // A plugin built against a newer header passes a larger struct. Parcel fills in
  // what it knows and leaves the rest alone.
  #[repr(C)]
  struct Newer {
    resolution: BundleGraphDependencyResolution,
    extra: u64,
  }
  let mut newer = Newer {
    resolution: BundleGraphDependencyResolution {
      size: size_of::<Newer>(),
      ..Default::default()
    },
    extra: 7,
  };
  parcel_bundle_graph_get_dependency_resolution(&mut newer.resolution, handle, 0, 4);
  assert_eq!(newer.resolution.size, size_of::<Newer>());
  assert_eq!(
    newer.resolution.resolution_type,
    BundleGraphResolutionType::PARCEL_BUNDLE_GRAPH_RESOLUTION_ASSET
  );
  assert_eq!(newer.resolution.asset, 1);
  assert_eq!(newer.extra, 7);

  // One that forgot to set `size` gets nothing written, rather than an overrun.
  let mut unsized_resolution = BundleGraphDependencyResolution {
    size: 0,
    asset: 42,
    ..Default::default()
  };
  parcel_bundle_graph_get_dependency_resolution(&mut unsized_resolution, handle, 0, 4);
  assert_eq!(unsized_resolution.size, 0);
  assert_eq!(unsized_resolution.asset, 42);
}

fn dependency_resolution(
  bundle_graph: BundleGraph,
  asset: AssetIndex,
  dependency_index: usize,
) -> BundleGraphDependencyResolution {
  let mut resolution = BundleGraphDependencyResolution::default();
  parcel_bundle_graph_get_dependency_resolution(
    &mut resolution,
    bundle_graph,
    asset,
    dependency_index,
  );
  resolution
}

#[test]
fn bundle_graph_iterates_resolved_dependencies_with_a_cursor() {
  let target = target_fixture();
  let mut source = asset_fixture(target.clone());
  // Dependency 0 has side effects, so its own resolution comes first. Dependency 1 is side
  // effect free, so only what its imported symbols resolved to is included.
  for (resolved, flags) in [
    (1, CoreDependencyFlags::SIDE_EFFECTS),
    (2, CoreDependencyFlags::empty()),
  ] {
    let mut dependency = dependency_fixture(target.clone());
    dependency.flags = flags;
    dependency.resolution = DependencyResolution::Asset(AssetNodeIndex::from_index(resolved));
    source.dependencies.push(dependency);
  }
  source.symbols.imports = [(0, 3), (1, 2)]
    .into_iter()
    .map(|(dep_index, asset)| parcel_core::ImportedSymbol {
      dep_index,
      symbol: parcel_core::SymbolName::Namespace,
      resolved: parcel_core::SymbolResolution::Namespace {
        asset_index: CoreAssetIndex(asset),
      },
      owners: Vec::new(),
      members: None,
    })
    .collect();
  let mut assets = vec![source];
  assets.extend((0..3).map(|_| asset_fixture(target.clone())));

  let graph = CoreBundleGraph::new(
    AssetGraph {
      asset_nodes: Cow::Owned(
        assets
          .iter()
          .enumerate()
          .map(|(index, asset)| AssetNode::from_asset(CoreAssetIndex::from_index(index), asset))
          .collect(),
      ),
      assets: Cow::Owned(assets),
      entries: Cow::Owned(Vec::new()),
      asset_ids: Default::default(),
    },
    Vec::new(),
    HashMap::new(),
    path("/project"),
  );
  let handle = &graph as *const CoreBundleGraph as BundleGraph;

  let collect = |asset: AssetIndex| {
    let mut cursor = 0u64;
    let mut out = Vec::new();
    let mut dependency = ResolvedDependency::default();
    while parcel_bundle_graph_get_next_resolved_dependency(
      &mut dependency,
      handle,
      asset,
      &mut cursor,
    ) {
      out.push((dependency.dependency_index, dependency.asset));
    }
    out
  };
  assert_eq!(collect(0), vec![(0, 1), (0, 3), (1, 2)]);
  assert_eq!(collect(1), vec![]);
  assert_eq!(collect(4), vec![]);

  let mut dependency = ResolvedDependency::default();
  let mut cursor = 0u64;
  assert!(!parcel_bundle_graph_get_next_resolved_dependency(
    &mut dependency,
    0,
    0,
    &mut cursor
  ));
  assert!(!parcel_bundle_graph_get_next_resolved_dependency(
    ptr::null_mut(),
    handle,
    0,
    &mut cursor
  ));
  assert!(!parcel_bundle_graph_get_next_resolved_dependency(
    &mut dependency,
    handle,
    0,
    ptr::null_mut()
  ));
  assert_eq!(cursor, 0);

  // A garbage cursor ends the sequence rather than reading out of bounds.
  for garbage in [u64::MAX, 0xffff_fffe, 1 << 40] {
    let mut cursor = garbage;
    while parcel_bundle_graph_get_next_resolved_dependency(&mut dependency, handle, 0, &mut cursor)
    {
    }
  }

  // One that forgot to set `size` gets nothing written, and the cursor doesn't advance.
  let mut unsized_dependency = ResolvedDependency {
    size: 0,
    asset: 42,
    ..Default::default()
  };
  let mut cursor = 0u64;
  assert!(!parcel_bundle_graph_get_next_resolved_dependency(
    &mut unsized_dependency,
    handle,
    0,
    &mut cursor
  ));
  assert_eq!(unsized_dependency.asset, 42);
  assert_eq!(cursor, 0);
}

#[test]
fn options_accessors_return_project_root_and_environment_values() {
  let mut options = ParcelOptions {
    project_root: path("/project"),
    ..Default::default()
  };
  options.env.insert("NODE_ENV".into(), "test".into());
  let context = OptionsContext::new(&options);
  let handle = context.handle();

  assert_eq!(
    string_output(|buffer| parcel_options_get_project_root(buffer, handle)).as_deref(),
    Some(test_utils::path("/project").to_str().unwrap())
  );
  assert_eq!(
    string_output(|buffer| {
      parcel_options_get_env(buffer, handle, b"NODE_ENV".as_ptr(), b"NODE_ENV".len())
    })
    .as_deref(),
    Some("test")
  );
  assert!(
    string_output(|buffer| {
      parcel_options_get_env(buffer, handle, b"MISSING".as_ptr(), b"MISSING".len())
    })
    .is_none()
  );
  assert!(string_output(|buffer| parcel_options_get_env(buffer, handle, ptr::null(), 0)).is_none());
  parcel_options_get_project_root(ptr::null_mut(), handle);
  parcel_options_get_mode(ptr::null_mut(), handle);
}

#[test]
fn options_accessors_return_mode_hmr_and_log_level() {
  for (mode, name) in [
    (parcel_core::BuildMode::Development, "development"),
    (parcel_core::BuildMode::Production, "production"),
    (parcel_core::BuildMode::Other("staging".into()), "staging"),
  ] {
    let options = ParcelOptions {
      mode,
      ..Default::default()
    };
    let context = OptionsContext::new(&options);
    assert_eq!(
      string_output(|buffer| parcel_options_get_mode(buffer, context.handle())).as_deref(),
      Some(name)
    );
  }

  let options = ParcelOptions::default();
  let context = OptionsContext::new(&options);
  assert!(!parcel_options_get_hmr(context.handle()));
  let options = ParcelOptions {
    hmr: Some(parcel_core::HmrOptions {
      host: "localhost".into(),
      port: 1234,
    }),
    ..Default::default()
  };
  let context = OptionsContext::new(&options);
  assert!(parcel_options_get_hmr(context.handle()));

  for (core, abi) in [
    (
      parcel_core::LogLevel::None,
      crate::LogLevel::PARCEL_LOG_NONE,
    ),
    (
      parcel_core::LogLevel::Error,
      crate::LogLevel::PARCEL_LOG_ERROR,
    ),
    (
      parcel_core::LogLevel::Warn,
      crate::LogLevel::PARCEL_LOG_WARN,
    ),
    (
      parcel_core::LogLevel::Info,
      crate::LogLevel::PARCEL_LOG_INFO,
    ),
    (
      parcel_core::LogLevel::Verbose,
      crate::LogLevel::PARCEL_LOG_VERBOSE,
    ),
  ] {
    let options = ParcelOptions {
      log_level: core,
      ..Default::default()
    };
    let context = OptionsContext::new(&options);
    assert_eq!(parcel_options_get_log_level(context.handle()), abi);
  }
}

// ── Reporter events ──────────────────────────────────────────────────────────

fn diagnostics_fixture() -> Vec<parcel_core::Diagnostic> {
  vec![
    parcel_core::Diagnostic {
      message: "something went wrong".into(),
      origin: Some("@acme/plugin".into()),
      hints: vec!["try turning it off and on again".into(), "or don't".into()],
      severity: parcel_core::DiagnosticSeverity::Warning,
      ..parcel_core::Diagnostic::from_message(String::new())
    },
    parcel_core::Diagnostic::from_message("and so did this".into()),
  ]
}

/// Builds a handle the way `CPlugin::report` does, and runs `call` against it.
fn with_diagnostics(diagnostics: &[parcel_core::Diagnostic], call: impl FnOnce(DiagnosticsRef)) {
  let view = crate::diagnostics::DiagnosticsView::read_only(Cow::Borrowed(diagnostics));
  call(view.handle());
}

#[test]
fn diagnostics_accessors_read_the_list() {
  let diagnostics = diagnostics_fixture();
  with_diagnostics(&diagnostics, |handle| {
    assert_eq!(parcel_diagnostics_get_count(handle), 2);

    assert_eq!(
      string_output(|buffer| parcel_diagnostic_get_message(buffer, handle, 0)).as_deref(),
      Some("something went wrong")
    );
    assert_eq!(
      parcel_diagnostic_get_severity(handle, 0),
      DiagnosticSeverity::PARCEL_SEVERITY_WARNING
    );
    assert_eq!(
      string_output(|buffer| parcel_diagnostic_get_origin(buffer, handle, 0)).as_deref(),
      Some("@acme/plugin")
    );

    assert_eq!(parcel_diagnostic_get_hint_count(handle, 0), 2);
    assert_eq!(
      string_output(|buffer| parcel_diagnostic_get_hint(buffer, handle, 0, 1)).as_deref(),
      Some("or don't")
    );

    // The second diagnostic has neither an origin nor hints.
    assert_eq!(
      string_output(|buffer| parcel_diagnostic_get_message(buffer, handle, 1)).as_deref(),
      Some("and so did this")
    );
    assert_eq!(
      string_output(|buffer| parcel_diagnostic_get_origin(buffer, handle, 1)),
      None
    );
    assert_eq!(parcel_diagnostic_get_hint_count(handle, 1), 0);
  });
}

#[test]
fn diagnostics_accessors_tolerate_bad_handles_and_indices() {
  // A null handle is what an event with no diagnostics carries.
  assert_eq!(parcel_diagnostics_get_count(0), 0);
  assert_eq!(parcel_diagnostic_get_hint_count(0, 0), 0);
  assert_eq!(
    string_output(|buffer| parcel_diagnostic_get_message(buffer, 0, 0)),
    None
  );
  assert_eq!(
    parcel_diagnostic_get_severity(0, 0),
    DiagnosticSeverity::PARCEL_SEVERITY_ERROR
  );

  let diagnostics = diagnostics_fixture();
  with_diagnostics(&diagnostics, |handle| {
    assert_eq!(
      string_output(|buffer| parcel_diagnostic_get_message(buffer, handle, 99)),
      None
    );
    assert_eq!(
      string_output(|buffer| parcel_diagnostic_get_hint(buffer, handle, 0, 99)),
      None
    );
  });
}

/// Collects what plugins log through the options handle.
struct LogRecorder {
  events: Arc<std::sync::Mutex<Vec<String>>>,
}

impl parcel_core::Reporter for LogRecorder {
  fn report(
    &self,
    event: &parcel_core::ReporterEvent,
    _options: &ParcelOptions,
  ) -> Result<(), parcel_core::DiagnosticList> {
    if let parcel_core::ReporterEvent::Log(log) = event {
      let message = match log.message {
        parcel_core::LogMessage::Text(text) => text.to_owned(),
        parcel_core::LogMessage::Diagnostics(diagnostics) => diagnostics
          .iter()
          .map(|d| d.message.clone())
          .collect::<Vec<_>>()
          .join(", "),
      };
      self
        .events
        .lock()
        .unwrap()
        .push(format!("{}: {}", log.level, message));
    }
    Ok(())
  }
}

fn options_with_recorder() -> (Arc<ParcelOptions>, Arc<std::sync::Mutex<Vec<String>>>) {
  let events = Arc::new(std::sync::Mutex::new(Vec::new()));
  let reporters = parcel_core::Reporters::new(
    vec![Arc::new(LogRecorder {
      events: events.clone(),
    })],
    parcel_core::LogLevel::Verbose,
  );
  let options = Arc::new(ParcelOptions {
    project_root: path("/project"),
    reporters: reporters.clone(),
    ..Default::default()
  });
  reporters.attach(Arc::downgrade(&options));
  (options, events)
}

#[test]
fn plugins_log_messages_through_the_options_handle() {
  let (options, events) = options_with_recorder();
  let context = OptionsContext::new(&options);
  let handle = context.handle();

  let message = b"a message from a plugin";
  parcel_options_log(
    handle,
    LogLevel::PARCEL_LOG_WARN as u8,
    message.as_ptr(),
    message.len(),
  );
  // A level from a newer plugin is still logged, at the default level.
  parcel_options_log(handle, 200, message.as_ptr(), message.len());

  assert_eq!(
    *events.lock().unwrap(),
    [
      "warn: a message from a plugin",
      "info: a message from a plugin"
    ]
  );
}

#[test]
fn plugins_log_diagnostics_without_giving_up_their_buffers() {
  let (options, events) = options_with_recorder();
  let context = OptionsContext::new(&options);
  let handle = context.handle();

  let message = b"a warning worth surfacing";
  let mut diagnostic = DiagnosticOptions {
    message: parcel_buffer_alloc(message.as_ptr(), message.len()),
    severity: DiagnosticSeverity::PARCEL_SEVERITY_WARNING as u8,
    ..Default::default()
  };

  parcel_options_log_diagnostic(handle, &diagnostic);

  // The severity picked the log level, rather than the caller naming both.
  assert_eq!(*events.lock().unwrap(), ["warn: a warning worth surfacing"]);

  // The host copied rather than taking ownership, so the buffer is still the
  // plugin's to read and to free.
  assert_eq!(
    unsafe { std::slice::from_raw_parts(diagnostic.message.data, diagnostic.message.len) },
    message
  );
  parcel_buffer_free(&mut diagnostic.message);
}

/// A project in memory, read through a tracker so tests can see what was recorded.
fn tracked_project() -> (ParcelOptions, Arc<TrackingFileSystem>) {
  let memory = MemoryFileSystem::new();
  let files: [(&str, &str); 4] = [
    ("/project/src/index.scss", "a { color: red }"),
    (
      "/project/node_modules/pkg/package.json",
      r#"{"name": "pkg", "exports": {"sass": "./style.scss", "default": "./index.js"}}"#,
    ),
    ("/project/node_modules/pkg/style.scss", ""),
    ("/project/node_modules/pkg/index.js", ""),
  ];
  for (file, contents) in files {
    let file = path(file);
    memory.create_dir_all(file.parent().unwrap()).unwrap();
    memory.write(file, contents.as_bytes()).unwrap();
  }

  let options = ParcelOptions {
    project_root: path("/project"),
    ..Default::default()
  };
  (options, Arc::new(TrackingFileSystem::new(Arc::new(memory))))
}

fn read_file(handle: Options, file: &str) -> (IoStatus, Option<String>) {
  let file = test_utils::path(file).to_string_lossy().into_owned();
  let mut status = IoStatus::PARCEL_IO_ERROR;
  let output = string_output(|buffer| {
    status = parcel_fs_read_file(buffer, handle, file.as_ptr(), file.len());
  });
  (status, output)
}

#[test]
fn fs_reads_are_recorded_as_invalidations() {
  let (options, fs) = tracked_project();
  let dyn_fs: Arc<dyn FileSystem> = fs.clone();
  let plugin = PluginContext::new(&options, &dyn_fs);
  let context = OptionsContext::with_plugin(&plugin);
  let handle = context.handle();

  assert_eq!(
    read_file(handle, "/project/src/index.scss"),
    (IoStatus::PARCEL_IO_OK, Some("a { color: red }".into()))
  );
  assert_eq!(
    read_file(handle, "/project/src/missing.scss"),
    (IoStatus::PARCEL_IO_NOT_FOUND, None)
  );

  let invalidations = fs.take();
  assert_eq!(
    invalidations.invalidate_on_file_change,
    [path("/project/src/index.scss")]
  );
  assert_eq!(
    invalidations.invalidate_on_file_create,
    [path("/project/src/missing.scss")]
  );
}

#[test]
fn fs_reports_kinds_and_canonical_paths() {
  let (options, fs) = tracked_project();
  let dyn_fs: Arc<dyn FileSystem> = fs.clone();
  let plugin = PluginContext::new(&options, &dyn_fs);
  let context = OptionsContext::with_plugin(&plugin);
  let handle = context.handle();
  let kind = |file: &str| {
    let file = test_utils::path(file).to_string_lossy().into_owned();
    parcel_fs_get_kind(handle, file.as_ptr(), file.len())
  };

  assert_eq!(
    kind("/project/src/index.scss"),
    FileKind::PARCEL_FILE_KIND_FILE as FileKindFFI
  );
  assert_eq!(
    kind("/project/src"),
    FileKind::PARCEL_FILE_KIND_DIR as FileKindFFI
  );
  assert_eq!(kind("/project/missing"), 0);

  let file = test_utils::path("/project/src/../src/index.scss")
    .to_string_lossy()
    .into_owned();
  let mut status = IoStatus::PARCEL_IO_ERROR;
  let canonical = string_output(|buffer| {
    status = parcel_fs_canonicalize(buffer, handle, file.as_ptr(), file.len());
  });
  assert_eq!(status, IoStatus::PARCEL_IO_OK);
  assert_eq!(
    canonical.as_deref(),
    Some(
      test_utils::path("/project/src/index.scss")
        .to_str()
        .unwrap()
    )
  );
}

/// Resolves `pkg` to a file next to the importer and records the dependency it was given, so
/// tests can check what reached the resolver chain.
#[derive(Default)]
struct RecordingResolver {
  seen: std::sync::Mutex<Vec<CoreDependency>>,
}

impl Resolver for RecordingResolver {
  fn resolve(
    &self,
    dep: &CoreDependency,
    specifier: &str,
    _pipeline: Option<&str>,
    ctx: &PluginContext,
  ) -> Result<DependencyResolution, DiagnosticList> {
    self.seen.lock().unwrap().push(dep.clone());
    let from = dep.resolve_from.as_ref().unwrap().to_file_path()?;
    match specifier {
      "pkg" => {
        let file = from.parent().unwrap().child("pkg.scss");
        // Probed through the context's file system, as a real resolver would.
        ctx.fs.kind(file);
        Ok(DependencyResolution::Deferred(Arc::new(AssetRequest {
          loc: SourceLocation {
            url: SourceUrl::from_path(&file),
            ..Default::default()
          },
          ty: AssetType::Scss,
          pipeline: Some("styles".into()),
          target: dep.target.clone(),
          content: Arc::new(BufferContent::new_string(String::new())),
          side_effects: false,
          unique_key: None,
          tags: Default::default(),
        })))
      }
      "excluded" => Ok(DependencyResolution::Excluded),
      "fails" => Err(DiagnosticList(vec![
        parcel_core::Diagnostic::from_message("first".into()),
        parcel_core::Diagnostic::from_message("second".into()),
      ])),
      _ => Ok(DependencyResolution::None),
    }
  }
}

/// The resolution, or the messages of the diagnostics Parcel handed out saying why it failed.
fn asset_resolve(
  asset: &CoreAsset,
  handle: Options,
  specifier: &str,
  from: &str,
) -> Result<(ResolutionType, Option<String>, Option<String>), Vec<String>> {
  let from = if from.is_empty() {
    String::new()
  } else {
    test_utils::path(from).to_string_lossy().into_owned()
  };
  let dep = DependencyOptions {
    specifier: specifier.as_ptr(),
    specifier_len: specifier.len(),
    conditions: CoreExportsCondition::SASS.bits(),
    // A stylesheet the plugin loads itself, which needs no transformer to become JavaScript.
    import_type: crate::ImportType::PARCEL_IMPORT_TYPE_STYLESHEET as u8,
    ..Default::default()
  };
  let mut result = ResolveResult::default();
  let mut diagnostics = 0;
  let resolved = parcel_asset_resolve(
    asset as *const CoreAsset as Asset,
    handle,
    &dep,
    from.as_ptr(),
    from.len(),
    &mut result,
    &mut diagnostics,
  );
  let take = |buffer: &mut Buffer| {
    if buffer.data.is_null() {
      return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(buffer.data, buffer.len).to_vec() };
    parcel_buffer_free(buffer);
    Some(String::from_utf8(bytes).unwrap())
  };
  if !resolved {
    let diagnostics = unsafe { options_context(handle) }
      .call_diagnostics(diagnostics)
      .unwrap_or_default();
    return Err(diagnostics.into_iter().map(|d| d.message).collect());
  }
  Ok((
    ResolutionType::try_from(result.resolution_type).unwrap(),
    take(&mut result.file_path),
    take(&mut result.pipeline),
  ))
}

#[test]
fn asset_resolve_runs_the_resolver_chain() {
  let (options, fs) = tracked_project();
  let dyn_fs: Arc<dyn FileSystem> = fs.clone();
  let recorder = Arc::new(RecordingResolver::default());
  let resolvers: Vec<Arc<dyn Resolver>> = vec![recorder.clone()];
  let transformers = Default::default();
  let plugin = PluginContext::new(&options, &dyn_fs).with_resolvers(&resolvers, &transformers);
  let context = OptionsContext::with_plugin(&plugin);
  let asset = asset_fixture(target_fixture());

  // An empty `from` resolves from the asset itself.
  assert_eq!(
    asset_resolve(&asset, context.handle(), "pkg", ""),
    Ok((
      ResolutionType::PARCEL_RESOLUTION_FILE_PATH,
      Some(
        test_utils::path("/project/src/pkg.scss")
          .to_string_lossy()
          .into_owned()
      ),
      Some("styles".into())
    ))
  );
  // An import inside a file the asset pulled in resolves from that file.
  assert_eq!(
    asset_resolve(
      &asset,
      context.handle(),
      "pkg",
      "/project/lib/nested/_partial.scss"
    ),
    Ok((
      ResolutionType::PARCEL_RESOLUTION_FILE_PATH,
      Some(
        test_utils::path("/project/lib/nested/pkg.scss")
          .to_string_lossy()
          .into_owned()
      ),
      Some("styles".into())
    ))
  );
  assert_eq!(
    asset_resolve(&asset, context.handle(), "excluded", ""),
    Ok((ResolutionType::PARCEL_RESOLUTION_EXCLUDED, None, None))
  );
  // Nothing in the chain resolves it, which Parcel reports as a failure.
  assert!(asset_resolve(&asset, context.handle(), "missing", "").is_err_and(|d| !d.is_empty()));
  // Every diagnostic a failing resolver reports is handed back, after Parcel's own summary.
  let messages = asset_resolve(&asset, context.handle(), "fails", "").unwrap_err();
  assert!(messages[0].starts_with("Failed to resolve 'fails'"));
  assert_eq!(messages[1..], ["first", "second"]);
  assert_eq!(
    asset_resolve(&asset, context.handle(), "pkg", "relative/from.scss"),
    Err(vec![
      "parcel_asset_resolve: `from` must be an absolute path".to_owned()
    ])
  );
  // Outside a transform there is no resolver chain to run.
  let outside = OptionsContext::new(&options);
  assert_eq!(
    asset_resolve(&asset, outside.handle(), "pkg", ""),
    Err(vec![
      "parcel_asset_resolve: only available while transforming".to_owned()
    ])
  );

  // A result with `size` unset is never written to, and nothing is resolved for it.
  let specifier = "pkg";
  let dep = DependencyOptions {
    specifier: specifier.as_ptr(),
    specifier_len: specifier.len(),
    ..Default::default()
  };
  let mut result = ResolveResult {
    size: 0,
    ..Default::default()
  };
  let mut diagnostics = 0;
  let resolved = parcel_asset_resolve(
    asset_handle(&asset),
    context.handle(),
    &dep,
    ptr::null(),
    0,
    &mut result,
    &mut diagnostics,
  );
  assert!(!resolved);
  assert!(result.file_path.data.is_null());
  assert!(context.call_diagnostics(diagnostics).is_some());

  let seen = recorder.seen.lock().unwrap();
  assert!(Arc::ptr_eq(&seen[0].target, &asset.target));
  assert_eq!(seen[0].conditions, CoreExportsCondition::SASS.into());
  assert_eq!(seen[0].import_type, ImportType::StyleSheet);
  assert_eq!(
    seen[1].resolve_from,
    Some(SourceUrl::from_path(&path(
      "/project/lib/nested/_partial.scss"
    )))
  );

  // Probes made by resolvers invalidate the asset like the plugin's own reads.
  assert!(
    fs.take()
      .invalidate_on_file_create
      .contains(&path("/project/src/pkg.scss"))
  );
}

#[test]
fn fs_is_unavailable_without_a_plugin_context() {
  let (options, _) = tracked_project();
  let context = OptionsContext::new(&options);
  let handle = context.handle();
  let file = test_utils::path("/project/src/index.scss")
    .to_string_lossy()
    .into_owned();

  let (status, message) = read_file(handle, &file);
  assert_eq!(status, IoStatus::PARCEL_IO_ERROR);
  assert!(message.unwrap().contains("isn't available"));
  assert_eq!(parcel_fs_get_kind(handle, file.as_ptr(), file.len()), 0);
  let asset = asset_fixture(target_fixture());
  assert!(asset_resolve(&asset, handle, "pkg", "").is_err());
}

#[test]
fn fs_rejects_relative_paths() {
  let (options, fs) = tracked_project();
  let dyn_fs: Arc<dyn FileSystem> = fs.clone();
  let plugin = PluginContext::new(&options, &dyn_fs);
  let context = OptionsContext::with_plugin(&plugin);
  let (status, message) = read_file(context.handle(), "src/index.scss");
  assert_eq!(status, IoStatus::PARCEL_IO_ERROR);
  assert_eq!(message.as_deref(), Some("Expected an absolute path"));
}

// ── Extensible structs and enums from plugins ───────────────────────────────

fn dependency_options(specifier: &'static str) -> DependencyOptions {
  DependencyOptions {
    specifier: specifier.as_ptr(),
    specifier_len: specifier.len(),
    ..Default::default()
  }
}

/// A struct as a plugin built against a newer header, with one more field, would
/// pass it.
#[repr(C)]
struct Newer<T> {
  current: T,
  extra: u64,
}

impl<T: crate::extensible::Extensible> Newer<T> {
  fn new(current: T, extra: u64) -> Self {
    let mut newer = Newer { current, extra };
    newer.current_mut_size(size_of::<Self>());
    newer
  }

  fn current_mut_size(&mut self, size: usize) {
    unsafe { (&mut self.current as *mut T).cast::<usize>().write(size) };
  }

  /// A pointer to the whole struct, as the plugin's own pointer would be.
  fn as_ptr(&self) -> *const T {
    (self as *const Self).cast()
  }
}

#[test]
fn add_dependency_reads_what_the_plugin_passed() {
  let mut asset = asset_fixture(target_fixture());
  let before = asset.dependencies.len();
  let handle = asset_mut_handle(&mut asset);

  let custom = ["workerd", "custom", "node"].map(|name| CustomCondition {
    name: name.as_ptr(),
    name_len: name.len(),
  });
  let dep = DependencyOptions {
    priority: Priority::PARCEL_PRIORITY_LAZY as u8,
    import_type: crate::ImportType::PARCEL_IMPORT_TYPE_URL as u8,
    // Unknown bits are dropped, as they always have been.
    flags: 0xffff,
    conditions: CoreExportsCondition::IMPORT.bits() | 1 << 31,
    custom_conditions: custom.as_ptr(),
    custom_conditions_len: custom.len(),
    ..dependency_options("./a.js")
  };
  assert!(parcel_asset_add_dependency(handle, &dep));

  assert_eq!(asset.dependencies.len(), before + 1);
  let added = asset.dependencies.last().unwrap();
  assert_eq!(&*added.specifier, "./a.js");
  assert_eq!(added.specifier_type, CoreSpecifierType::Esm);
  assert_eq!(added.priority, CorePriority::Lazy);
  assert_eq!(added.import_type, ImportType::Url);
  assert_eq!(
    added.flags.bits(),
    CoreDependencyFlags::from_bits_truncate(0xff).bits()
  );
  // A known condition passed by name is a flag like any other.
  assert_eq!(
    added.conditions,
    CoreConditions::from_names(["import", "node", "custom", "workerd"])
  );
  assert_eq!(added.conditions.custom(), ["custom", "workerd"]);
}

#[test]
fn add_dependency_switches_environment_only_when_asked() {
  let mut asset = asset_fixture(target_fixture());
  let handle = asset_mut_handle(&mut asset);

  let dep = DependencyOptions {
    import_type: crate::ImportType::PARCEL_IMPORT_TYPE_NONE as u8,
    has_environment: true,
    environment: crate::Environment::PARCEL_ENV_BROWSER as u8,
    ..dependency_options("./client.js")
  };
  assert!(parcel_asset_add_dependency(handle, &dep));
  // Zero is the browser, so an environment that isn't set must not switch to it.
  assert!(parcel_asset_add_dependency(
    handle,
    &dependency_options("./same.js")
  ));

  let [.., switched, same] = &asset.dependencies[..] else {
    unreachable!()
  };
  assert_eq!(switched.import_type, ImportType::None);
  assert_eq!(switched.target.environment, CoreEnvironment::Browser);
  assert_eq!(same.target.environment, CoreEnvironment::Node);
}

#[test]
fn add_dependency_rejects_what_it_cannot_honor() {
  let mut asset = asset_fixture(target_fixture());
  let before = asset.dependencies.len();
  let handle = asset_mut_handle(&mut asset);

  let rejected = [
    // `size` left unset, as a C plugin that forgot it would.
    DependencyOptions {
      size: 0,
      ..dependency_options("./a.js")
    },
    // Too small to hold every field of the first layout.
    DependencyOptions {
      size: <DependencyOptions as crate::extensible::Extensible>::MIN_SIZE - 1,
      ..dependency_options("./a.js")
    },
    DependencyOptions {
      specifier: ptr::null(),
      ..dependency_options("./a.js")
    },
    // Variants only a newer Parcel knows.
    DependencyOptions {
      specifier_type: 200,
      ..dependency_options("./a.js")
    },
    DependencyOptions {
      priority: 200,
      ..dependency_options("./a.js")
    },
    DependencyOptions {
      bundle_behavior: 200,
      ..dependency_options("./a.js")
    },
    DependencyOptions {
      import_type: 200,
      ..dependency_options("./a.js")
    },
    DependencyOptions {
      has_environment: true,
      environment: 200,
      ..dependency_options("./a.js")
    },
    // Custom conditions without the array they say there are.
    DependencyOptions {
      custom_conditions_len: 1,
      ..dependency_options("./a.js")
    },
  ];
  for dep in &rejected {
    assert!(!parcel_asset_add_dependency(handle, dep));
  }
  assert!(!parcel_asset_add_dependency(handle, ptr::null()));
  assert_eq!(asset.dependencies.len(), before);
}

#[test]
fn add_dependency_accepts_a_newer_layout_unless_it_uses_what_is_new() {
  let mut asset = asset_fixture(target_fixture());
  let before = asset.dependencies.len();
  let handle = asset_mut_handle(&mut asset);

  // Every field the newer plugin knows and this build does not is at its default.
  let newer = Newer::new(dependency_options("./a.js"), 0);
  assert!(parcel_asset_add_dependency(handle, newer.as_ptr()));
  assert_eq!(asset.dependencies.len(), before + 1);

  // Ignoring a field that was set would build something other than what the
  // plugin asked for.
  let newer = Newer::new(dependency_options("./b.js"), 1);
  assert!(!parcel_asset_add_dependency(handle, newer.as_ptr()));
  assert_eq!(asset.dependencies.len(), before + 1);
}

#[test]
fn set_bundle_behavior_ignores_unknown_values() {
  let mut asset = asset_fixture(target_fixture());
  let handle = asset_mut_handle(&mut asset);

  parcel_asset_set_bundle_behavior(handle, 200);
  assert_eq!(asset.bundle_behavior, CoreBundleBehavior::Isolated);

  parcel_asset_set_bundle_behavior(handle, BundleBehavior::PARCEL_BUNDLE_BEHAVIOR_INLINE as u8);
  assert_eq!(asset.bundle_behavior, CoreBundleBehavior::Inline);
}

#[test]
fn logged_diagnostics_tolerate_newer_layouts_and_unknown_severities() {
  let (options, events) = options_with_recorder();
  let context = OptionsContext::new(&options);
  let handle = context.handle();

  // A newer plugin's extra fields are dropped, since the message is still worth
  // showing, and a severity this build does not know is an error.
  let message = b"from a newer plugin";
  let mut newer = Newer::new(
    DiagnosticOptions {
      message: parcel_buffer_alloc(message.as_ptr(), message.len()),
      severity: 200,
      ..Default::default()
    },
    7,
  );
  parcel_options_log_diagnostic(handle, newer.as_ptr());

  // Without `size`, there is no telling what the rest of it holds.
  let unset = b"no size";
  let mut unset = DiagnosticOptions {
    size: 0,
    message: parcel_buffer_alloc(unset.as_ptr(), unset.len()),
    ..Default::default()
  };
  parcel_options_log_diagnostic(handle, &unset);

  assert_eq!(*events.lock().unwrap(), ["error: from a newer plugin"]);
  parcel_buffer_free(&mut newer.current.message);
  parcel_buffer_free(&mut unset.message);
}

/// The first published layout of every struct passed by pointer.
///
/// These may only grow, by appending fields. A failure here means an existing
/// field moved, which breaks every plugin built against the old layout.
#[cfg(target_pointer_width = "64")]
#[test]
fn struct_layouts_only_grow() {
  use std::mem::offset_of;

  use crate::extensible::Extensible;

  assert_eq!(offset_of!(DependencyOptions, size), 0);
  assert_eq!(offset_of!(DependencyOptions, specifier), 8);
  assert_eq!(offset_of!(DependencyOptions, specifier_len), 16);
  assert_eq!(offset_of!(DependencyOptions, specifier_type), 24);
  assert_eq!(offset_of!(DependencyOptions, priority), 25);
  assert_eq!(offset_of!(DependencyOptions, bundle_behavior), 26);
  assert_eq!(offset_of!(DependencyOptions, flags), 28);
  assert_eq!(offset_of!(DependencyOptions, conditions), 32);
  assert_eq!(offset_of!(DependencyOptions, import_type), 36);
  assert_eq!(DependencyOptions::MIN_SIZE, 37);

  assert_eq!(size_of::<Buffer>(), 32);
  assert_eq!(offset_of!(DiagnosticOptions, size), 0);
  assert_eq!(offset_of!(DiagnosticOptions, message), 8);
  assert_eq!(offset_of!(DiagnosticOptions, file_path), 40);
  assert_eq!(offset_of!(DiagnosticOptions, line), 72);
  assert_eq!(offset_of!(DiagnosticOptions, column), 76);
  assert_eq!(offset_of!(DiagnosticOptions, hint), 80);
  assert_eq!(offset_of!(DiagnosticOptions, severity), 112);
  assert_eq!(offset_of!(DiagnosticOptions, highlight_message), 120);
  assert_eq!(offset_of!(DiagnosticOptions, end_line), 152);
  assert_eq!(offset_of!(DiagnosticOptions, end_column), 156);
  assert_eq!(offset_of!(DiagnosticOptions, documentation_url), 160);
  assert_eq!(offset_of!(DiagnosticOptions, diagnostics), 192);
  assert_eq!(DiagnosticOptions::MIN_SIZE, 200);

  assert_eq!(offset_of!(CodeFrameInfo, size), 0);
  assert_eq!(offset_of!(CodeFrameInfo, file_path), 8);
  assert_eq!(offset_of!(CodeFrameInfo, url), 40);
  assert_eq!(offset_of!(CodeFrameInfo, code), 72);
  assert_eq!(offset_of!(CodeFrameInfo, language), 104);
  assert_eq!(offset_of!(CodeFrameInfo, highlight_count), 136);
  assert_eq!(CodeFrameInfo::MIN_SIZE, 144);

  assert_eq!(offset_of!(CodeHighlightInfo, size), 0);
  assert_eq!(offset_of!(CodeHighlightInfo, start_line), 8);
  assert_eq!(offset_of!(CodeHighlightInfo, start_column), 12);
  assert_eq!(offset_of!(CodeHighlightInfo, end_line), 16);
  assert_eq!(offset_of!(CodeHighlightInfo, end_column), 20);
  assert_eq!(offset_of!(CodeHighlightInfo, message), 24);
  assert_eq!(CodeHighlightInfo::MIN_SIZE, 56);

  assert_eq!(offset_of!(ResolveResult, size), 0);
  assert_eq!(offset_of!(ResolveResult, resolution_type), 8);
  assert_eq!(offset_of!(ResolveResult, file_path), 16);
  assert_eq!(offset_of!(ResolveResult, pipeline), 48);
  assert_eq!(ResolveResult::MIN_SIZE, 80);
  assert_eq!(offset_of!(ResolveResult, code), 80);
  assert_eq!(offset_of!(ResolveResult, tags), 112);
  assert_eq!(offset_of!(ResolveResult, has_code), 144);
  assert_eq!(offset_of!(ResolveResult, load), 145);

  assert_eq!(offset_of!(LoadArgs, size), 0);
  assert_eq!(offset_of!(LoadArgs, asset), 8);
  assert_eq!(offset_of!(LoadArgs, options), 16);
  assert_eq!(LoadArgs::MIN_SIZE, 24);

  assert_eq!(offset_of!(OptimizeResult, size), 0);
  assert_eq!(offset_of!(OptimizeResult, contents), 8);
  assert_eq!(offset_of!(OptimizeResult, source_map), 40);
  assert_eq!(OptimizeResult::MIN_SIZE, 72);

  assert_eq!(offset_of!(BundleGraphDependencyResolution, size), 0);
  assert_eq!(
    offset_of!(BundleGraphDependencyResolution, resolution_type),
    8
  );
  assert_eq!(offset_of!(BundleGraphDependencyResolution, asset), 12);
  assert_eq!(offset_of!(BundleGraphDependencyResolution, bundle), 16);
  assert_eq!(BundleGraphDependencyResolution::MIN_SIZE, 24);

  assert_eq!(offset_of!(Engines, size), 0);
  assert_eq!(offset_of!(Engines, android), 8);
  assert_eq!(offset_of!(Engines, chrome), 10);
  assert_eq!(offset_of!(Engines, edge), 12);
  assert_eq!(offset_of!(Engines, firefox), 14);
  assert_eq!(offset_of!(Engines, ie), 16);
  assert_eq!(offset_of!(Engines, ios_saf), 18);
  assert_eq!(offset_of!(Engines, opera), 20);
  assert_eq!(offset_of!(Engines, safari), 22);
  assert_eq!(offset_of!(Engines, samsung), 24);
  assert_eq!(offset_of!(Engines, electron), 26);
  assert_eq!(offset_of!(Engines, node), 28);
  assert_eq!(offset_of!(Engines, parcel), 30);
  assert_eq!(Engines::MIN_SIZE, 32);

  assert_eq!(offset_of!(ReportEvent, size), 0);
  assert_eq!(offset_of!(ReportEvent, event_type), 8);
  assert_eq!(offset_of!(ReportEvent, level), 9);
  assert_eq!(offset_of!(ReportEvent, message), 16);
  assert_eq!(offset_of!(ReportEvent, message_len), 24);
  assert_eq!(offset_of!(ReportEvent, diagnostics), 32);
  assert_eq!(offset_of!(ReportEvent, bundle_graph), 40);
  assert_eq!(offset_of!(ReportEvent, build_time_ms), 48);
  assert_eq!(offset_of!(ReportEvent, changed_assets), 56);
  assert_eq!(offset_of!(ReportEvent, changed_asset_count), 64);
}

#[test]
fn raw_enum_conversion_accepts_exactly_the_declared_variants() {
  for value in 0..=u8::MAX {
    assert_eq!(
      SpecifierType::try_from(value).map(|v| v as u8),
      if value <= 3 { Ok(value) } else { Err(value) }
    );
    assert_eq!(
      ResolutionType::try_from(value).map(|v| v as u8),
      if value <= 4 { Ok(value) } else { Err(value) }
    );
    assert_eq!(
      LogLevel::try_from(value).map(|v| v as u8),
      if value <= 4 { Ok(value) } else { Err(value) }
    );
  }
}

/// The zero handle some functions return to mean "none" reads as zero
/// everywhere, rather than crashing whatever it is passed to next.
#[test]
fn zero_handles_read_as_zero() {
  for read in [
    |buf| {
      parcel_asset_get_content(buf, 0, 0, ptr::null_mut());
    },
    |buf| {
      parcel_asset_get_content_utf8(buf, 0, 0, ptr::null_mut());
    },
    |buf| parcel_asset_get_map(buf, 0),
    |buf| parcel_asset_get_type(buf, 0),
    |buf| parcel_asset_get_file_path(buf, 0, 0),
    |buf| parcel_asset_get_pipeline(buf, 0),
    |buf| parcel_asset_get_query(buf, 0),
    |buf| parcel_asset_get_unique_key(buf, 0),
    |buf| parcel_dep_get_specifier(buf, 0),
    |buf| parcel_dep_get_source_path(buf, 0, 0),
    |buf| parcel_dep_get_resolve_from(buf, 0, 0),
    |buf| parcel_target_get_public_url(buf, 0),
    |buf| parcel_target_get_dist_dir(buf, 0, 0),
    |buf| parcel_options_get_project_root(buf, 0),
    |buf| parcel_options_get_env(buf, 0, b"KEY".as_ptr(), 3),
    |buf| parcel_options_get_mode(buf, 0),
  ] as [fn(*mut Buffer); 16]
  {
    assert_eq!(buffer_output(read), None);
  }

  assert_eq!(parcel_asset_get_bundle_behavior(0) as u8, 0);
  assert_eq!(parcel_asset_get_flags(0), 0);
  assert_eq!(parcel_asset_get_target(0), 0);
  assert!(!parcel_asset_get_custom_content(
    &mut [0; 16],
    &mut ptr::null_mut(),
    0
  ));
  assert_eq!(parcel_dep_get_specifier_type(0) as u8, 0);
  assert_eq!(parcel_dep_get_priority(0) as u8, 0);
  assert_eq!(parcel_dep_get_bundle_behavior(0) as u8, 0);
  assert_eq!(parcel_dep_get_flags(0), 0);
  assert_eq!(parcel_dep_get_conditions(0), 0);
  assert_eq!(parcel_dep_get_import_type(0) as u8, 0);
  assert!(!parcel_options_get_hmr(0));
  assert_eq!(
    parcel_options_get_log_level(0),
    crate::LogLevel::PARCEL_LOG_INFO
  );
  assert_eq!(parcel_dep_get_target(0), 0);
  assert_eq!(parcel_target_get_environment(0) as u8, 0);
  assert_eq!(parcel_target_get_output_format(0) as u8, 0);
  assert_eq!(parcel_target_get_source_type(0) as u8, 0);
  assert_eq!(parcel_target_get_env_flags(0), 0);
  let mut engines = Engines::default();
  parcel_target_get_engines(&mut engines, 0);
  assert_eq!(engines, Engines::default());

  // Setters on no asset do nothing.
  let data = b"x";
  parcel_asset_set_content(0, data.as_ptr(), 1, ptr::null(), 0);
  parcel_asset_set_content_utf8(0, data.as_ptr(), 1, ptr::null(), 0);
  parcel_asset_set_type(0, data.as_ptr(), 1);
  parcel_asset_set_pipeline(0, data.as_ptr(), 1);
  parcel_asset_set_unique_key(0, data.as_ptr(), 1);
  parcel_asset_set_bundle_behavior(0, 1);
  parcel_asset_set_flags(0, 1);
  parcel_asset_add_export_symbol(0, data.as_ptr(), 1);
  parcel_buffer_write(ptr::null_mut(), data.as_ptr(), 1);
}

/// String arguments carry no UTF-8 promise, so they are checked, and invalid
/// UTF-8 makes the call do nothing rather than substitute an empty string.
#[test]
fn invalid_utf8_string_arguments_change_nothing() {
  let mut asset = asset_fixture(target_fixture());
  asset.pipeline = Some("before".into());
  asset.unique_key = Some("key".into());
  let ty = asset.ty.clone();
  let exports = asset.symbols.exports.len();
  let dependencies = asset.dependencies.len();
  let handle = asset_mut_handle(&mut asset);

  let invalid = b"\xff\xfe";
  parcel_asset_set_type(handle, invalid.as_ptr(), invalid.len());
  parcel_asset_set_pipeline(handle, invalid.as_ptr(), invalid.len());
  parcel_asset_set_unique_key(handle, invalid.as_ptr(), invalid.len());
  parcel_asset_add_export_symbol(handle, invalid.as_ptr(), invalid.len());
  let dep = DependencyOptions {
    specifier: invalid.as_ptr(),
    specifier_len: invalid.len(),
    ..Default::default()
  };
  assert!(!parcel_asset_add_dependency(handle, &dep));

  assert_eq!(asset.ty, ty);
  assert_eq!(asset.pipeline.as_deref(), Some("before"));
  assert_eq!(asset.unique_key.as_deref(), Some("key"));
  assert_eq!(asset.symbols.exports.len(), exports);
  assert_eq!(asset.dependencies.len(), dependencies);
}

/// Tags are ids, so plugins' tags of the same name are distinct, and adding one twice keeps one.
#[test]
fn tags_mark_assets() {
  let mut asset = asset_fixture(target_fixture());
  let handle = asset_mut_handle(&mut asset);
  let (mine, theirs) = (
    parcel_core::AssetTag::new("a", "kind").0,
    parcel_core::AssetTag::new("b", "kind").0,
  );

  assert!(!parcel_asset_has_tag(handle, &mine));
  parcel_asset_add_tag(handle, &mine);
  parcel_asset_add_tag(handle, &mine);
  assert!(parcel_asset_has_tag(handle, &mine));
  assert!(!parcel_asset_has_tag(handle, &theirs));

  parcel_asset_add_tag(handle, &theirs);
  parcel_asset_remove_tag(handle, &mine);
  assert!(!parcel_asset_has_tag(handle, &mine));
  assert!(parcel_asset_has_tag(handle, &theirs));
  assert_eq!(asset.tags.iter().count(), 1);

  // Null handles and ids do nothing.
  parcel_asset_add_tag(0, &mine);
  parcel_asset_add_tag(handle, ptr::null());
  assert!(!parcel_asset_has_tag(0, &theirs));
  assert!(!parcel_asset_has_tag(handle, ptr::null()));
}

#[test]
fn tagged_assets_include_only_current_bundle_members_once() {
  let target = target_fixture();
  let tag = parcel_core::AssetTag::new("router", "route");
  let mut assets = vec![asset_fixture(target.clone()); 6];
  // Asset 1 is still cached from a previous build. Asset 2 is in both bundles.
  for asset in &mut assets[1..=3] {
    asset.tags.insert(tag);
  }
  let mut first = bundle_fixture(target.clone(), None);
  first.assets.insert(0, CoreAssetIndex(3));
  let mut second = bundle_fixture(target, None);
  second.id = 1;
  let graph = CoreBundleGraph::new(
    AssetGraph {
      asset_nodes: Default::default(),
      assets: Cow::Owned(assets),
      entries: Default::default(),
      asset_ids: Default::default(),
    },
    vec![first, second],
    HashMap::new(),
    path("/project"),
  );
  let handle = &graph as *const CoreBundleGraph as BundleGraph;
  assert_eq!(
    buffer_output(|buf| parcel_bundle_graph_get_assets_with_tag(buf, handle, &tag.0)),
    Some((vec![2, 0, 0, 0, 3, 0, 0, 0], false))
  );
}

static FREED_CONTENT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

extern "C" fn count_freed_content(content: *mut c_void) {
  drop(unsafe { Box::from_raw(content as *mut String) });
  FREED_CONTENT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

/// Custom content Parcel cannot use leaves the asset as it was, and is freed
/// rather than leaked when there is a callback to free it with.
#[test]
fn custom_content_without_required_arguments_is_released() {
  use std::sync::atomic::Ordering;

  let mut asset = asset_fixture(target_fixture());
  let handle = asset_mut_handle(&mut asset);
  let ty = *b"parcel-test-type";
  let content = || Box::into_raw(Box::new(String::from("content"))) as *mut c_void;

  let before = FREED_CONTENT.load(Ordering::SeqCst);
  parcel_asset_set_custom_content(
    handle,
    &ty,
    content(),
    None,
    None,
    Some(count_freed_content),
  );
  parcel_asset_set_custom_content(
    handle,
    ptr::null(),
    content(),
    Some(read_custom_content),
    None,
    Some(count_freed_content),
  );
  parcel_asset_set_custom_content(
    0,
    &ty,
    content(),
    Some(read_custom_content),
    None,
    Some(count_freed_content),
  );
  assert_eq!(FREED_CONTENT.load(Ordering::SeqCst) - before, 3);

  // Without a free callback there is nothing to release it with.
  let leaked = content();
  parcel_asset_set_custom_content(handle, &ty, leaked, Some(read_custom_content), None, None);
  drop(unsafe { Box::from_raw(leaked as *mut String) });

  assert!(!parcel_asset_get_custom_content(
    &mut [0; 16],
    &mut ptr::null_mut(),
    asset_handle(&asset)
  ));
}

fn resolved_path(
  write: extern "C" fn(*mut Buffer, *const u8, usize),
  bytes: &[u8],
) -> Result<std::path::PathBuf, String> {
  let mut buffer = Buffer::default();
  write(&mut buffer, bytes.as_ptr(), bytes.len());
  let result = crate::plugin::take_resolved_path(&mut buffer, "./a", "resolver");
  assert!(buffer.data.is_null(), "the buffer was not taken");
  result.map_err(|diagnostics| {
    assert_eq!(diagnostics.0[0].origin.as_deref(), Some("resolver"));
    diagnostics.0[0].message.clone()
  })
}

#[test]
fn resolvers_must_return_absolute_paths() {
  let absolute = std::env::temp_dir().join("a.js");
  let bytes = absolute.to_str().unwrap().as_bytes();
  assert_eq!(
    resolved_path(parcel_buffer_write_utf8, bytes),
    Ok(absolute.clone())
  );
  assert_eq!(resolved_path(parcel_buffer_write, bytes), Ok(absolute));

  let error = resolved_path(parcel_buffer_write_utf8, b"a.js").unwrap_err();
  assert!(error.contains("relative path"), "{error}");
}

/// Paths are bytes on Unix, so a path a resolver did not mark as UTF-8 is used
/// as it is, rather than rejected.
#[cfg(unix)]
#[test]
fn resolvers_may_return_non_utf8_paths_on_unix() {
  use std::os::unix::ffi::OsStrExt;

  let bytes = b"/project/\xff.js";
  assert_eq!(
    resolved_path(parcel_buffer_write, bytes)
      .unwrap()
      .as_os_str()
      .as_bytes(),
    bytes
  );
}

/// A diagnostic with everything core can express: several code frames, a
/// ranged highlight with a message, hints and a documentation URL.
fn rich_diagnostic() -> parcel_core::Diagnostic {
  parcel_core::Diagnostic {
    message: "unexpected token".into(),
    origin: Some("@acme/parser".into()),
    code_frames: vec![
      parcel_core::CodeFrame {
        url: Some(SourceUrl::from_path(&path("/project/src/a.js"))),
        code: Some("let x = ;".into()),
        language: Some(AssetType::Js),
        code_highlights: vec![
          parcel_core::CodeHighlight {
            start: parcel_core::Location { line: 1, column: 9 },
            end: parcel_core::Location { line: 1, column: 9 },
            message: Some("expected an expression".into()),
          },
          parcel_core::CodeHighlight {
            start: parcel_core::Location { line: 1, column: 1 },
            end: parcel_core::Location { line: 1, column: 3 },
            message: None,
          },
        ],
      },
      parcel_core::CodeFrame {
        url: Some(SourceUrl::from_path(&path("/project/src/b.js"))),
        ..Default::default()
      },
    ],
    hints: vec!["add a value".into(), "or remove the =".into()],
    severity: parcel_core::DiagnosticSeverity::Error,
    documentation_url: Some("https://parceljs.org/errors/syntax".into()),
  }
}

fn take_string(buffer: &mut Buffer) -> Option<String> {
  if buffer.data.is_null() {
    return None;
  }
  let string =
    String::from_utf8(unsafe { std::slice::from_raw_parts(buffer.data, buffer.len) }.to_vec())
      .unwrap();
  parcel_buffer_free(buffer);
  Some(string)
}

#[test]
fn diagnostic_getters_read_code_frames_and_documentation() {
  let diagnostics = vec![rich_diagnostic()];
  with_diagnostics(&diagnostics, |handle| {
    assert_eq!(
      string_output(|buffer| parcel_diagnostic_get_documentation_url(buffer, handle, 0)).as_deref(),
      Some("https://parceljs.org/errors/syntax")
    );
    assert_eq!(parcel_diagnostic_get_code_frame_count(handle, 0), 2);

    let mut frame = CodeFrameInfo::default();
    assert!(parcel_diagnostic_get_code_frame(&mut frame, handle, 0, 0));
    assert_eq!(
      take_string(&mut frame.file_path).as_deref(),
      Some(test_utils::path("/project/src/a.js").to_str().unwrap())
    );
    assert_eq!(
      take_string(&mut frame.url).as_deref(),
      Some(test_utils::url("file:///project/src/a.js").as_str())
    );
    assert_eq!(take_string(&mut frame.code).as_deref(), Some("let x = ;"));
    assert_eq!(take_string(&mut frame.language).as_deref(), Some("js"));
    assert_eq!(frame.highlight_count, 2);

    let mut highlight = CodeHighlightInfo::default();
    assert!(parcel_diagnostic_get_code_highlight(
      &mut highlight,
      handle,
      0,
      0,
      0
    ));
    assert_eq!(
      (
        highlight.start_line,
        highlight.start_column,
        highlight.end_line,
        highlight.end_column
      ),
      (1, 9, 1, 9)
    );
    assert_eq!(
      take_string(&mut highlight.message).as_deref(),
      Some("expected an expression")
    );

    let mut highlight = CodeHighlightInfo::default();
    assert!(parcel_diagnostic_get_code_highlight(
      &mut highlight,
      handle,
      0,
      0,
      1
    ));
    assert_eq!((highlight.end_line, highlight.end_column), (1, 3));
    assert_eq!(take_string(&mut highlight.message), None);

    // The second frame names only a file.
    let mut frame = CodeFrameInfo::default();
    assert!(parcel_diagnostic_get_code_frame(&mut frame, handle, 0, 1));
    assert_eq!(
      take_string(&mut frame.file_path).as_deref(),
      Some(test_utils::path("/project/src/b.js").to_str().unwrap())
    );
    take_string(&mut frame.url);
    assert_eq!(take_string(&mut frame.code), None);
    assert_eq!(take_string(&mut frame.language), None);
    assert_eq!(frame.highlight_count, 0);
  });
}

#[test]
fn diagnostic_getters_reject_what_is_not_there() {
  let diagnostics = vec![rich_diagnostic()];
  with_diagnostics(&diagnostics, |handle| {
    let mut frame = CodeFrameInfo::default();
    assert!(!parcel_diagnostic_get_code_frame(&mut frame, handle, 0, 2));
    assert!(!parcel_diagnostic_get_code_frame(&mut frame, handle, 1, 0));
    assert!(!parcel_diagnostic_get_code_frame(&mut frame, 0, 0, 0));
    assert!(!parcel_diagnostic_get_code_frame(
      ptr::null_mut(),
      handle,
      0,
      0
    ));
    assert!(frame.file_path.data.is_null());

    let mut highlight = CodeHighlightInfo::default();
    assert!(!parcel_diagnostic_get_code_highlight(
      &mut highlight,
      handle,
      0,
      0,
      2
    ));
    assert!(!parcel_diagnostic_get_code_highlight(
      &mut highlight,
      handle,
      0,
      1,
      0
    ));

    // A caller that forgot its `size` gets nothing, and nothing leaks.
    let mut unset = CodeFrameInfo {
      size: 0,
      ..Default::default()
    };
    assert!(!parcel_diagnostic_get_code_frame(&mut unset, handle, 0, 0));
    assert!(unset.file_path.data.is_null());

    assert_eq!(parcel_diagnostic_get_code_frame_count(handle, 1), 0);
    assert_eq!(
      string_output(|buffer| parcel_diagnostic_get_documentation_url(buffer, handle, 1)),
      None
    );
  });
}

fn alloc(value: &str) -> Buffer {
  parcel_buffer_alloc(value.as_ptr(), value.len())
}

/// Everything the flat struct can describe reaches core: a ranged highlight
/// with a message, and a documentation URL.
#[test]
fn diagnostic_options_convert_to_a_full_diagnostic() {
  let (options, _) = options_with_recorder();
  let context = OptionsContext::new(&options);
  let mut diagnostic = DiagnosticOptions {
    message: alloc("unexpected token"),
    file_path: alloc(test_utils::path("/project/src/a.js").to_str().unwrap()),
    line: 1,
    column: 9,
    end_line: 1,
    end_column: 12,
    highlight_message: alloc("expected an expression"),
    hint: alloc("add a value"),
    documentation_url: alloc("https://parceljs.org/errors/syntax"),
    ..Default::default()
  };

  let diagnostics = read_cdiagnostic(&mut diagnostic, Some(&context));
  assert_eq!(
    diagnostics,
    [parcel_core::Diagnostic {
      message: "unexpected token".into(),
      origin: None,
      code_frames: vec![parcel_core::CodeFrame {
        url: Some(SourceUrl::from_path(&path("/project/src/a.js"))),
        code_highlights: vec![parcel_core::CodeHighlight {
          start: parcel_core::Location { line: 1, column: 9 },
          end: parcel_core::Location {
            line: 1,
            column: 12
          },
          message: Some("expected an expression".into()),
        }],
        ..Default::default()
      }],
      hints: vec!["add a value".into()],
      severity: parcel_core::DiagnosticSeverity::Error,
      documentation_url: Some("https://parceljs.org/errors/syntax".into()),
    }]
  );

  // Without an end, the highlight covers just its start, as before.
  let mut diagnostic = DiagnosticOptions {
    message: alloc("unexpected token"),
    file_path: alloc(test_utils::path("/project/src/a.js").to_str().unwrap()),
    line: 2,
    column: 3,
    ..Default::default()
  };
  let diagnostics = read_cdiagnostic(&mut diagnostic, Some(&context));
  let highlight = &diagnostics[0].code_frames[0].code_highlights[0];
  assert_eq!((highlight.end.line, highlight.end.column), (2, 3));
}

/// A list Parcel handed the plugin during the call comes back exactly as it
/// was, after the plugin's own diagnostic, when the plugin attaches it.
#[test]
fn attached_diagnostics_round_trip_losslessly() {
  let (options, _) = options_with_recorder();
  let context = OptionsContext::new(&options);
  let handed_out = context.hand_out(vec![rich_diagnostic()]);

  // A plugin can read it like any other list.
  assert_eq!(parcel_diagnostics_get_count(handed_out), 1);
  assert_eq!(parcel_diagnostic_get_code_frame_count(handed_out, 0), 2);

  // Passed on as is.
  let mut diagnostic = DiagnosticOptions {
    diagnostics: handed_out,
    ..Default::default()
  };
  assert_eq!(
    read_cdiagnostic(&mut diagnostic, Some(&context)),
    [rich_diagnostic()]
  );

  // Or wrapped in one of the plugin's own.
  let mut diagnostic = DiagnosticOptions {
    message: alloc("could not load the config"),
    diagnostics: handed_out,
    ..Default::default()
  };
  let diagnostics = read_cdiagnostic(&mut diagnostic, Some(&context));
  assert_eq!(diagnostics.len(), 2);
  assert_eq!(diagnostics[0].message, "could not load the config");
  assert_eq!(diagnostics[1], rich_diagnostic());
}

/// Only lists the current call handed out are read: a handle from another call
/// may already be freed.
#[test]
fn attached_diagnostics_from_another_call_are_ignored() {
  let (options, _) = options_with_recorder();
  let earlier = OptionsContext::new(&options);
  let stale = earlier.hand_out(vec![rich_diagnostic()]);
  let context = OptionsContext::new(&options);

  for handle in [stale, 0, 12345] {
    let mut diagnostic = DiagnosticOptions {
      diagnostics: handle,
      ..Default::default()
    };
    assert!(read_cdiagnostic(&mut diagnostic, Some(&context)).is_empty());
    // Nor without a context to check it against.
    assert!(read_cdiagnostic(&mut diagnostic, None).is_empty());
  }
}

#[test]
fn logged_diagnostics_include_an_attached_list() {
  let (options, events) = options_with_recorder();
  let context = OptionsContext::new(&options);
  let handed_out = context.hand_out(vec![parcel_core::Diagnostic {
    severity: parcel_core::DiagnosticSeverity::Warning,
    ..parcel_core::Diagnostic::from_message("from Parcel".into())
  }]);

  let mut diagnostic = DiagnosticOptions {
    message: alloc("from the plugin"),
    severity: DiagnosticSeverity::PARCEL_SEVERITY_INFO as u8,
    diagnostics: handed_out,
    ..Default::default()
  };
  parcel_options_log_diagnostic(context.handle(), &diagnostic);

  // Each at the level of its own severity.
  assert_eq!(
    *events.lock().unwrap(),
    ["info: from the plugin", "warn: from Parcel"]
  );
  parcel_buffer_free(&mut diagnostic.message);
}

/// A custom content `read` callback that fails, as a plugin's would.
extern "C" fn fail_custom_content_read(
  _content: *const c_void,
  _buffer: *mut Buffer,
  diagnostic: *mut DiagnosticOptions,
) {
  let message = "the AST could not be printed";
  unsafe { (*diagnostic).message = parcel_buffer_alloc(message.as_ptr(), message.len()) };
}

/// A content read that fails says why, as a list the plugin can pass on
/// unchanged, rather than reading as empty content.
#[test]
fn failed_content_reads_hand_out_their_diagnostics() {
  let (options, _) = options_with_recorder();
  let context = OptionsContext::new(&options);
  let mut asset = asset_fixture(target_fixture());
  let ty = *b"parcel-test-type";
  parcel_asset_set_custom_content(
    asset_mut_handle(&mut asset),
    &ty,
    Box::into_raw(Box::new(String::new())) as *mut c_void,
    Some(fail_custom_content_read),
    None,
    Some(free_custom_content),
  );
  let handle = asset_handle(&asset);

  for get in [parcel_asset_get_content, parcel_asset_get_content_utf8] {
    let mut buffer = Buffer::default();
    let mut diagnostics: Diagnostics = 0;
    assert!(!get(
      &mut buffer,
      handle,
      context.handle(),
      &mut diagnostics
    ));
    assert!(buffer.data.is_null());
    assert_eq!(
      string_output(|buffer| parcel_diagnostic_get_message(buffer, diagnostics, 0)).as_deref(),
      Some("the AST could not be printed")
    );

    // Passed on as the plugin's own failure, exactly as it was.
    let mut failure = DiagnosticOptions {
      diagnostics,
      ..Default::default()
    };
    let reported = read_cdiagnostic(&mut failure, Some(&context));
    assert_eq!(reported.len(), 1);
    assert_eq!(reported[0].message, "the AST could not be printed");

    // Without a call to scope a list to, it still fails, just without saying why.
    let mut diagnostics: Diagnostics = 0;
    assert!(!get(&mut buffer, handle, 0, &mut diagnostics));
    assert_eq!(diagnostics, 0);
    assert!(!get(&mut buffer, handle, context.handle(), ptr::null_mut()));
  }
}

/// Content that is not text reads as bytes, and fails as text.
#[test]
fn binary_content_fails_to_read_as_text() {
  let (options, _) = options_with_recorder();
  let context = OptionsContext::new(&options);
  let mut asset = asset_fixture(target_fixture());
  let bytes = [0u8, 159, 146, 150];
  let handle = asset_mut_handle(&mut asset);
  parcel_asset_set_content(handle, bytes.as_ptr(), bytes.len(), ptr::null(), 0);

  assert_eq!(
    buffer_output(|buffer| parcel_asset_get_content(buffer, handle, 0, ptr::null_mut())),
    Some((bytes.to_vec(), false))
  );

  let mut buffer = Buffer::default();
  let mut diagnostics: Diagnostics = 0;
  assert!(!parcel_asset_get_content_utf8(
    &mut buffer,
    handle,
    context.handle(),
    &mut diagnostics
  ));
  assert_eq!(parcel_diagnostics_get_count(diagnostics), 1);
}

fn push_message(list: Diagnostics, message: &str) -> bool {
  let diagnostic = DiagnosticEntryOptions {
    message: message.as_ptr(),
    message_len: message.len(),
    ..Default::default()
  };
  parcel_diagnostics_push(list, &diagnostic)
}

fn add_frame(list: Diagnostics, file_path: &str) -> bool {
  let frame = CodeFrameOptions {
    file_path: file_path.as_ptr(),
    file_path_len: file_path.len(),
    ..Default::default()
  };
  parcel_diagnostics_add_code_frame(list, &frame)
}

fn add_highlight(list: Diagnostics, line: u32, message: Option<&str>) -> bool {
  let message = message.unwrap_or("");
  let highlight = CodeHighlightOptions {
    start_line: line,
    start_column: 2,
    end_line: line,
    end_column: 5,
    message: message.as_ptr(),
    message_len: message.len(),
    ..Default::default()
  };
  parcel_diagnostics_add_code_highlight(list, &highlight)
}

/// A plugin fails a call by pushing to the list its out-param starts with:
/// diagnostics with any number of code frames, highlights and hints.
#[test]
fn diagnostics_pushed_to_the_out_param_fail_the_call() {
  let options = ParcelOptions::default();
  let context = OptionsContext::new(&options);
  let mut out = context.out_param();
  let list = out.diagnostics;
  assert_ne!(
    list, 0,
    "Parcel should hand every call a list to report through"
  );

  assert!(push_message(list, "two places disagree"));
  assert!(add_frame(
    list,
    &test_utils::path("/project/a.js").to_string_lossy()
  ));
  assert!(add_highlight(list, 1, Some("here")));
  assert!(add_highlight(list, 3, None));
  let (url, code, language) = ("custom:generated", "let x = 1;", "js");
  let in_memory = CodeFrameOptions {
    url: url.as_ptr(),
    url_len: url.len(),
    code: code.as_ptr(),
    code_len: code.len(),
    language: language.as_ptr(),
    language_len: language.len(),
    ..Default::default()
  };
  assert!(parcel_diagnostics_add_code_frame(list, &in_memory));
  assert!(add_highlight(list, 1, Some("and here")));
  for hint in ["first hint", "second hint"] {
    assert!(parcel_diagnostics_add_hint(list, hint.as_ptr(), hint.len()));
  }
  assert!(push_message(list, "and another thing"));

  let diagnostics = read_cdiagnostic(&mut out, Some(&context));
  assert_eq!(diagnostics.len(), 2);
  let first = &diagnostics[0];
  assert_eq!(first.message, "two places disagree");
  assert_eq!(first.hints, ["first hint", "second hint"]);
  assert_eq!(first.code_frames.len(), 2);

  let file = &first.code_frames[0];
  assert_eq!(file.url, Some(SourceUrl::from_path(&path("/project/a.js"))));
  assert_eq!(file.code_highlights.len(), 2);
  assert_eq!(file.code_highlights[0].message.as_deref(), Some("here"));
  assert_eq!(
    (
      file.code_highlights[0].start.line,
      file.code_highlights[0].start.column
    ),
    (1, 2)
  );
  assert_eq!(
    (
      file.code_highlights[0].end.line,
      file.code_highlights[0].end.column
    ),
    (1, 5)
  );
  assert_eq!(file.code_highlights[1].message, None);

  let generated = &first.code_frames[1];
  assert_eq!(
    generated.url,
    Some(SourceUrl::parse("custom:generated").unwrap())
  );
  assert_eq!(generated.code.as_deref(), Some("let x = 1;"));
  assert_eq!(generated.language, Some(AssetType::Js));
  assert_eq!(generated.code_highlights.len(), 1);

  assert_eq!(diagnostics[1].message, "and another thing");
  assert!(diagnostics[1].code_frames.is_empty());
}

/// A frame of a file on disk can show other code than the file's, e.g. an
/// asset's content after an earlier transformer changed it.
#[test]
fn file_code_frames_can_show_the_plugins_code() {
  let options = ParcelOptions::default();
  let context = OptionsContext::new(&options);
  let mut out = context.out_param();
  let list = out.diagnostics;

  assert!(push_message(list, "bad syntax"));
  let file_path = test_utils::path("/project/a.js")
    .to_string_lossy()
    .into_owned();
  let code = "let a = ;";
  let frame = CodeFrameOptions {
    file_path: file_path.as_ptr(),
    file_path_len: file_path.len(),
    code: code.as_ptr(),
    code_len: code.len(),
    ..Default::default()
  };
  assert!(parcel_diagnostics_add_code_frame(list, &frame));

  let diagnostics = read_cdiagnostic(&mut out, Some(&context));
  let frame = &diagnostics[0].code_frames[0];
  assert_eq!(
    frame.url,
    Some(SourceUrl::from_path(&path("/project/a.js")))
  );
  assert_eq!(frame.code.as_deref(), Some(code));
}

/// A plugin that never touches the list, as one built before it existed, does
/// not fail the call.
#[test]
fn an_untouched_out_param_reports_nothing() {
  let options = ParcelOptions::default();
  let context = OptionsContext::new(&options);
  let mut out = context.out_param();
  assert!(read_cdiagnostic(&mut out, Some(&context)).is_empty());
}

/// The builders add to a diagnostic and frame that exist, in a list the plugin
/// may add to, and to nothing else.
#[test]
fn diagnostics_builders_reject_what_they_cannot_add_to() {
  let options = ParcelOptions::default();
  let context = OptionsContext::new(&options);
  let list = context.out_param().diagnostics;

  // Nothing to add to yet.
  assert!(!add_frame(list, "/a.js"));
  assert!(!parcel_diagnostics_add_hint(list, b"hint".as_ptr(), 4));
  assert!(push_message(list, "message"));
  assert!(
    !add_highlight(list, 1, None),
    "there is no frame to add it to"
  );
  assert!(add_frame(list, "/a.js"));
  assert!(!add_highlight(list, 0, None), "lines are 1-based");
  assert!(!parcel_diagnostics_add_hint(list, ptr::null(), 0));

  // A diagnostic needs a message.
  let empty = DiagnosticEntryOptions::default();
  assert!(!parcel_diagnostics_push(list, &empty));
  let unsized_entry = DiagnosticEntryOptions {
    size: 0,
    message: b"message".as_ptr(),
    message_len: 7,
    ..Default::default()
  };
  assert!(!parcel_diagnostics_push(list, &unsized_entry));
  assert!(!parcel_diagnostics_push(list, ptr::null()));

  // Lists Parcel handed the plugin are reported exactly as they were.
  let handed_out = context.hand_out(vec![parcel_core::Diagnostic::from_message(
    "read failed".into(),
  )]);
  assert!(!push_message(handed_out, "more"));
  assert_eq!(parcel_diagnostics_get_count(handed_out), 1);
  assert!(!push_message(0, "nowhere"));
}

/// A list the plugin creates is what it logs a diagnostic with several frames
/// through.
#[test]
fn created_lists_are_reported_through_a_diagnostic() {
  let options = ParcelOptions::default();
  let context = OptionsContext::new(&options);
  let list = parcel_diagnostics_create(context.handle());
  assert_ne!(list, 0);
  assert_eq!(parcel_diagnostics_create(0), 0);

  assert!(push_message(list, "a warning"));
  assert!(add_frame(list, "/a.js"));
  assert!(add_frame(list, "/b.js"));
  // Readable like any other list while it is being built.
  assert_eq!(parcel_diagnostics_get_count(list), 1);
  assert_eq!(parcel_diagnostic_get_code_frame_count(list, 0), 2);

  let logged = DiagnosticOptions {
    diagnostics: list,
    ..Default::default()
  };
  let diagnostics = unsafe { copy_plugin_cdiagnostic(&logged, Some(&context)) };
  assert_eq!(diagnostics.len(), 1);
  assert_eq!(diagnostics[0].code_frames.len(), 2);
}

fn entry_options(file_path: &str, target: *const TargetOptions) -> EntryOptions {
  EntryOptions {
    file_path: file_path.as_ptr(),
    file_path_len: file_path.len(),
    target,
    ..EntryOptions::default()
  }
}

#[test]
fn entries_add_resolves_targets_from_what_is_set_and_the_defaults() {
  let options = ParcelOptions {
    input_fs: Arc::new(MemoryFileSystem::new()),
    project_root: path("/project"),
    default_target_options: parcel_core::DefaultTargetOptions {
      public_url: "/".into(),
      ..Default::default()
    },
    ..Default::default()
  };
  let context = EntriesContext::new(&options);
  let file_path = test_utils::path("/project/server.js");
  let file_path = file_path.to_str().unwrap();
  let dist_dir = test_utils::path("/out");
  let dist_dir = dist_dir.to_str().unwrap();

  // Nothing set: a browser target with every default.
  assert!(parcel_entries_add(
    context.handle(),
    &entry_options(file_path, ptr::null())
  ));

  let engines = Engines {
    node: 18 << 8,
    ..Engines::from(&CoreEngines::default())
  };
  let define = |name: &'static str, value: &'static str| TargetDefine {
    name: name.as_ptr(),
    name_len: name.len(),
    value: value.as_ptr(),
    value_len: value.len(),
  };
  let defines = [define("__DEV__", "false")];
  let condition = "custom";
  let conditions = [CustomCondition {
    name: condition.as_ptr(),
    name_len: condition.len(),
  }];
  let target = TargetOptions {
    environment: Environment::PARCEL_ENV_WORKERD as u8,
    flags: TargetOptionFlags::PARCEL_TARGET_HAS_OUTPUT_FORMAT as u8
      | TargetOptionFlags::PARCEL_TARGET_HAS_INCLUDE_NODE_MODULES as u8
      | TargetOptionFlags::PARCEL_TARGET_HAS_DEFINES as u8
      | TargetOptionFlags::PARCEL_TARGET_HAS_CONDITIONS as u8,
    defines: defines.as_ptr(),
    defines_len: defines.len(),
    conditions: CoreExportsCondition::REACT_SERVER.bits(),
    custom_conditions: conditions.as_ptr(),
    custom_conditions_len: conditions.len(),
    output_format: OutputFormat::PARCEL_OUTPUT_FORMAT_COMMONJS as u8,
    include_node_modules: false,
    engines: &engines,
    dist_dir: dist_dir.as_ptr(),
    dist_dir_len: dist_dir.len(),
    public_url: "".as_ptr(),
    ..TargetOptions::default()
  };
  let code = "module.exports = 1;";
  let entry = EntryOptions {
    code: code.as_ptr(),
    code_len: code.len(),
    ..entry_options(file_path, &target)
  };
  assert!(parcel_entries_add(context.handle(), &entry));

  let entries = context.entries.into_inner().unwrap();
  let [default, server] = &entries[..] else {
    panic!("expected two entries, got {entries:?}");
  };
  assert_eq!(default.target.environment, CoreEnvironment::Browser);
  assert_eq!(default.target.dist_dir, path("/project/dist"));
  assert_eq!(default.target.public_url, "/");
  assert!(default.is_file());
  assert!(default.target.defines.is_empty());
  assert!(default.target.conditions.is_empty());

  assert_eq!(server.target.environment, CoreEnvironment::Workerd);
  assert_eq!(server.target.output_format, CoreOutputFormat::Commonjs);
  assert_eq!(server.target.engines.node.map(|v| v.major()), Some(18));
  assert_eq!(server.target.dist_dir, path("/out"));
  // Set, though empty.
  assert_eq!(server.target.public_url, "");
  assert_eq!(
    server.target.include_node_modules,
    parcel_core::IncludeNodeModules::Bool(false)
  );
  assert_eq!(
    server.target.defines.iter().collect::<Vec<_>>(),
    [(&"__DEV__".to_string(), &"false".to_string())]
  );
  assert_eq!(
    server.target.conditions,
    CoreConditions::from_names(["react-server", "custom"])
  );
  let handle = &*server.target as *const CoreTarget as Target;
  assert_eq!(
    parcel_target_get_conditions(handle),
    CoreExportsCondition::REACT_SERVER.bits()
  );
  assert_eq!(parcel_target_get_custom_condition_count(handle), 1);
  assert_eq!(
    string_output(|buffer| parcel_target_get_custom_condition(buffer, handle, 0)).as_deref(),
    Some("custom")
  );
  assert_eq!(
    parcel_target_get_environment(handle),
    Environment::PARCEL_ENV_WORKERD
  );
  assert_eq!(
    server.content.as_ref().unwrap().read().unwrap().to_vec(),
    code.as_bytes()
  );
}

#[test]
fn entries_add_rejects_what_it_cannot_honor() {
  let options = ParcelOptions::default();
  let context = EntriesContext::new(&options);
  let file_path = test_utils::path("/project/server.js");
  let file_path = file_path.to_str().unwrap();

  // A relative path.
  assert!(!parcel_entries_add(
    context.handle(),
    &entry_options("server.js", ptr::null())
  ));
  // No path.
  assert!(!parcel_entries_add(
    context.handle(),
    &EntryOptions::default()
  ));
  // A target flag this build doesn't know.
  let target = TargetOptions {
    flags: 1 << 7,
    ..TargetOptions::default()
  };
  assert!(!parcel_entries_add(
    context.handle(),
    &entry_options(file_path, &target)
  ));
  // An environment this build doesn't know.
  let target = TargetOptions {
    environment: 200,
    ..TargetOptions::default()
  };
  assert!(!parcel_entries_add(
    context.handle(),
    &entry_options(file_path, &target)
  ));
  // Only browser code can be isomorphic.
  let target = TargetOptions {
    environment: Environment::PARCEL_ENV_NODE as u8,
    is_isomorphic: true,
    ..TargetOptions::default()
  };
  assert!(!parcel_entries_add(
    context.handle(),
    &entry_options(file_path, &target)
  ));
  // Conditions without the array they say there are.
  let target = TargetOptions {
    flags: TargetOptionFlags::PARCEL_TARGET_HAS_CONDITIONS as u8,
    custom_conditions_len: 1,
    ..TargetOptions::default()
  };
  assert!(!parcel_entries_add(
    context.handle(),
    &entry_options(file_path, &target)
  ));
  // A condition flag this build doesn't know.
  let target = TargetOptions {
    flags: TargetOptionFlags::PARCEL_TARGET_HAS_CONDITIONS as u8,
    conditions: 1 << 31,
    ..TargetOptions::default()
  };
  assert!(!parcel_entries_add(
    context.handle(),
    &entry_options(file_path, &target)
  ));
  assert!(context.entries.into_inner().unwrap().is_empty());
}

#[test]
fn entries_add_configures_other_environments() {
  let options = ParcelOptions {
    input_fs: Arc::new(MemoryFileSystem::new()),
    project_root: path("/project"),
    ..Default::default()
  };
  let context = EntriesContext::new(&options);
  let file_path = test_utils::path("/project/server.js");
  let file_path = file_path.to_str().unwrap();

  let public_url = "/static/";
  let environments = [TargetOptions {
    environment: Environment::PARCEL_ENV_BROWSER as u8,
    public_url: public_url.as_ptr(),
    public_url_len: public_url.len(),
    is_isomorphic: true,
    ..TargetOptions::default()
  }];
  let target = TargetOptions {
    environment: Environment::PARCEL_ENV_NODE as u8,
    environments: environments.as_ptr(),
    environments_len: environments.len(),
    ..TargetOptions::default()
  };
  assert!(parcel_entries_add(
    context.handle(),
    &entry_options(file_path, &target)
  ));
  let entries = context.entries.into_inner().unwrap();
  let [server] = &entries[..] else {
    panic!("expected one entry, got {entries:?}");
  };
  let client = server.target.with_environment(CoreEnvironment::Browser);
  assert_eq!(client.public_url, "/static/");
  assert!(client.is_isomorphic() && !server.target.is_isomorphic());
  let flags = parcel_target_get_env_flags(&*client as *const CoreTarget as Target);
  assert!(flags & EnvironmentFlags::PARCEL_ENV_FLAG_IS_ISOMORPHIC as u8 != 0);
  // What it leaves unset is derived from the server's target.
  assert_eq!(client.output_format, CoreOutputFormat::Esmodule);
  assert_eq!(client.dist_dir, server.target.dist_dir);
}

#[test]
fn entries_add_rejects_nested_environments() {
  let options = ParcelOptions::default();
  let context = EntriesContext::new(&options);
  let file_path = test_utils::path("/project/server.js");
  let file_path = file_path.to_str().unwrap();

  let nested = [TargetOptions::default()];
  let environments = [TargetOptions {
    environment: Environment::PARCEL_ENV_BROWSER as u8,
    environments: nested.as_ptr(),
    environments_len: nested.len(),
    ..TargetOptions::default()
  }];
  let target = TargetOptions {
    environment: Environment::PARCEL_ENV_NODE as u8,
    environments: environments.as_ptr(),
    environments_len: environments.len(),
    ..TargetOptions::default()
  };
  assert!(!parcel_entries_add(
    context.handle(),
    &entry_options(file_path, &target)
  ));
  // The entry's own environment.
  let environments = [TargetOptions {
    environment: Environment::PARCEL_ENV_NODE as u8,
    ..TargetOptions::default()
  }];
  let target = TargetOptions {
    environment: Environment::PARCEL_ENV_NODE as u8,
    environments: environments.as_ptr(),
    environments_len: environments.len(),
    ..TargetOptions::default()
  };
  assert!(!parcel_entries_add(
    context.handle(),
    &entry_options(file_path, &target)
  ));
  assert!(context.entries.into_inner().unwrap().is_empty());
}

/// A resolver resolving `virtual.css` as a virtual module, with `load` set.
extern "C" fn resolve_virtual(
  _dependency: Dependency,
  _specifier: *const u8,
  _specifier_len: usize,
  _pipeline: *const u8,
  _pipeline_len: usize,
  _options: Options,
  result: *mut ResolveResult,
  _state: *mut c_void,
  _diagnostic: *mut DiagnosticOptions,
) {
  let file = test_utils::path("/project/src/virtual.css")
    .to_string_lossy()
    .into_owned();
  let result = unsafe { &mut *result };
  result.resolution_type = ResolutionType::PARCEL_RESOLUTION_FILE_PATH as ResolutionTypeFFI;
  parcel_buffer_write_utf8(&mut result.file_path, file.as_ptr(), file.len());
  result.load = true;
}

/// Loads the virtual module from `index.scss`, read through the call's `Options`.
extern "C" fn load_virtual(
  args: *const LoadArgs,
  _state: *mut c_void,
  _diagnostic: *mut DiagnosticOptions,
) {
  let args = unsafe { &*args };
  let (_, source) = read_file(args.options, "/project/src/index.scss");
  let code = format!("/* loaded */ {}", source.unwrap());
  parcel_asset_set_content_utf8(args.asset, code.as_ptr(), code.len(), ptr::null(), 0);
}

#[test]
fn resolvers_load_virtual_modules() {
  let (options, fs) = tracked_project();
  let dyn_fs: Arc<dyn FileSystem> = fs.clone();
  let resolvers: Vec<Arc<dyn Resolver>> = vec![Arc::new(CPlugin::test_resolver(
    resolve_virtual,
    Some(load_virtual),
  ))];
  let transformers = Default::default();
  let ctx = PluginContext::new(&options, &dyn_fs).with_resolvers(&resolvers, &transformers);
  let dep = CoreDependency {
    import_type: ImportType::StyleSheet,
    ..dependency_fixture(target_fixture())
  };

  let DependencyResolution::Deferred(req) = ctx.resolve(&dep).unwrap() else {
    panic!("not resolved to an asset");
  };
  assert!(req.content.downcast_ref::<LoadContent>().is_some());
  // Resolving again is the same request, so it isn't transformed again.
  let DependencyResolution::Deferred(again) = ctx.resolve(&dep).unwrap() else {
    panic!("not resolved to an asset");
  };
  assert!(req.content.eq(&*again.content));
  assert!(fs.take().invalidate_on_file_change.is_empty());

  let asset = CoreAsset {
    loc: req.loc.clone(),
    content: req.content.clone(),
    ..asset_fixture(target_fixture())
  };
  let asset = resolvers[0].load(asset, &ctx).unwrap();
  assert_eq!(
    asset.content.read_string().unwrap(),
    "/* loaded */ a { color: red }"
  );
  assert_eq!(
    fs.take().invalidate_on_file_change,
    [path("/project/src/index.scss")]
  );
}

extern "C" fn resolve_virtual_with_code(
  dependency: Dependency,
  specifier: *const u8,
  specifier_len: usize,
  pipeline: *const u8,
  pipeline_len: usize,
  options: Options,
  result: *mut ResolveResult,
  state: *mut c_void,
  diagnostic: *mut DiagnosticOptions,
) {
  resolve_virtual(
    dependency,
    specifier,
    specifier_len,
    pipeline,
    pipeline_len,
    options,
    result,
    state,
    diagnostic,
  );
  let result = unsafe { &mut *result };
  parcel_buffer_write_utf8(&mut result.code, b"x".as_ptr(), 1);
}

#[test]
fn resolving_with_load_needs_the_load_entry_point_and_no_code() {
  let (options, fs) = tracked_project();
  let dyn_fs: Arc<dyn FileSystem> = fs.clone();
  let dep = CoreDependency {
    import_type: ImportType::StyleSheet,
    // Not optional, which would exclude it rather than fail.
    flags: CoreDependencyFlags::SIDE_EFFECTS,
    ..dependency_fixture(target_fixture())
  };
  for (resolve, load, message) in [
    (
      resolve_virtual as ParcelPluginResolveFn,
      None,
      "with `load`, but the plugin doesn't export `parcel_plugin_load()`",
    ),
    (
      resolve_virtual_with_code,
      Some(load_virtual as ParcelPluginLoadFn),
      "with both `code` and `load`",
    ),
  ] {
    let resolvers: Vec<Arc<dyn Resolver>> = vec![Arc::new(CPlugin::test_resolver(resolve, load))];
    let transformers = Default::default();
    let ctx = PluginContext::new(&options, &dyn_fs).with_resolvers(&resolvers, &transformers);
    let error = ctx.resolve(&dep).unwrap_err();
    assert!(
      error.0.iter().any(|d| d.message.ends_with(message)),
      "{:?}",
      error.0
    );
  }
}

#[test]
fn outputs_add_collects_files_with_absolute_paths() {
  let context = OutputsContext::default();
  let path = test_utils::path("/project/dist/deploy.json");
  let path = path.to_str().unwrap();
  let contents = br#"{"main": "worker.js"}"#;
  assert!(parcel_outputs_add(
    context.handle(),
    path.as_ptr(),
    path.len(),
    contents.as_ptr(),
    contents.len()
  ));
  // A relative path, and no path.
  assert!(!parcel_outputs_add(
    context.handle(),
    "deploy.json".as_ptr(),
    "deploy.json".len(),
    contents.as_ptr(),
    contents.len()
  ));
  assert!(!parcel_outputs_add(
    context.handle(),
    ptr::null(),
    0,
    contents.as_ptr(),
    contents.len()
  ));
  assert_eq!(
    context.outputs.into_inner().unwrap(),
    vec![parcel_core::OutputFile {
      path: PathId::new(std::path::Path::new(path)),
      contents: contents.to_vec(),
    }]
  );
}

/// A resolver whose generated module is empty.
extern "C" fn resolve_empty_code(
  _dependency: Dependency,
  _specifier: *const u8,
  _specifier_len: usize,
  _pipeline: *const u8,
  _pipeline_len: usize,
  _options: Options,
  result: *mut ResolveResult,
  _state: *mut c_void,
  _diagnostic: *mut DiagnosticOptions,
) {
  let file = test_utils::path("/project/src/generated.css")
    .to_string_lossy()
    .into_owned();
  let result = unsafe { &mut *result };
  result.resolution_type = ResolutionType::PARCEL_RESOLUTION_FILE_PATH as ResolutionTypeFFI;
  parcel_buffer_write_utf8(&mut result.file_path, file.as_ptr(), file.len());
  parcel_buffer_write_utf8(&mut result.code, b"x".as_ptr(), 0);
  result.has_code = true;
}

#[test]
fn resolvers_can_generate_empty_modules() {
  let (options, fs) = tracked_project();
  let dyn_fs: Arc<dyn FileSystem> = fs.clone();
  let resolvers: Vec<Arc<dyn Resolver>> =
    vec![Arc::new(CPlugin::test_resolver(resolve_empty_code, None))];
  let transformers = Default::default();
  let ctx = PluginContext::new(&options, &dyn_fs).with_resolvers(&resolvers, &transformers);
  let dep = CoreDependency {
    import_type: ImportType::StyleSheet,
    ..dependency_fixture(target_fixture())
  };
  let DependencyResolution::Deferred(req) = ctx.resolve(&dep).unwrap() else {
    panic!("not resolved to an asset");
  };
  // Rather than the contents of the file, which doesn't exist.
  assert_eq!(req.content.read_string().unwrap(), "");
}

/// A resolver returning a pipeline, and tags that aren't whole ids.
extern "C" fn resolve_invalid_tags(
  _dependency: Dependency,
  _specifier: *const u8,
  _specifier_len: usize,
  _pipeline: *const u8,
  _pipeline_len: usize,
  _options: Options,
  result: *mut ResolveResult,
  _state: *mut c_void,
  _diagnostic: *mut DiagnosticOptions,
) {
  let file = test_utils::path("/project/src/generated.css")
    .to_string_lossy()
    .into_owned();
  let result = unsafe { &mut *result };
  result.resolution_type = ResolutionType::PARCEL_RESOLUTION_FILE_PATH as ResolutionTypeFFI;
  parcel_buffer_write_utf8(&mut result.file_path, file.as_ptr(), file.len());
  parcel_buffer_write_utf8(&mut result.pipeline, b"custom".as_ptr(), 6);
  parcel_buffer_write(&mut result.tags, [0u8; 17].as_ptr(), 17);
}

#[test]
fn invalid_resolved_tags_are_an_error() {
  let (options, fs) = tracked_project();
  let dyn_fs: Arc<dyn FileSystem> = fs.clone();
  let resolvers: Vec<Arc<dyn Resolver>> =
    vec![Arc::new(CPlugin::test_resolver(resolve_invalid_tags, None))];
  let transformers = Default::default();
  let ctx = PluginContext::new(&options, &dyn_fs).with_resolvers(&resolvers, &transformers);
  let dep = CoreDependency {
    flags: CoreDependencyFlags::SIDE_EFFECTS,
    ..dependency_fixture(target_fixture())
  };
  let error = ctx.resolve(&dep).unwrap_err();
  assert!(
    error.0.iter().any(|d| d
      .message
      .ends_with("with invalid tags: 17 bytes is not a whole number of 16-byte tag ids")),
    "{:?}",
    error.0
  );
}
