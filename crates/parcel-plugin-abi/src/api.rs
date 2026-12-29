//! The table of host functions passed to a plugin at initialization.
//!
//! Plugins do not link against Parcel's symbols. A shared library cannot resolve
//! undefined symbols against the process that loads it on Windows, and doing so on
//! macOS and Linux required linker flags every plugin crate had to opt into. Parcel
//! hands the plugin this struct instead, and the SDKs call through it.
//!
//! Fields are only ever appended. A plugin checks `abi` against
//! [`PARCEL_ABI_VERSION`] at startup: appending cannot change the size of an
//! existing field, so a changed signature — on one of these functions or on a
//! plugin entry point — is invisible to `size`, and the version number is what
//! catches it.
//!
//! `size` is checked per function instead. Every host passes at least the first
//! layout (`PARCEL_API_MIN_SIZE` in plugin.h, ending at `FIRST_LAYOUT_END` in
//! build/shims.rs), and plugins call those functions unchecked. Until the first
//! alpha is released that is the whole table, which can still grow freely. A function appended after it is only called once the plugin has
//! checked that `size` covers it, which the SDKs and plugin.h's wrappers do on
//! every call. So a plugin built against a newer SDK still loads on an older
//! Parcel, and only fails if it actually calls something that Parcel lacks.
//!
//! The structs these functions exchange evolve the same way, each through its own
//! `size` field; see the `extensible` module.
//!
//! Adding a host function means adding it here too. The test at the bottom of
//! this file fails if the table and the crate's exported functions drift apart.
//!
//! New functions follow these naming conventions. A few existing ones predate
//! them, and keep their names, since renaming would break plugins.
//!
//! | Convention | Example |
//! | --- | --- |
//! | Prefixed with the handle the function acts on: `asset_`, `dep_`, `bundle_`, `bundle_graph_`, `target_`, `options_`, `entries_`, `diagnostic_`/`diagnostics_`, `fs_`, `buffer_` | `parcel_target_get_dist_dir()` |
//! | The prefix for a `Dependency` is `dep_`. Spelled out, `dependency` names something else's dependencies | `parcel_dep_get_flags()`, `parcel_asset_get_dependency()` |
//! | `get_` reads, `set_` replaces, `add_` appends | `parcel_asset_set_type()`, `parcel_asset_add_dependency()` |
//! | A list is a `get_<item>_count()` and a `get_<item>()` taking an index | `parcel_bundle_get_asset_count()`, `parcel_bundle_get_asset()` |
//! | A sequence Parcel computes as it goes, rather than stores, is a `get_next_<item>()` advancing an opaque `uint64_t *cursor` that starts at zero, and returning false at the end | `parcel_bundle_graph_get_next_resolved_dependency()` |
//! | A string or bytes are returned into a `Buffer *` passed first; a struct into a size-prefixed out-param passed first | `parcel_bundle_get_name(buf, bundle)` |
//! | `_utf8` marks the variant that takes or returns text Parcel trusts to be UTF-8 | `parcel_asset_set_content_utf8()` |
//! | Booleans are bits in a `*_flags` bitfield rather than separate getters | `parcel_asset_get_flags()` |
//! | An `Options` handle, when needed, comes after the handle acted on | `parcel_dep_get_source_path(buf, dep, options)` |
//! | Acronyms are lowercase in C (`url`, `hmr`), and cased by each SDK's rules: Rust `url`, Go `URL`, Swift `URL` (`url` when it leads a name) | `parcel_bundle_get_absolute_url()` |
//! build.rs generates `plugin.h`, including a C wrapper for each function here,
//! and copies it into the Go and Swift SDKs, which call those wrappers.

use std::ffi::c_void;

use crate::*;

/// The plugin ABI implemented by this build of Parcel.
///
/// Bumped whenever a change would make an existing plugin binary unsafe to load:
/// a changed or removed [`ParcelApi`] field, or a changed plugin entry point
/// signature. Appending to `ParcelApi` is compatible in both directions and does
/// not bump it — plugins check `size` before calling an appended function.
///
/// Bumping this invalidates every plugin ever built, so prefer appending. To give
/// a host function a different signature, append a new field and leave the old one
/// pointing at a shim: `abi` stays put and existing plugins keep working across
/// the upgrade. That leaves plugin entry point signatures, which are not in this
/// table, as about the only thing a bump is genuinely needed for.
///
/// Structs passed by pointer do not need a bump either: each starts with its own
/// `size`, so fields can be appended to them too.
///
/// # Evolving the entry points
///
/// The entry points a plugin exports (`parcel_plugin_transform()` and so on, see
/// the `entry_points` module) are the one part of the ABI a host can't extend by
/// appending, so they change only like this:
///
/// - New per-call state reaches plugins through the `Options` handle every entry
///   point already receives: Parcel adds it to its `OptionsContext` and exposes
///   it through new host functions taking `Options`. Most needs end here.
/// - New output goes in a size-prefixed struct the entry point already fills
///   (`ResolveResult`, `OptimizeResult`, `DiagnosticOptions`), by appending a
///   field.
/// - An entry point whose arguments must change ships as a new symbol, such as
///   `parcel_plugin_optimize2()`. Parcel looks for the new symbol first and
///   falls back to the old one, so plugins built either way keep loading. An SDK
///   exports whichever it was built for.
/// - A new entry point, numbered or not, takes its inputs as one size-prefixed
///   args struct, so later inputs are appended rather than needing another
///   symbol.
///
/// None of these needs a bump, which is why one should never be necessary.
///
/// A published plugin repeats this in its package.json as `parcel.abi`, which
/// lets Parcel reject a mismatch before opening the library. That copy is
/// human-written metadata; the authoritative check is the one the plugin makes
/// against this field.
pub const PARCEL_ABI_VERSION: u32 = 1;

#[repr(C)]
pub struct ParcelApiHeader {
  /// `size_of::<ParcelApi>()` as the host was built. Always the first member.
  pub size: usize,
  /// [`PARCEL_ABI_VERSION`] as the host was built.
  pub abi: u32,
  /// Room for a minor version, should appended functions ever need to be
  /// detectable by something more readable than `size`.
  pub _reserved: u32,
}

/// The host functions available to a plugin.
#[repr(C)]
pub struct ParcelApi {
  /// Size and abi version. Always the first member.
  pub header: ParcelApiHeader,
  pub asset_get_content: unsafe extern "C" fn(
    buf: *mut Buffer,
    asset: AssetRef,
    options: Options,
    diagnostics: *mut Diagnostics,
  ) -> bool,
  pub asset_get_content_utf8: unsafe extern "C" fn(
    buf: *mut Buffer,
    asset: AssetRef,
    options: Options,
    diagnostics: *mut Diagnostics,
  ) -> bool,
  pub asset_set_content:
    unsafe extern "C" fn(asset: Asset, data: *const u8, len: usize, map: *const u8, map_len: usize),
  pub asset_set_content_utf8:
    unsafe extern "C" fn(asset: Asset, data: *const u8, len: usize, map: *const u8, map_len: usize),
  pub asset_set_custom_content: unsafe extern "C" fn(
    asset: Asset,
    ty: *const [u8; 16],
    content: *mut c_void,
    read: Option<
      extern "C" fn(content: *const c_void, buf: *mut Buffer, diagnostic: *mut DiagnosticOptions),
    >,
    package: Option<
      extern "C" fn(
        content: *const c_void,
        bundle_graph: BundleGraph,
        bundle: Bundle,
        options: Options,
        buf: *mut Buffer,
        diagnostic: *mut DiagnosticOptions,
      ),
    >,
    free: Option<extern "C" fn(content: *mut c_void)>,
  ),
  pub asset_get_custom_content:
    unsafe extern "C" fn(ty: *mut [u8; 16], content: *mut *mut c_void, asset: AssetRef) -> bool,
  pub asset_get_type: unsafe extern "C" fn(buf: *mut Buffer, asset: AssetRef),
  pub asset_set_type: unsafe extern "C" fn(asset: Asset, ty: *const u8, ty_len: usize),
  pub asset_get_file_path:
    unsafe extern "C" fn(buf: *mut Buffer, asset: AssetRef, options: Options),
  pub asset_get_pipeline: unsafe extern "C" fn(buf: *mut Buffer, asset: AssetRef),
  pub asset_set_pipeline:
    unsafe extern "C" fn(asset: Asset, pipeline: *const u8, pipeline_len: usize),
  pub asset_get_bundle_behavior: unsafe extern "C" fn(asset: AssetRef) -> BundleBehavior,
  pub asset_set_bundle_behavior: unsafe extern "C" fn(asset: Asset, behavior: BundleBehaviorFFI),
  pub asset_get_flags: unsafe extern "C" fn(asset: AssetRef) -> AssetFlagsFFI,
  pub asset_set_flags: unsafe extern "C" fn(asset: Asset, flags: AssetFlagsFFI),
  pub asset_get_unique_key: unsafe extern "C" fn(buf: *mut Buffer, asset: AssetRef),
  pub asset_set_unique_key: unsafe extern "C" fn(asset: Asset, key: *const u8, key_len: usize),
  pub asset_add_export_symbol: unsafe extern "C" fn(asset: Asset, name: *const u8, name_len: usize),
  pub buffer_free: unsafe extern "C" fn(buf: *mut Buffer),
  pub buffer_alloc: unsafe extern "C" fn(data: *const u8, len: usize) -> Buffer,
  pub buffer_write: unsafe extern "C" fn(buf: *mut Buffer, data: *const u8, len: usize),
  pub buffer_write_utf8: unsafe extern "C" fn(buf: *mut Buffer, data: *const u8, len: usize),
  pub bundle_get_type: unsafe extern "C" fn(buf: *mut Buffer, bundle: Bundle),
  pub bundle_get_target: unsafe extern "C" fn(bundle: Bundle) -> Target,
  pub bundle_get_bundle_behavior: unsafe extern "C" fn(bundle: Bundle) -> BundleBehavior,
  pub bundle_get_flags: unsafe extern "C" fn(bundle: Bundle) -> BundleFlagsFFI,
  pub bundle_get_dist_path: unsafe extern "C" fn(buf: *mut Buffer, bundle: Bundle),
  pub bundle_get_asset_count: unsafe extern "C" fn(bundle: Bundle) -> usize,
  pub bundle_get_asset: unsafe extern "C" fn(bundle: Bundle, index: usize) -> AssetIndex,
  pub bundle_get_entry_asset_count: unsafe extern "C" fn(bundle: Bundle) -> usize,
  pub bundle_get_entry_asset: unsafe extern "C" fn(bundle: Bundle, index: usize) -> AssetIndex,
  pub bundle_get_main_entry_asset: unsafe extern "C" fn(bundle: Bundle) -> AssetIndex,
  pub bundle_get_name: unsafe extern "C" fn(buf: *mut Buffer, bundle: Bundle),
  pub bundle_get_absolute_url: unsafe extern "C" fn(buf: *mut Buffer, bundle: Bundle),
  pub bundle_get_relative_url: unsafe extern "C" fn(buf: *mut Buffer, bundle: Bundle, from: Bundle),
  pub bundle_get_relative_specifier:
    unsafe extern "C" fn(buf: *mut Buffer, bundle: Bundle, from: Bundle),
  pub bundle_graph_get_asset_count: unsafe extern "C" fn(bundle_graph: BundleGraph) -> usize,
  pub bundle_graph_get_asset:
    unsafe extern "C" fn(bundle_graph: BundleGraph, index: AssetIndex) -> AssetRef,
  pub bundle_graph_get_bundle_count: unsafe extern "C" fn(bundle_graph: BundleGraph) -> usize,
  pub bundle_graph_get_bundle:
    unsafe extern "C" fn(bundle_graph: BundleGraph, index: BundleIndex) -> Bundle,
  pub bundle_graph_get_dependency_resolution: unsafe extern "C" fn(
    resolution: *mut BundleGraphDependencyResolution,
    bundle_graph: BundleGraph,
    asset: AssetIndex,
    dependency_index: usize,
  ),
  pub asset_get_dependency_count: unsafe extern "C" fn(asset: AssetRef) -> usize,
  pub asset_get_dependency: unsafe extern "C" fn(asset: AssetRef, index: usize) -> Dependency,
  pub asset_add_dependency:
    unsafe extern "C" fn(asset: Asset, dep: *const DependencyOptions) -> bool,
  pub dep_get_specifier: unsafe extern "C" fn(buf: *mut Buffer, dep: Dependency),
  pub dep_get_specifier_type: unsafe extern "C" fn(dep: Dependency) -> SpecifierType,
  pub dep_get_priority: unsafe extern "C" fn(dep: Dependency) -> Priority,
  pub dep_get_bundle_behavior: unsafe extern "C" fn(dep: Dependency) -> BundleBehavior,
  pub dep_get_flags: unsafe extern "C" fn(dep: Dependency) -> DependencyFlagsFFI,
  pub dep_get_conditions: unsafe extern "C" fn(dep: Dependency) -> ExportsConditionsFFI,
  pub dep_get_import_type: unsafe extern "C" fn(dep: Dependency) -> ImportType,
  pub dep_get_source_path:
    unsafe extern "C" fn(buf: *mut Buffer, dep: Dependency, options: Options),
  pub dep_get_resolve_from:
    unsafe extern "C" fn(buf: *mut Buffer, dep: Dependency, options: Options),
  pub dep_get_target: unsafe extern "C" fn(dep: Dependency) -> Target,
  pub options_get_project_root: unsafe extern "C" fn(buf: *mut Buffer, options: Options),
  pub options_get_env:
    unsafe extern "C" fn(buf: *mut Buffer, options: Options, key: *const u8, key_len: usize),
  pub options_get_mode: unsafe extern "C" fn(buf: *mut Buffer, options: Options),
  pub options_get_hmr: unsafe extern "C" fn(options: Options) -> bool,
  pub options_get_log_level: unsafe extern "C" fn(options: Options) -> LogLevel,
  pub asset_get_target: unsafe extern "C" fn(asset: AssetRef) -> Target,
  pub target_get_environment: unsafe extern "C" fn(target: Target) -> Environment,
  pub target_get_output_format: unsafe extern "C" fn(target: Target) -> OutputFormat,
  pub target_get_source_type: unsafe extern "C" fn(target: Target) -> SourceType,
  pub target_get_env_flags: unsafe extern "C" fn(target: Target) -> EnvironmentFlagsFFI,
  pub target_get_public_url: unsafe extern "C" fn(buf: *mut Buffer, target: Target),
  pub target_get_dist_dir: unsafe extern "C" fn(buf: *mut Buffer, target: Target, options: Options),
  pub target_get_engines: unsafe extern "C" fn(engines: *mut Engines, target: Target),
  pub asset_get_query: unsafe extern "C" fn(buf: *mut Buffer, asset: AssetRef),
  pub diagnostics_get_count: unsafe extern "C" fn(diagnostics: DiagnosticsRef) -> usize,
  pub diagnostic_get_message:
    unsafe extern "C" fn(buf: *mut Buffer, diagnostics: DiagnosticsRef, index: usize),
  pub diagnostic_get_severity:
    unsafe extern "C" fn(diagnostics: DiagnosticsRef, index: usize) -> DiagnosticSeverity,
  pub diagnostic_get_origin:
    unsafe extern "C" fn(buf: *mut Buffer, diagnostics: DiagnosticsRef, index: usize),
  pub diagnostic_get_hint_count:
    unsafe extern "C" fn(diagnostics: DiagnosticsRef, index: usize) -> usize,
  pub diagnostic_get_hint:
    unsafe extern "C" fn(buf: *mut Buffer, diagnostics: DiagnosticsRef, index: usize, hint: usize),
  pub options_log: unsafe extern "C" fn(
    options: Options,
    level: LogLevelFFI,
    message: *const u8,
    message_len: usize,
  ),
  pub options_log_diagnostic:
    unsafe extern "C" fn(options: Options, diagnostic: *const DiagnosticOptions),
  pub bundle_get_stable_key: unsafe extern "C" fn(buf: *mut Buffer, bundle: Bundle),
  pub bundle_get_hash_reference: unsafe extern "C" fn(buf: *mut Buffer, bundle: Bundle),
  pub fs_read_file: unsafe extern "C" fn(
    buf: *mut Buffer,
    options: Options,
    path: *const u8,
    path_len: usize,
  ) -> IoStatus,
  pub fs_get_kind:
    unsafe extern "C" fn(options: Options, path: *const u8, path_len: usize) -> FileKindFFI,
  pub fs_canonicalize: unsafe extern "C" fn(
    buf: *mut Buffer,
    options: Options,
    path: *const u8,
    path_len: usize,
  ) -> IoStatus,
  pub asset_resolve: unsafe extern "C" fn(
    asset: Asset,
    options: Options,
    dep: *const DependencyOptions,
    from: *const u8,
    from_len: usize,
    result: *mut ResolveResult,
    diagnostics: *mut Diagnostics,
  ) -> bool,
  pub asset_get_map: unsafe extern "C" fn(buf: *mut Buffer, asset: AssetRef),
  pub diagnostic_get_documentation_url:
    unsafe extern "C" fn(buf: *mut Buffer, diagnostics: DiagnosticsRef, index: usize),
  pub diagnostic_get_code_frame_count:
    unsafe extern "C" fn(diagnostics: DiagnosticsRef, index: usize) -> usize,
  pub diagnostic_get_code_frame: unsafe extern "C" fn(
    out: *mut CodeFrameInfo,
    diagnostics: DiagnosticsRef,
    index: usize,
    frame: usize,
  ) -> bool,
  pub diagnostic_get_code_highlight: unsafe extern "C" fn(
    out: *mut CodeHighlightInfo,
    diagnostics: DiagnosticsRef,
    index: usize,
    frame: usize,
    highlight: usize,
  ) -> bool,
  pub diagnostics_create: unsafe extern "C" fn(options: Options) -> Diagnostics,
  pub diagnostics_push: unsafe extern "C" fn(
    diagnostics: Diagnostics,
    diagnostic: *const DiagnosticEntryOptions,
  ) -> bool,
  pub diagnostics_add_code_frame:
    unsafe extern "C" fn(diagnostics: Diagnostics, frame: *const CodeFrameOptions) -> bool,
  pub diagnostics_add_code_highlight:
    unsafe extern "C" fn(diagnostics: Diagnostics, highlight: *const CodeHighlightOptions) -> bool,
  pub diagnostics_add_hint:
    unsafe extern "C" fn(diagnostics: Diagnostics, hint: *const u8, hint_len: usize) -> bool,
  pub bundle_graph_get_next_resolved_dependency: unsafe extern "C" fn(
    dependency: *mut ResolvedDependency,
    bundle_graph: BundleGraph,
    asset: AssetIndex,
    cursor: *mut u64,
  ) -> bool,
  pub bundle_graph_get_used_exports:
    unsafe extern "C" fn(buf: *mut Buffer, bundle_graph: BundleGraph, asset: AssetIndex) -> bool,
  pub bundle_graph_get_referenced_bundles:
    unsafe extern "C" fn(buf: *mut Buffer, bundle_graph: BundleGraph, bundle: BundleIndex) -> bool,
  pub fs_glob: unsafe extern "C" fn(
    buf: *mut Buffer,
    options: Options,
    pattern: *const u8,
    pattern_len: usize,
  ) -> IoStatus,
  pub asset_has_tag: unsafe extern "C" fn(asset: AssetRef, tag: *const [u8; 16]) -> bool,
  pub asset_add_tag: unsafe extern "C" fn(asset: Asset, tag: *const [u8; 16]),
  pub asset_remove_tag: unsafe extern "C" fn(asset: Asset, tag: *const [u8; 16]),
  pub bundle_graph_get_assets_with_tag:
    unsafe extern "C" fn(buf: *mut Buffer, bundle_graph: BundleGraph, tag: *const [u8; 16]) -> bool,
  pub entries_add: unsafe extern "C" fn(entries: Entries, entry: *const EntryOptions) -> bool,
  pub options_get_dist_dir: unsafe extern "C" fn(buf: *mut Buffer, options: Options),
  pub options_get_public_url: unsafe extern "C" fn(buf: *mut Buffer, options: Options),
  pub options_get_should_optimize: unsafe extern "C" fn(options: Options) -> bool,
  pub target_get_conditions: unsafe extern "C" fn(target: Target) -> ExportsConditionsFFI,
  pub target_get_custom_condition_count: unsafe extern "C" fn(target: Target) -> usize,
  pub target_get_custom_condition:
    unsafe extern "C" fn(buf: *mut Buffer, target: Target, index: usize),
  pub dep_get_custom_condition_count: unsafe extern "C" fn(dep: Dependency) -> usize,
  pub dep_get_custom_condition:
    unsafe extern "C" fn(buf: *mut Buffer, dep: Dependency, index: usize),
  pub outputs_add: unsafe extern "C" fn(
    outputs: Outputs,
    path: *const u8,
    path_len: usize,
    contents: *const u8,
    contents_len: usize,
  ) -> bool,
  pub bundle_graph_get_dependency_symbols: unsafe extern "C" fn(
    buf: *mut Buffer,
    bundle_graph: BundleGraph,
    asset: AssetIndex,
    dependency_index: usize,
  ) -> bool,
}

/// The instance passed to every plugin. Const-initialized, so it is in the
/// binary's image before the process starts and needs no synchronization.
pub static PARCEL_API: ParcelApi = ParcelApi {
  header: ParcelApiHeader {
    size: size_of::<ParcelApi>(),
    abi: PARCEL_ABI_VERSION,
    _reserved: 0,
  },
  asset_get_content: parcel_asset_get_content,
  asset_get_content_utf8: parcel_asset_get_content_utf8,
  asset_set_content: parcel_asset_set_content,
  asset_set_content_utf8: parcel_asset_set_content_utf8,
  asset_set_custom_content: parcel_asset_set_custom_content,
  asset_get_custom_content: parcel_asset_get_custom_content,
  asset_get_type: parcel_asset_get_type,
  asset_set_type: parcel_asset_set_type,
  asset_get_file_path: parcel_asset_get_file_path,
  asset_get_pipeline: parcel_asset_get_pipeline,
  asset_set_pipeline: parcel_asset_set_pipeline,
  asset_get_bundle_behavior: parcel_asset_get_bundle_behavior,
  asset_set_bundle_behavior: parcel_asset_set_bundle_behavior,
  asset_get_flags: parcel_asset_get_flags,
  asset_set_flags: parcel_asset_set_flags,
  asset_get_unique_key: parcel_asset_get_unique_key,
  asset_set_unique_key: parcel_asset_set_unique_key,
  asset_add_export_symbol: parcel_asset_add_export_symbol,
  buffer_free: parcel_buffer_free,
  buffer_alloc: parcel_buffer_alloc,
  buffer_write: parcel_buffer_write,
  buffer_write_utf8: parcel_buffer_write_utf8,
  bundle_get_type: parcel_bundle_get_type,
  bundle_get_target: parcel_bundle_get_target,
  bundle_get_bundle_behavior: parcel_bundle_get_bundle_behavior,
  bundle_get_flags: parcel_bundle_get_flags,
  bundle_get_dist_path: parcel_bundle_get_dist_path,
  bundle_get_asset_count: parcel_bundle_get_asset_count,
  bundle_get_asset: parcel_bundle_get_asset,
  bundle_get_entry_asset_count: parcel_bundle_get_entry_asset_count,
  bundle_get_entry_asset: parcel_bundle_get_entry_asset,
  bundle_get_main_entry_asset: parcel_bundle_get_main_entry_asset,
  bundle_get_name: parcel_bundle_get_name,
  bundle_get_absolute_url: parcel_bundle_get_absolute_url,
  bundle_get_relative_url: parcel_bundle_get_relative_url,
  bundle_get_relative_specifier: parcel_bundle_get_relative_specifier,
  bundle_graph_get_asset_count: parcel_bundle_graph_get_asset_count,
  bundle_graph_get_asset: parcel_bundle_graph_get_asset,
  bundle_graph_get_bundle_count: parcel_bundle_graph_get_bundle_count,
  bundle_graph_get_bundle: parcel_bundle_graph_get_bundle,
  bundle_graph_get_dependency_resolution: parcel_bundle_graph_get_dependency_resolution,
  asset_get_dependency_count: parcel_asset_get_dependency_count,
  asset_get_dependency: parcel_asset_get_dependency,
  asset_add_dependency: parcel_asset_add_dependency,
  dep_get_specifier: parcel_dep_get_specifier,
  dep_get_specifier_type: parcel_dep_get_specifier_type,
  dep_get_priority: parcel_dep_get_priority,
  dep_get_bundle_behavior: parcel_dep_get_bundle_behavior,
  dep_get_flags: parcel_dep_get_flags,
  dep_get_conditions: parcel_dep_get_conditions,
  dep_get_import_type: parcel_dep_get_import_type,
  dep_get_source_path: parcel_dep_get_source_path,
  dep_get_resolve_from: parcel_dep_get_resolve_from,
  dep_get_target: parcel_dep_get_target,
  options_get_project_root: parcel_options_get_project_root,
  options_get_env: parcel_options_get_env,
  options_get_mode: parcel_options_get_mode,
  options_get_hmr: parcel_options_get_hmr,
  options_get_log_level: parcel_options_get_log_level,
  asset_get_target: parcel_asset_get_target,
  target_get_environment: parcel_target_get_environment,
  target_get_output_format: parcel_target_get_output_format,
  target_get_source_type: parcel_target_get_source_type,
  target_get_env_flags: parcel_target_get_env_flags,
  target_get_public_url: parcel_target_get_public_url,
  target_get_dist_dir: parcel_target_get_dist_dir,
  target_get_engines: parcel_target_get_engines,
  asset_get_query: parcel_asset_get_query,
  diagnostics_get_count: parcel_diagnostics_get_count,
  diagnostic_get_message: parcel_diagnostic_get_message,
  diagnostic_get_severity: parcel_diagnostic_get_severity,
  diagnostic_get_origin: parcel_diagnostic_get_origin,
  diagnostic_get_hint_count: parcel_diagnostic_get_hint_count,
  diagnostic_get_hint: parcel_diagnostic_get_hint,
  options_log: parcel_options_log,
  options_log_diagnostic: parcel_options_log_diagnostic,
  bundle_get_stable_key: parcel_bundle_get_stable_key,
  bundle_get_hash_reference: parcel_bundle_get_hash_reference,
  fs_read_file: parcel_fs_read_file,
  fs_get_kind: parcel_fs_get_kind,
  fs_canonicalize: parcel_fs_canonicalize,
  asset_resolve: parcel_asset_resolve,
  asset_get_map: parcel_asset_get_map,
  diagnostic_get_documentation_url: parcel_diagnostic_get_documentation_url,
  diagnostic_get_code_frame_count: parcel_diagnostic_get_code_frame_count,
  diagnostic_get_code_frame: parcel_diagnostic_get_code_frame,
  diagnostic_get_code_highlight: parcel_diagnostic_get_code_highlight,
  diagnostics_create: parcel_diagnostics_create,
  diagnostics_push: parcel_diagnostics_push,
  diagnostics_add_code_frame: parcel_diagnostics_add_code_frame,
  diagnostics_add_code_highlight: parcel_diagnostics_add_code_highlight,
  diagnostics_add_hint: parcel_diagnostics_add_hint,
  bundle_graph_get_next_resolved_dependency: parcel_bundle_graph_get_next_resolved_dependency,
  bundle_graph_get_used_exports: parcel_bundle_graph_get_used_exports,
  bundle_graph_get_referenced_bundles: parcel_bundle_graph_get_referenced_bundles,
  fs_glob: parcel_fs_glob,
  asset_has_tag: parcel_asset_has_tag,
  asset_add_tag: parcel_asset_add_tag,
  asset_remove_tag: parcel_asset_remove_tag,
  bundle_graph_get_assets_with_tag: parcel_bundle_graph_get_assets_with_tag,
  entries_add: parcel_entries_add,
  options_get_dist_dir: parcel_options_get_dist_dir,
  options_get_public_url: parcel_options_get_public_url,
  options_get_should_optimize: parcel_options_get_should_optimize,
  target_get_conditions: parcel_target_get_conditions,
  target_get_custom_condition_count: parcel_target_get_custom_condition_count,
  target_get_custom_condition: parcel_target_get_custom_condition,
  dep_get_custom_condition_count: parcel_dep_get_custom_condition_count,
  dep_get_custom_condition: parcel_dep_get_custom_condition,
  outputs_add: parcel_outputs_add,
  bundle_graph_get_dependency_symbols: parcel_bundle_graph_get_dependency_symbols,
};

#[cfg(test)]
mod tests {
  use super::*;

  /// The publishing workflow rejects a plugin whose package.json names another
  /// ABI, using its own copy of the version, since it checks out only its
  /// scripts.
  #[test]
  fn publishing_workflow_knows_the_abi_version() {
    let workflow = include_str!("../../../.github/scripts/native-plugin/abi.mjs");
    assert!(
      workflow.contains(&format!(
        "export const PARCEL_ABI_VERSION = {PARCEL_ABI_VERSION};"
      )),
      "update PARCEL_ABI_VERSION in .github/scripts/native-plugin/abi.mjs"
    );
  }

  #[test]
  fn table_describes_itself() {
    assert_eq!(PARCEL_API.header.size, size_of::<ParcelApi>());
    assert_eq!(PARCEL_API.header.abi, PARCEL_ABI_VERSION);
  }

  /// The two header fields sit before the function pointers and never move, so a
  /// plugin built against any ABI can read them from any host's table. Reordering
  /// them would break the version check itself.
  #[test]
  fn version_fields_come_first() {
    assert_eq!(std::mem::offset_of!(ParcelApi, header), 0);
    assert_eq!(
      std::mem::offset_of!(ParcelApi, header.abi),
      size_of::<usize>(),
      "abi must stay directly after size"
    );
  }

  /// A host function missing from the table is unreachable by every plugin, and
  /// nothing else would catch it: the function still compiles, and the SDKs only
  /// wrap what the table exposes.
  #[test]
  fn every_host_function_is_in_the_table() {
    let exported: usize = [
      include_str!("asset.rs"),
      include_str!("buffer.rs"),
      include_str!("bundle.rs"),
      include_str!("bundle_graph.rs"),
      include_str!("dependency.rs"),
      include_str!("diagnostics.rs"),
      include_str!("entry.rs"),
      include_str!("fs.rs"),
      include_str!("options.rs"),
      include_str!("target.rs"),
    ]
    .iter()
    .map(|source| source.matches("pub extern \"C\" fn parcel_").count())
    .sum();

    // Counted from the layout rather than the source: every field after the
    // header is one function pointer, and this cannot be thrown off by how
    // rustfmt happens to wrap a declaration.
    let header = size_of::<usize>() + 2 * size_of::<u32>();
    let fields = (size_of::<ParcelApi>() - header) / size_of::<*const ()>();

    assert_eq!(
      fields, exported,
      "ParcelApi has {fields} functions but the crate exports {exported}; append \
       the missing ones to ParcelApi"
    );
  }
}
