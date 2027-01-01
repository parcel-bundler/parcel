//! Read-only target and environment accessors.

use std::sync::Arc;

use parcel_core::{
  Asset as CoreAsset, Engines as CoreEngines, Environment as CoreEnvironment,
  EnvironmentFlags as CoreEnvironmentFlags, OutputFormat as CoreOutputFormat,
  SourceType as CoreSourceType, Version as CoreVersion,
};

use crate::{
  AssetRef, Buffer, ExportsConditionsFFI, Options, Target,
  extensible::{Extensible, write_extensible},
  write_buffer,
};

// Environment (target, read-only)
#[repr(u8)]
#[derive(Debug, Copy, Clone, Hash, PartialEq, Eq)]
pub enum Environment {
  PARCEL_ENV_BROWSER = 0,
  PARCEL_ENV_WEB_WORKER = 1,
  PARCEL_ENV_SERVICE_WORKER = 2,
  PARCEL_ENV_WORKLET = 3,
  PARCEL_ENV_NODE = 4,
  PARCEL_ENV_ELECTRON_MAIN = 5,
  PARCEL_ENV_ELECTRON_RENDERER = 6,
  /// Deprecated and reserved: Parcel never returns it. Use `PARCEL_ENV_BROWSER`, which it's read
  /// as.
  PARCEL_ENV_REACT_CLIENT = 7,
  /// Deprecated and reserved: Parcel never returns it. Use the server's runtime, e.g.
  /// `PARCEL_ENV_NODE`, which it's read as, with `PARCEL_EXPORTS_CONDITION_REACT_SERVER`.
  PARCEL_ENV_REACT_SERVER = 8,
  /// Bun.
  PARCEL_ENV_BUN = 9,
  /// Deno.
  PARCEL_ENV_DENO = 10,
  /// Cloudflare Workers.
  PARCEL_ENV_WORKERD = 11,
}

pub type EnvironmentFFI = u8;

impl From<CoreEnvironment> for Environment {
  fn from(value: CoreEnvironment) -> Self {
    match value {
      CoreEnvironment::Browser => Environment::PARCEL_ENV_BROWSER,
      CoreEnvironment::WebWorker => Environment::PARCEL_ENV_WEB_WORKER,
      CoreEnvironment::ServiceWorker => Environment::PARCEL_ENV_SERVICE_WORKER,
      CoreEnvironment::Worklet => Environment::PARCEL_ENV_WORKLET,
      CoreEnvironment::Node => Environment::PARCEL_ENV_NODE,
      CoreEnvironment::ElectronMain => Environment::PARCEL_ENV_ELECTRON_MAIN,
      CoreEnvironment::ElectronRenderer => Environment::PARCEL_ENV_ELECTRON_RENDERER,
      CoreEnvironment::Bun => Environment::PARCEL_ENV_BUN,
      CoreEnvironment::Deno => Environment::PARCEL_ENV_DENO,
      CoreEnvironment::Workerd => Environment::PARCEL_ENV_WORKERD,
    }
  }
}

/// `PARCEL_ENV_REACT_SERVER` also implies the `react-server` condition, which callers add.
impl From<Environment> for CoreEnvironment {
  fn from(value: Environment) -> Self {
    match value {
      Environment::PARCEL_ENV_BROWSER | Environment::PARCEL_ENV_REACT_CLIENT => {
        CoreEnvironment::Browser
      }
      Environment::PARCEL_ENV_WEB_WORKER => CoreEnvironment::WebWorker,
      Environment::PARCEL_ENV_SERVICE_WORKER => CoreEnvironment::ServiceWorker,
      Environment::PARCEL_ENV_WORKLET => CoreEnvironment::Worklet,
      Environment::PARCEL_ENV_NODE | Environment::PARCEL_ENV_REACT_SERVER => CoreEnvironment::Node,
      Environment::PARCEL_ENV_ELECTRON_MAIN => CoreEnvironment::ElectronMain,
      Environment::PARCEL_ENV_ELECTRON_RENDERER => CoreEnvironment::ElectronRenderer,
      Environment::PARCEL_ENV_BUN => CoreEnvironment::Bun,
      Environment::PARCEL_ENV_DENO => CoreEnvironment::Deno,
      Environment::PARCEL_ENV_WORKERD => CoreEnvironment::Workerd,
    }
  }
}

impl_raw_enum!(Environment {
  PARCEL_ENV_BROWSER,
  PARCEL_ENV_WEB_WORKER,
  PARCEL_ENV_SERVICE_WORKER,
  PARCEL_ENV_WORKLET,
  PARCEL_ENV_NODE,
  PARCEL_ENV_ELECTRON_MAIN,
  PARCEL_ENV_ELECTRON_RENDERER,
  PARCEL_ENV_REACT_CLIENT,
  PARCEL_ENV_REACT_SERVER,
  PARCEL_ENV_BUN,
  PARCEL_ENV_DENO,
  PARCEL_ENV_WORKERD,
});

// OutputFormat (target, read-only)
#[repr(u8)]
#[derive(Debug, Copy, Clone, Hash, PartialEq, Eq)]
pub enum OutputFormat {
  PARCEL_OUTPUT_FORMAT_GLOBAL = 0,
  PARCEL_OUTPUT_FORMAT_COMMONJS = 1,
  PARCEL_OUTPUT_FORMAT_ESMODULE = 2,
}

impl_enum_conversion! {
  CoreOutputFormat => OutputFormat {
    CoreOutputFormat::Global => OutputFormat::PARCEL_OUTPUT_FORMAT_GLOBAL,
    CoreOutputFormat::Commonjs => OutputFormat::PARCEL_OUTPUT_FORMAT_COMMONJS,
    CoreOutputFormat::Esmodule => OutputFormat::PARCEL_OUTPUT_FORMAT_ESMODULE,
  }
}

// SourceType (target, read-only)
#[repr(u8)]
#[derive(Debug, Copy, Clone, Hash, PartialEq, Eq)]
pub enum SourceType {
  PARCEL_SOURCE_TYPE_MODULE = 0,
  PARCEL_SOURCE_TYPE_SCRIPT = 1,
}

impl_enum_conversion! {
  CoreSourceType => SourceType {
    CoreSourceType::Module => SourceType::PARCEL_SOURCE_TYPE_MODULE,
    CoreSourceType::Script => SourceType::PARCEL_SOURCE_TYPE_SCRIPT,
  }
}

// EnvironmentFlags (target, read-only) — bitfield
#[repr(u8)]
#[derive(Debug, Clone, Copy, Hash)]
pub enum EnvironmentFlags {
  PARCEL_ENV_FLAG_IS_LIBRARY = 1 << 0,
  PARCEL_ENV_FLAG_SHOULD_OPTIMIZE = 1 << 1,
  PARCEL_ENV_FLAG_SHOULD_SCOPE_HOIST = 1 << 2,
  PARCEL_ENV_FLAG_MODULE_TYPE_EXTENSION = 1 << 3,
  /// Browser code that servers run too.
  PARCEL_ENV_FLAG_IS_ISOMORPHIC = 1 << 4,
}

pub type EnvironmentFlagsFFI = u8;

assert_flag_values! {
  core = CoreEnvironmentFlags,
  abi = EnvironmentFlags,
  repr = u8;
  flags = {
    IS_LIBRARY => PARCEL_ENV_FLAG_IS_LIBRARY,
    SHOULD_OPTIMIZE => PARCEL_ENV_FLAG_SHOULD_OPTIMIZE,
    SHOULD_SCOPE_HOIST => PARCEL_ENV_FLAG_SHOULD_SCOPE_HOIST,
    MODULE_TYPE_EXTENSION => PARCEL_ENV_FLAG_MODULE_TYPE_EXTENSION,
    ISOMORPHIC => PARCEL_ENV_FLAG_IS_ISOMORPHIC,
  }
  ignored = [];
}

// Engines (target, read-only)

/// The minimum engine versions a target supports, written by
/// `parcel_target_get_engines()`.
///
/// Each version is `major << 8 | minor`, so versions compare as integers, and
/// zero means the target does not specify that engine.
///
/// Initialize it as `Engines engines = {.size = sizeof(engines)};`.
#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct Engines {
  /// `sizeof(Engines)`, set by the caller. Always the first member.
  pub size: usize,
  pub android: u16,
  pub chrome: u16,
  pub edge: u16,
  pub firefox: u16,
  pub ie: u16,
  pub ios_saf: u16,
  pub opera: u16,
  pub safari: u16,
  pub samsung: u16,
  pub electron: u16,
  pub node: u16,
  pub parcel: u16,
}

impl Default for Engines {
  fn default() -> Self {
    Engines::from(&CoreEngines::default())
  }
}

// Parcel writes it for `parcel_target_get_engines()`, and plugins for `TargetOptions.engines`.
unsafe impl Extensible for Engines {
  const MIN_SIZE: usize = std::mem::offset_of!(Engines, parcel) + size_of::<u16>();
}

fn version(version: Option<CoreVersion>) -> u16 {
  version.map_or(0, |version| version.major() << 8 | version.minor())
}

impl From<&CoreEngines> for Engines {
  fn from(engines: &CoreEngines) -> Self {
    let browsers = &engines.browsers;
    Engines {
      size: size_of::<Self>(),
      android: version(browsers.android),
      chrome: version(browsers.chrome),
      edge: version(browsers.edge),
      firefox: version(browsers.firefox),
      ie: version(browsers.ie),
      ios_saf: version(browsers.ios_saf),
      opera: version(browsers.opera),
      safari: version(browsers.safari),
      samsung: version(browsers.samsung),
      electron: version(engines.electron),
      node: version(engines.node),
      parcel: version(engines.parcel),
    }
  }
}

// ── Target (read-only) ────────────────────────────────────────────────────────

/// Returns an opaque `Target` handle. Valid for the duration of the transform call.
pub extern "C" fn parcel_asset_get_target(asset: AssetRef) -> Target {
  if asset == 0 {
    return 0;
  }
  let asset: &CoreAsset = unsafe { &*(asset as *const CoreAsset) };
  Arc::as_ptr(&asset.target) as u64
}

/// Returns the target environment (`PARCEL_ENV_*`).
pub extern "C" fn parcel_target_get_environment(target: Target) -> Environment {
  if target == 0 {
    return Environment::PARCEL_ENV_BROWSER;
  }
  let target: &parcel_core::Target = unsafe { &*(target as *const parcel_core::Target) };
  target.environment.into()
}

/// Returns the conditions packages' `exports` are resolved with besides the environment's that
/// have a flag (`PARCEL_EXPORTS_CONDITION_*` bits).
pub extern "C" fn parcel_target_get_conditions(target: Target) -> ExportsConditionsFFI {
  if target == 0 {
    return 0;
  }
  let target: &parcel_core::Target = unsafe { &*(target as *const parcel_core::Target) };
  target.conditions.flags.bits()
}

/// Returns how many of the target's conditions have no `PARCEL_EXPORTS_CONDITION_*` flag.
pub extern "C" fn parcel_target_get_custom_condition_count(target: Target) -> usize {
  if target == 0 {
    return 0;
  }
  let target: &parcel_core::Target = unsafe { &*(target as *const parcel_core::Target) };
  target.conditions.custom().len()
}

/// Returns the name of one of the target's conditions without a flag into `*buf`, or leaves
/// `buf->data == NULL` when `index` is out of bounds. Caller must `parcel_buffer_free(buf)` when
/// `data != NULL`.
pub extern "C" fn parcel_target_get_custom_condition(
  buf: *mut Buffer,
  target: Target,
  index: usize,
) {
  if buf.is_null() || target == 0 {
    return;
  }
  let target: &parcel_core::Target = unsafe { &*(target as *const parcel_core::Target) };
  if let Some(name) = target.conditions.custom().get(index) {
    unsafe { write_buffer(buf, name.as_bytes().to_vec(), true) };
  }
}

/// Returns the output format (`PARCEL_OUTPUT_FORMAT_*`).
pub extern "C" fn parcel_target_get_output_format(target: Target) -> OutputFormat {
  if target == 0 {
    return OutputFormat::PARCEL_OUTPUT_FORMAT_GLOBAL;
  }
  let target: &parcel_core::Target = unsafe { &*(target as *const parcel_core::Target) };
  target.output_format.into()
}

/// Returns the source type (`PARCEL_SOURCE_TYPE_*`).
pub extern "C" fn parcel_target_get_source_type(target: Target) -> SourceType {
  if target == 0 {
    return SourceType::PARCEL_SOURCE_TYPE_MODULE;
  }
  let target: &parcel_core::Target = unsafe { &*(target as *const parcel_core::Target) };
  target.source_type.into()
}

/// Returns the `EnvironmentFlags` bitfield (`PARCEL_ENV_FLAG_*` bits).
pub extern "C" fn parcel_target_get_env_flags(target: Target) -> EnvironmentFlagsFFI {
  if target == 0 {
    return 0;
  }
  let target: &parcel_core::Target = unsafe { &*(target as *const parcel_core::Target) };
  target.flags.bits()
}

/// Writes the target's minimum engine versions into `*engines`, whose `size`
/// the caller sets. Every version is zero for a null target.
pub extern "C" fn parcel_target_get_engines(engines: *mut Engines, target: Target) {
  if engines.is_null() {
    return;
  }
  let value = if target == 0 {
    Engines::default()
  } else {
    let target: &parcel_core::Target = unsafe { &*(target as *const parcel_core::Target) };
    Engines::from(&target.engines)
  };
  unsafe { write_extensible(engines, value) };
}

/// Returns the public URL (e.g. `"/"`) into `*buf`. Caller must `parcel_buffer_free(buf)`.
pub extern "C" fn parcel_target_get_public_url(buf: *mut Buffer, target: Target) {
  if buf.is_null() || target == 0 {
    return;
  }
  let target: &parcel_core::Target = unsafe { &*(target as *const parcel_core::Target) };
  unsafe { write_buffer(buf, target.public_url.as_bytes().to_vec(), true) };
}

/// Returns the absolute path of the dist directory into `*buf`.
/// `options` must be the current call's handle. Caller must `parcel_buffer_free(buf)`.
pub extern "C" fn parcel_target_get_dist_dir(buf: *mut Buffer, target: Target, options: Options) {
  // Reserved: unused today, but required, so Parcel can start depending on it.
  let _ = options;
  if buf.is_null() || target == 0 {
    return;
  }
  let target: &parcel_core::Target = unsafe { &*(target as *const parcel_core::Target) };
  unsafe {
    write_buffer(
      buf,
      target
        .dist_dir
        .to_path_buf()
        .to_string_lossy()
        .into_owned()
        .into_bytes(),
      true,
    )
  };
}
