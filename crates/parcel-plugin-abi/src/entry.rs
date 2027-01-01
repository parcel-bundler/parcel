//! Entry resolvers: what a plugin resolves an entry the build was given to, such as the project
//! directory to a framework's server and browser entries.

use std::{path::Path, sync::Mutex};

use parcel_core::{
  Browsers as CoreBrowsers, BufferContent, Engines as CoreEngines, Entry as CoreEntry,
  ExportsCondition as CoreExportsCondition, IncludeNodeModules, OutputFile, ParcelOptions, PathId,
  SourceUrl, TargetOptions as CoreTargetOptions, Version as CoreVersion,
};

use crate::{
  CustomCondition, Engines, Entries, Environment, EnvironmentFFI, ExportsConditionsFFI,
  OutputFormat, Outputs, SourceType,
  extensible::{read_extensible, unknown_fields_are_zero},
  plugin_bytes, plugin_str, read_conditions,
};

pub type OutputFormatFFI = u8;
pub type SourceTypeFFI = u8;

/// Which of a `TargetOptions`' optional fields are set. The others are filled in as for any entry.
#[repr(u8)]
#[derive(Debug, Clone, Copy, Hash)]
pub enum TargetOptionFlags {
  PARCEL_TARGET_HAS_OUTPUT_FORMAT = 1 << 0,
  PARCEL_TARGET_HAS_SOURCE_TYPE = 1 << 1,
  PARCEL_TARGET_HAS_SHOULD_OPTIMIZE = 1 << 2,
  PARCEL_TARGET_HAS_INCLUDE_NODE_MODULES = 1 << 3,
  /// `defines` is set, even when it's empty.
  PARCEL_TARGET_HAS_DEFINES = 1 << 4,
  /// `conditions` is set, even when it's empty.
  PARCEL_TARGET_HAS_CONDITIONS = 1 << 5,
}

pub type TargetOptionFlagsFFI = u8;

const KNOWN_TARGET_FLAGS: u8 = TargetOptionFlags::PARCEL_TARGET_HAS_OUTPUT_FORMAT as u8
  | TargetOptionFlags::PARCEL_TARGET_HAS_SOURCE_TYPE as u8
  | TargetOptionFlags::PARCEL_TARGET_HAS_SHOULD_OPTIMIZE as u8
  | TargetOptionFlags::PARCEL_TARGET_HAS_INCLUDE_NODE_MODULES as u8
  | TargetOptionFlags::PARCEL_TARGET_HAS_DEFINES as u8
  | TargetOptionFlags::PARCEL_TARGET_HAS_CONDITIONS as u8;

/// A name and its expression, in `TargetOptions`' `defines`. Neither is NUL-terminated.
#[repr(C)]
pub struct TargetDefine {
  pub name: *const u8,
  pub name_len: usize,
  pub value: *const u8,
  pub value_len: usize,
}

/// The target of an entry an entry resolver adds. Whatever it leaves unset is filled in as for any
/// entry: the output format from the entry's extension and its package.json `type`, the engines
/// from the package.json, and the dist dir, public URL and optimization from the build's options.
///
/// Initialize it as `TargetOptions target = {.size = sizeof(TargetOptions)};`, which zeroes the
/// rest: a browser target with every default.
#[repr(C)]
pub struct TargetOptions {
  /// `sizeof(TargetOptions)`. Always the first member.
  pub size: usize,
  /// `PARCEL_ENV_*`
  pub environment: EnvironmentFFI,
  /// `PARCEL_TARGET_HAS_*` bits: which of `output_format`, `source_type`, `should_optimize` and
  /// `include_node_modules` are set.
  pub flags: TargetOptionFlagsFFI,
  /// `PARCEL_OUTPUT_FORMAT_*`
  pub output_format: OutputFormatFFI,
  /// `PARCEL_SOURCE_TYPE_*`
  pub source_type: SourceTypeFFI,
  pub should_optimize: bool,
  /// Whether to bundle packages from node_modules, rather than leave them to be imported at
  /// runtime.
  pub include_node_modules: bool,
  pub is_library: bool,
  /// The minimum engine versions, or NULL for those of the nearest package.json. Point it at an
  /// `Engines` whose versions are all zero for none.
  pub engines: *const Engines,
  /// The absolute path of the output directory, or NULL for the build's.
  pub dist_dir: *const u8,
  pub dist_dir_len: usize,
  /// The URL the output is served from, or NULL for the build's.
  pub public_url: *const u8,
  pub public_url_len: usize,
  /// The targets of other environments the entry's code switches to, e.g. the browser target of a
  /// server entry's client components: an array of `environments_len` of them, each initialized as
  /// this one is, or NULL. What they leave unset is that of the target derived from this one, not
  /// filled in as for an entry. Their own `environments` must be NULL and `is_library` false, and
  /// they can't configure this target's environment, or another one twice.
  pub environments: *const TargetOptions,
  pub environments_len: usize,
  /// Global names and member paths (`__DEV__`, `process.env.API_URL`, `import.meta.env.API_URL`)
  /// the target's code has replaced by JavaScript expressions, given as source code (`true`,
  /// `"1.2.3"` with its quotes), when `PARCEL_TARGET_HAS_DEFINES` is set:
  /// an array of `defines_len`. Otherwise, none, or for the target of another environment, the
  /// entry's. Check `PARCEL_HAS_FIELD(target, defines_len)` before setting it.
  pub defines: *const TargetDefine,
  pub defines_len: usize,
  /// `PARCEL_EXPORTS_CONDITION_*` bits, and `custom_conditions`, an array of
  /// `custom_conditions_len` for those without a flag: conditions to resolve packages' `exports`
  /// with, besides the environment's (e.g. `react-server`), when
  /// `PARCEL_TARGET_HAS_CONDITIONS` is set. Otherwise, none, or for the target of another
  /// environment of the same kind (server or browser), the entry's. Check
  /// `PARCEL_HAS_FIELD(target, custom_conditions_len)` before setting them.
  pub conditions: ExportsConditionsFFI,
  pub custom_conditions: *const CustomCondition,
  pub custom_conditions_len: usize,
  /// Whether servers run the target's code too, e.g. to render components to HTML. Only for a
  /// `PARCEL_ENV_BROWSER` target. Check `PARCEL_HAS_FIELD(target, is_isomorphic)` before setting
  /// it.
  pub is_isomorphic: bool,
}

impl_extensible!(
  TargetOptions,
  min_size = std::mem::offset_of!(TargetOptions, public_url_len) + size_of::<usize>()
);

/// An entry passed to `parcel_entries_add()`.
///
/// Initialize it as `EntryOptions entry = {.size = sizeof(EntryOptions)};`, and zero any padding
/// if you fill it in some other way: Parcel rejects an entry that sets a field it doesn't know.
#[repr(C)]
pub struct EntryOptions {
  /// `sizeof(EntryOptions)`. Always the first member.
  pub size: usize,
  /// The absolute path of the entry's file. Required.
  pub file_path: *const u8,
  pub file_path_len: usize,
  /// The entry's contents, for an entry the plugin generates, e.g. a framework's default when the
  /// project doesn't have its own. `file_path` then only names it: its type comes from the
  /// extension, and imports in it resolve from its directory, but the file need not exist. NULL
  /// reads the file.
  pub code: *const u8,
  pub code_len: usize,
  /// The absolute path to write the entry's bundle to, in place of a name a namer chooses, or NULL.
  pub dist_entry: *const u8,
  pub dist_entry_len: usize,
  /// The entry's target, or NULL for a browser target with every default.
  pub target: *const TargetOptions,
}

impl_extensible!(
  EntryOptions,
  min_size = std::mem::offset_of!(EntryOptions, target) + size_of::<*const TargetOptions>()
);

/// What an [`Entries`] handle points to: the entries a resolver added during the call.
/// cbindgen:ignore
pub(crate) struct EntriesContext<'a> {
  pub options: &'a ParcelOptions,
  pub entries: Mutex<Vec<CoreEntry>>,
}

impl<'a> EntriesContext<'a> {
  pub fn new(options: &'a ParcelOptions) -> Self {
    EntriesContext {
      options,
      entries: Mutex::default(),
    }
  }

  pub fn handle(&self) -> Entries {
    self as *const EntriesContext as Entries
  }
}

/// What an [`Outputs`] handle points to: the files an entry resolver generated during the call.
/// cbindgen:ignore
#[derive(Default)]
pub(crate) struct OutputsContext {
  pub outputs: Mutex<Vec<OutputFile>>,
}

impl OutputsContext {
  pub fn handle(&self) -> Outputs {
    self as *const OutputsContext as Outputs
  }
}

fn version(raw: u16) -> Option<CoreVersion> {
  let major = std::num::NonZero::new(raw >> 8)?;
  Some(CoreVersion::new(major, raw & 0xff))
}

impl From<&Engines> for CoreEngines {
  fn from(engines: &Engines) -> Self {
    CoreEngines {
      browsers: CoreBrowsers {
        android: version(engines.android),
        chrome: version(engines.chrome),
        edge: version(engines.edge),
        firefox: version(engines.firefox),
        ie: version(engines.ie),
        ios_saf: version(engines.ios_saf),
        opera: version(engines.opera),
        safari: version(engines.safari),
        samsung: version(engines.samsung),
      },
      electron: version(engines.electron),
      node: version(engines.node),
      parcel: version(engines.parcel),
    }
  }
}

/// An absolute path a plugin passed, or `None` when it isn't one.
unsafe fn absolute_path(data: *const u8, len: usize) -> Option<PathId> {
  let path = Path::new(unsafe { plugin_str(data, len) }?);
  path.is_absolute().then(|| PathId::new(path))
}

impl TargetOptions {
  /// The target options a plugin passed, or `None` when they can't be honored, as for
  /// `DependencyOptions`.
  ///
  /// # Safety
  ///
  /// `raw` must be non-null and point to `(*raw).size` readable bytes, and its pointers to as many
  /// bytes as their lengths.
  unsafe fn read(raw: *const TargetOptions) -> Option<CoreTargetOptions> {
    let options = unsafe { Self::read_one(raw) }?;
    let environments = if options.environments.is_null() {
      Vec::new()
    } else {
      // A plugin built against another version of Parcel has another `sizeof(TargetOptions)`, so
      // the array's elements are as far apart as their own `size` says.
      let stride = unsafe { options.environments.cast::<usize>().read() };
      (0..options.environments_len)
        .map(|i| {
          let other =
            unsafe { options.environments.cast::<u8>().add(i * stride) }.cast::<TargetOptions>();
          if unsafe { other.cast::<usize>().read() } != stride {
            return None;
          }
          let other_options = unsafe { Self::read_one(other) }?;
          // Not nested further: the entry's target configures every environment.
          if !other_options.environments.is_null() {
            return None;
          }
          unsafe { Self::convert(&other_options, Vec::new()) }
        })
        .collect::<Option<_>>()?
    };
    unsafe { Self::convert(&options, environments) }
  }

  /// The struct at `raw`, when it only uses fields and flags Parcel knows.
  ///
  /// # Safety
  ///
  /// As for [`TargetOptions::read`].
  unsafe fn read_one(raw: *const TargetOptions) -> Option<TargetOptions> {
    let (options, size) = unsafe { read_extensible(raw) }?;
    if !unsafe { unknown_fields_are_zero(raw, size) } || options.flags & !KNOWN_TARGET_FLAGS != 0 {
      return None;
    }
    Some(options)
  }

  /// # Safety
  ///
  /// `options`' pointers must point to as many bytes as their lengths.
  unsafe fn convert(
    options: &TargetOptions,
    environments: Vec<CoreTargetOptions>,
  ) -> Option<CoreTargetOptions> {
    let has = |flag: TargetOptionFlags| options.flags & flag as u8 != 0;
    let engines = if options.engines.is_null() {
      None
    } else {
      let (engines, size) = unsafe { read_extensible(options.engines) }?;
      if !unsafe { unknown_fields_are_zero(options.engines, size) } {
        return None;
      }
      Some(CoreEngines::from(&engines))
    };
    let environment = Environment::try_from(options.environment).ok()?;
    let mut conditions = match has(TargetOptionFlags::PARCEL_TARGET_HAS_CONDITIONS) {
      true => Some(unsafe {
        read_conditions(
          options.conditions,
          options.custom_conditions,
          options.custom_conditions_len,
        )
      }?),
      false => None,
    };
    if environment == Environment::PARCEL_ENV_REACT_SERVER {
      conditions.get_or_insert_default().flags |= CoreExportsCondition::REACT_SERVER;
    }
    Some(CoreTargetOptions {
      environment: environment.into(),
      output_format: match has(TargetOptionFlags::PARCEL_TARGET_HAS_OUTPUT_FORMAT) {
        true => Some(OutputFormat::try_from(options.output_format).ok()?.into()),
        false => None,
      },
      source_type: match has(TargetOptionFlags::PARCEL_TARGET_HAS_SOURCE_TYPE) {
        true => Some(SourceType::try_from(options.source_type).ok()?.into()),
        false => None,
      },
      engines,
      dist_dir: match options.dist_dir.is_null() {
        true => None,
        false => Some(unsafe { absolute_path(options.dist_dir, options.dist_dir_len) }?),
      },
      public_url: match options.public_url.is_null() {
        true => None,
        false => Some(unsafe { plugin_str(options.public_url, options.public_url_len) }?.into()),
      },
      include_node_modules: has(TargetOptionFlags::PARCEL_TARGET_HAS_INCLUDE_NODE_MODULES)
        .then_some(IncludeNodeModules::Bool(options.include_node_modules)),
      should_optimize: has(TargetOptionFlags::PARCEL_TARGET_HAS_SHOULD_OPTIMIZE)
        .then_some(options.should_optimize),
      is_library: options.is_library,
      defines: match has(TargetOptionFlags::PARCEL_TARGET_HAS_DEFINES) {
        true => Some(unsafe { read_defines(options.defines, options.defines_len) }?),
        false => None,
      },
      conditions,
      is_isomorphic: options.is_isomorphic,
      environments,
    })
  }
}

/// The `len` names and expressions at `defines`, which may be NULL when `len` is 0.
///
/// # Safety
///
/// `defines` must point to `len` of them, whose pointers point to as many bytes as their lengths.
unsafe fn read_defines(
  defines: *const TargetDefine,
  len: usize,
) -> Option<std::collections::HashMap<String, String>> {
  if len == 0 {
    return Some(Default::default());
  }
  if defines.is_null() {
    return None;
  }
  unsafe { std::slice::from_raw_parts(defines, len) }
    .iter()
    .map(|define| {
      let name = unsafe { plugin_str(define.name, define.name_len) }?;
      let value = unsafe { plugin_str(define.value, define.value_len) }?;
      Some((name.to_string(), value.to_string()))
    })
    .collect()
}

impl EntryOptions {
  /// The entry a plugin described, or `None` when it can't be honored: no file path, or one that
  /// isn't absolute, or target options that can't be (see [`TargetOptions::read`]).
  ///
  /// # Safety
  ///
  /// As for [`TargetOptions::read`].
  unsafe fn read(raw: *const EntryOptions, options: &ParcelOptions) -> Option<CoreEntry> {
    let (entry, size) = unsafe { read_extensible(raw) }?;
    if !unsafe { unknown_fields_are_zero(raw, size) } || entry.file_path.is_null() {
      return None;
    }
    let path = unsafe { absolute_path(entry.file_path, entry.file_path_len) }?;
    let target = match entry.target.is_null() {
      true => CoreTargetOptions::default(),
      false => unsafe { TargetOptions::read(entry.target) }?,
    };
    let target = parcel_core::resolve_target(path, target, options).ok()?;
    let mut resolved = CoreEntry::file(SourceUrl::from_path(&path), target.into());
    if !entry.dist_entry.is_null() {
      resolved.dist_entry = Some(unsafe { absolute_path(entry.dist_entry, entry.dist_entry_len) }?);
    }
    if !entry.code.is_null() {
      let code = unsafe { plugin_bytes(entry.code, entry.code_len) }.to_vec();
      resolved = resolved.with_content(std::sync::Arc::new(BufferContent::new(code)));
    }
    Some(resolved)
  }
}

/// Adds an entry the path being resolved resolves to. Only available during
/// `parcel_plugin_resolve_entry()`.
///
/// Returns false, adding nothing, when Parcel cannot honor `entry`: its file path is missing or not
/// absolute, or it, or its target, uses a value or field this version of Parcel does not support.
pub extern "C" fn parcel_entries_add(entries: Entries, entry: *const EntryOptions) -> bool {
  if entries == 0 || entry.is_null() {
    return false;
  }
  let context = unsafe { &*(entries as *const EntriesContext) };
  let Some(entry) = (unsafe { EntryOptions::read(entry, context.options) }) else {
    return false;
  };
  context.entries.lock().unwrap().push(entry);
  true
}

/// Adds a file generated from the finished build, which Parcel writes to `path` (an absolute path,
/// not NUL-terminated) with `contents` copied. Only available during
/// `parcel_plugin_generate_outputs()`.
///
/// Returns false, adding nothing, when `path` is missing, not valid UTF-8 or not absolute.
pub extern "C" fn parcel_outputs_add(
  outputs: Outputs,
  path: *const u8,
  path_len: usize,
  contents: *const u8,
  contents_len: usize,
) -> bool {
  if outputs == 0 || path.is_null() {
    return false;
  }
  let context = unsafe { &*(outputs as *const OutputsContext) };
  let Some(path) = (unsafe { absolute_path(path, path_len) }) else {
    return false;
  };
  let contents = unsafe { plugin_bytes(contents, contents_len) }.to_vec();
  context
    .outputs
    .lock()
    .unwrap()
    .push(OutputFile { path, contents });
  true
}
