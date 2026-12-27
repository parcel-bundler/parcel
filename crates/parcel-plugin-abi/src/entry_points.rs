//! The functions a plugin exports for Parcel to call.
//!
//! Each is declared here as a function pointer type, which is what Parcel loads
//! the symbol as. plugin.h turns every `ParcelPlugin*Fn` into a prototype for the
//! function the plugin defines (`parcel_plugin_init()` and so on), so a plugin
//! whose definition drifts from these fails to compile.

use std::ffi::c_void;

use crate::{
  Asset, Bundle, BundleGraph, BundleIndex, Dependency, DiagnosticOptions, Entries,
  GenerateDependency, GeneratedModule, LinkDependency, OptimizeResult, Options, Outputs, ParcelApi,
  ReportEvent, ResolveResult,
};

/// The raw byte `parcel_plugin_init()` returns, one of `PARCEL_INIT_*`. Parcel
/// reads it as a byte because an unknown value would be undefined behavior to
/// read as the enum.
pub type InitStatusFFI = u8;

/// `parcel_plugin_init()`: the original form of `parcel_plugin_init2()`, which
/// Parcel calls instead when a plugin exports both. It receives only the entry's
/// options as JSON in `config`: no `Options`, so it cannot read files or the
/// project root, and no path to the .parcelrc that configured it. Kept so that
/// plugins built before `parcel_plugin_init2()` keep loading; new plugins should
/// define `parcel_plugin_init2()` instead.
///
/// Check `parcel_api_compatible(&api->header)` first, and return
/// `PARCEL_INIT_INCOMPATIBLE` without touching `api` if it fails. Store anything
/// the other entry points need in `*state`, which every later call for this
/// entry receives. On failure, return `PARCEL_INIT_ERROR` and fill in
/// `diagnostic`.
pub type ParcelPluginInitFn = extern "C" fn(
  api: *const ParcelApi,
  config: *const u8,
  config_len: usize,
  state: *mut *mut c_void,
  diagnostic: *mut DiagnosticOptions,
) -> InitStatusFFI;

/// The inputs to `parcel_plugin_init2()`.
///
/// Parcel allocates it and sets `size` to `sizeof(InitArgs)` as Parcel was
/// built. Fields may be appended in later versions: check one with
/// `PARCEL_HAS_FIELD()` before reading it, unless it is in the first layout
/// (through `options`), which every Parcel calling `parcel_plugin_init2()` fills
/// in. Everything it points to is valid only until `parcel_plugin_init2()`
/// returns: copy what you need into your state.
#[repr(C)]
pub struct InitArgs {
  /// `sizeof(InitArgs)` as Parcel was built. Always the first member.
  pub size: usize,
  /// The host functions. Check `parcel_api_compatible(&args->api->header)`
  /// before using it, or anything else Parcel passed.
  pub api: *const ParcelApi,
  /// The .parcelrc entry's options, as JSON. Not NUL-terminated. Empty when the
  /// entry has none.
  pub config: *const u8,
  pub config_len: usize,
  /// The absolute path of the .parcelrc file whose entry named the plugin: the
  /// file itself, not its directory. When the entry comes from a config that
  /// file `extends`, this is that config's path. Resolve relative paths in
  /// `config` against its directory. Not NUL-terminated.
  pub config_path: *const u8,
  pub config_path_len: usize,
  /// The build's options, for the duration of this call, as every other entry
  /// point receives them. Files read through it with `parcel_fs_read_file()`
  /// and friends are tracked: a change to any of them reinitializes every
  /// plugin. Never store it; `parcel_asset_resolve()` is not available.
  pub options: Options,
}

impl_extensible!(
  InitArgs,
  min_size = std::mem::offset_of!(InitArgs, options) + size_of::<Options>()
);

/// `parcel_plugin_init2()`: called once for each .parcelrc entry naming the
/// plugin, before any other entry point. It may be called concurrently, and
/// always with the same `args->api` table.
///
/// Check `parcel_api_compatible(&args->api->header)` first, and return
/// `PARCEL_INIT_INCOMPATIBLE` without touching anything else if it fails. Store
/// anything the other entry points need in `*state`, which every later call for
/// this entry receives. On failure, return `PARCEL_INIT_ERROR` and fill in
/// `diagnostic`.
pub type ParcelPluginInit2Fn = extern "C" fn(
  args: *const InitArgs,
  state: *mut *mut c_void,
  diagnostic: *mut DiagnosticOptions,
) -> InitStatusFFI;

/// `parcel_plugin_deinit()`: releases `state` once Parcel is done with the
/// entry and none of its other calls is still running. Not called when `state`
/// is NULL. Custom content the plugin created can outlive it, so content
/// callbacks must not rely on `state`.
pub type ParcelPluginDeinitFn = extern "C" fn(state: *mut c_void);

/// `parcel_plugin_transform()`: transforms `asset` in place. The only entry
/// point that receives a mutable `Asset`, valid until it returns. Fill in
/// `diagnostic` to fail.
pub type ParcelPluginTransformFn = extern "C" fn(
  asset: Asset,
  options: Options,
  state: *mut c_void,
  diagnostic: *mut DiagnosticOptions,
);

/// The arguments of `parcel_plugin_load()`. Parcel allocates it and sets `size` to
/// `sizeof(LoadArgs)` as Parcel was built. Fields may be appended in later versions: check one
/// with `PARCEL_HAS_FIELD()` before reading it, unless it is in the first layout (through
/// `options`). Everything it points to is valid only until `parcel_plugin_load()` returns.
#[repr(C)]
pub struct LoadArgs {
  /// `sizeof(LoadArgs)` as Parcel was built. Always the first member.
  pub size: usize,
  /// The asset to load, which the resolver resolved with `load` set: mutable, as in
  /// `parcel_plugin_transform()`. Its file path, query, target and tags are those it was
  /// resolved with. Set its contents (and source map) with `parcel_asset_set_content()` and
  /// friends.
  pub asset: Asset,
  /// The build's options. Files read through it with `parcel_fs_read_file()` and friends
  /// invalidate only this asset: a change to one loads and transforms it again, without
  /// resolving the dependencies on it again.
  pub options: Options,
}

impl_extensible!(
  LoadArgs,
  min_size = std::mem::offset_of!(LoadArgs, options) + size_of::<Options>()
);

/// `parcel_plugin_load()`: generates the contents of an asset this resolver resolved with
/// `ResolveResult::load` set (a virtual module), when the asset is transformed, before its
/// transformers. Called once for the asset, however many dependencies resolve to it. Fill in
/// `diagnostic` to fail; leaving the contents unset fails too.
pub type ParcelPluginLoadFn =
  extern "C" fn(args: *const LoadArgs, state: *mut c_void, diagnostic: *mut DiagnosticOptions);

/// `parcel_plugin_resolve_entry()`: resolves an entry the build was given, at `args->path`, to the
/// entries to build: add each with `parcel_entries_add()` and return true, e.g. to resolve the
/// project directory to a framework's server and browser entries, generating either when the
/// project doesn't have its own. Return false to leave the path to the next entry resolver. Fill
/// in `diagnostic` to fail, which discards the entries added.
pub type ParcelPluginResolveEntryFn = extern "C" fn(
  path: *const u8,
  path_len: usize,
  options: Options,
  entries: Entries,
  state: *mut c_void,
  diagnostic: *mut DiagnosticOptions,
) -> bool;

/// An entry `parcel_plugin_resolve_entry()` resolved, once it's built, in the array passed to
/// `parcel_plugin_generate_outputs()`.
#[repr(C)]
pub struct BuiltEntry {
  /// The path the build was given, which the plugin resolved to the entry. Not NUL-terminated.
  pub path: *const u8,
  pub path_len: usize,
  /// The index of the entry's bundle in the bundle graph.
  pub bundle: BundleIndex,
}

/// `parcel_plugin_generate_outputs()`: generates files from the finished build, e.g. a deployment
/// platform's configuration naming the server's modules and the browser's assets, by adding each
/// with `parcel_outputs_add()`. `entries` is an array of `entries_len`: every entry
/// `parcel_plugin_resolve_entry()` added, in order, for each path the build was given in turn.
/// Called once per build, after every bundle is written, so bundle names are final. Parcel writes
/// the files, skipping those whose contents didn't change, and deletes those a later build no longer
/// generates. Files read through `options` are tracked: a change to one generates the files again.
/// Fill in `diagnostic` to fail, which discards the files added.
pub type ParcelPluginGenerateOutputsFn = extern "C" fn(
  entries: *const BuiltEntry,
  entries_len: usize,
  bundle_graph: BundleGraph,
  options: Options,
  outputs: Outputs,
  state: *mut c_void,
  diagnostic: *mut DiagnosticOptions,
);

/// `parcel_plugin_resolve()`: resolves `specifier` (not NUL-terminated), as
/// imported by `dependency`. `pipeline` is the named pipeline from the
/// specifier, or NULL when it has none. Write the result into `*result`, whose
/// `size` Parcel set, or leave it as `PARCEL_RESOLUTION_NONE` to let the next
/// resolver try. Fill in `diagnostic` to fail.
pub type ParcelPluginResolveFn = extern "C" fn(
  dependency: Dependency,
  specifier: *const u8,
  specifier_len: usize,
  pipeline: *const u8,
  pipeline_len: usize,
  options: Options,
  result: *mut ResolveResult,
  state: *mut c_void,
  diagnostic: *mut DiagnosticOptions,
);

/// `parcel_plugin_name()`: writes `bundle`'s name, relative to its target's dist
/// directory, into `*name`. Leave `*name` empty to let the next namer try. Fill
/// in `diagnostic` to fail.
pub type ParcelPluginNameFn = extern "C" fn(
  bundle_graph: BundleGraph,
  bundle: Bundle,
  options: Options,
  name: *mut crate::Buffer,
  state: *mut c_void,
  diagnostic: *mut DiagnosticOptions,
);

/// `parcel_plugin_optimize()`: optimizes `bundle`'s packaged `contents`, along
/// with its JSON source map, which is NULL when it has none. Write the output
/// into `*result`, whose `size` Parcel set. Fill in `diagnostic` to fail.
pub type ParcelPluginOptimizeFn = extern "C" fn(
  bundle_graph: BundleGraph,
  bundle: Bundle,
  contents: *const u8,
  contents_len: usize,
  source_map: *const u8,
  source_map_len: usize,
  options: Options,
  result: *mut OptimizeResult,
  state: *mut c_void,
  diagnostic: *mut DiagnosticOptions,
);

/// `parcel_plugin_report()`: handles a build event. Log events can arrive from
/// any thread while a build runs, concurrently with each other. A diagnostic is
/// printed rather than failing the build.
pub type ParcelPluginReportFn = extern "C" fn(
  event: *const ReportEvent,
  options: Options,
  state: *mut c_void,
  diagnostic: *mut DiagnosticOptions,
);

/// `parcel_plugin_link()`: decides what the importer of `dependency` sees in place of the asset it
/// resolved to, once the bundle graph is complete. Write a module into `*result`, whose `size`
/// Parcel set, and set `generated`, or leave it alone to let the next linker try. For application
/// targets, called in parallel for each dependency that resolves to an asset, so return quickly
/// when the dependency isn't one the linker handles. Fill in `diagnostic` to fail.
pub type ParcelPluginLinkFn = extern "C" fn(
  bundle_graph: BundleGraph,
  dependency: *const LinkDependency,
  options: Options,
  result: *mut GeneratedModule,
  state: *mut c_void,
  diagnostic: *mut DiagnosticOptions,
);

/// `parcel_plugin_generate()`: generates the module for a dependency this resolver resolved with
/// `PARCEL_RESOLUTION_GENERATED`, once the bundle graph is complete, e.g. one listing assets a
/// framework found in it. Write it into `*result`, whose `size` Parcel set, and set `generated`; it's
/// an error to leave it alone. Library targets cannot use `PARCEL_RESOLUTION_GENERATED`.
/// Called in parallel. Fill in `diagnostic` to fail.
pub type ParcelPluginGenerateFn = extern "C" fn(
  bundle_graph: BundleGraph,
  dependency: *const GenerateDependency,
  options: Options,
  result: *mut GeneratedModule,
  state: *mut c_void,
  diagnostic: *mut DiagnosticOptions,
);

/// `parcel_plugin_link_entry()`: returns a module that runs when the bundle at `bundle` (an index
/// into the bundle graph) starts, before its entries, by writing it into `*result` and setting
/// `generated`. Called once for each application bundle. Fill in `diagnostic` to fail.
pub type ParcelPluginLinkEntryFn = extern "C" fn(
  bundle_graph: BundleGraph,
  bundle: BundleIndex,
  options: Options,
  result: *mut GeneratedModule,
  state: *mut c_void,
  diagnostic: *mut DiagnosticOptions,
);
