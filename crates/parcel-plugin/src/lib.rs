//! Rust SDK for building Parcel transformer, resolver, namer, optimizer,
//! reporter and linker plugins, including transformers that keep their own data
//! on an asset until it is packaged ([`AssetContent`]).
//!
//! Plugins are compiled as `cdylib` crates.  Implement the [`Plugin`] trait on
//! a struct that holds your parsed config, then call [`register_plugin!`] once
//! at the crate root:
//!
//! ```rust,ignore
//! use parcel_plugin::{Asset, Config, Diagnostic, Options, Plugin, register_plugin};
//!
//! struct MyPlugin;
//!
//! impl Plugin for MyPlugin {
//!     fn new(_config: &Config, _options: &Options) -> Result<Self, Diagnostic> {
//!         Ok(MyPlugin)
//!     }
//!     fn transform(&self, asset: &mut Asset, _options: &Options) -> Result<(), Diagnostic> {
//!         asset.set_content(format!("export default {:?};\n", asset.content()?));
//!         asset.set_type("js");
//!         Ok(())
//!     }
//! }
//!
//! register_plugin!(MyPlugin);
//! ```
//!
//! The macro generates every ABI symbol: `parcel_plugin_init2` (calls
//! `MyPlugin::new`), `parcel_plugin_deinit` (drops the boxed value),
//! `parcel_plugin_transform`, `parcel_plugin_resolve`, `parcel_plugin_load`,
//! `parcel_plugin_resolve_entry`, `parcel_plugin_generate_outputs`, `parcel_plugin_name`,
//! `parcel_plugin_optimize`, `parcel_plugin_report`, `parcel_plugin_link`,
//! `parcel_plugin_link_entry`, and `parcel_plugin_generate`. Override only the methods you need; the default
//! implementations return an error so misconfiguration is visible immediately,
//! except the reporter methods, which do nothing so a reporter only implements
//! the events it handles, and the linker methods, which link nothing.
//!
//! Plugins need no linker configuration. Parcel passes a table of host functions
//! to `parcel_plugin_init2`, which [`register_plugin!`] stores before calling your
//! [`Plugin::new`], so the library has no undefined symbols to resolve at load
//! time on any platform.
//!
//! `register_plugin!` checks at startup that Parcel implements the same plugin
//! ABI this SDK was built against. Parcel may be older than the SDK and lack host
//! functions added since; the SDK checks for each one when it is called, so a
//! plugin only needs a newer Parcel if it uses one, and then fails with a
//! diagnostic saying so rather than reading a field Parcel never filled in.

use std::any::{Any, TypeId};
use std::marker::PhantomData;
use std::os::raw::c_void;
use std::path::{Path, PathBuf};
use std::ptr;

mod api;
mod entries;
mod entry;
mod link;
mod tag;
// Generated from plugin.h, which declares more than the SDK uses. Variants of
// the newtype enums keep the names they had as Rust enums.
#[allow(non_upper_case_globals, dead_code)]
mod ffi;

use api::{host, host_opt};

// ── Buffer ─────────────────────────────────────────────────────────────────

use ffi::Buffer;

impl Default for Buffer {
  fn default() -> Self {
    Buffer {
      data: ptr::null_mut(),
      len: 0,
      cap: 0,
      is_utf8: false,
    }
  }
}

impl Drop for Buffer {
  fn drop(&mut self) {
    if !self.data.is_null() {
      unsafe { host!(buffer_free)(self as *mut Buffer) };
    }
  }
}

impl Buffer {
  fn to_string(&self) -> Option<String> {
    if self.data.is_null() {
      return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(self.data as *const u8, self.len) };
    if self.is_utf8 {
      Some(unsafe { String::from_utf8_unchecked(bytes.to_vec()) })
    } else {
      String::from_utf8(bytes.to_vec()).ok()
    }
  }

  fn to_bytes(&self) -> Option<Vec<u8>> {
    if self.data.is_null() {
      return None;
    }
    Some(unsafe { std::slice::from_raw_parts(self.data as *const u8, self.len) }.to_vec())
  }
}

// ── Structs that carry their size ──────────────────────────────────────────
//
// Every struct passed to or from Parcel by pointer starts with `size`, set by
// whoever allocates it, so either side can append fields without breaking the
// other. Parcel may be newer or older than this SDK:
//
// - A struct this SDK hands Parcel is zeroed in full, padding included, before
//   its fields are set. A newer field lands where an older Parcel only expects
//   zero bytes, and it rejects anything else there rather than ignore a setting
//   it does not understand.
// - A struct Parcel filled in is read up to its `size`, with any field past it
//   left zeroed.
// - A struct Parcel allocated is written field by field, never wholesale, so
//   only the fields Parcel declared are touched. Fields appended to the first
//   layout must check `size` before writing.

/// Calls `f` with a zeroed `T` whose `size` is set, built in place so its
/// padding stays zeroed. `T` must be one of the ABI structs, for which every
/// field is valid zeroed.
fn with_sized<T, R>(f: impl FnOnce(&mut T) -> R) -> R {
  let mut value = std::mem::MaybeUninit::<T>::zeroed();
  unsafe { value.as_mut_ptr().cast::<usize>().write(size_of::<T>()) };
  f(unsafe { value.assume_init_mut() })
}

/// Reads a struct Parcel filled in, up to the `size` it reported, leaving any
/// field past that zeroed. `None` when `size` is too small to be any version of
/// the struct, i.e. smaller than `min_size`.
///
/// # Safety
///
/// `raw` must be non-null and point to `(*raw).size` readable bytes, and every
/// field of `T` must be valid zeroed and for any bit pattern.
unsafe fn read_sized<T>(raw: *const T, min_size: usize) -> Option<T> {
  let size = unsafe { raw.cast::<usize>().read() };
  if size < min_size {
    return None;
  }
  let mut value = std::mem::MaybeUninit::<T>::zeroed();
  unsafe {
    ptr::copy_nonoverlapping(
      raw.cast::<u8>(),
      value.as_mut_ptr().cast::<u8>(),
      size.min(size_of::<T>()),
    );
    Some(value.assume_init())
  }
}

// ── Options ────────────────────────────────────────────────────────────────

/// The context of the current plugin call: the build's options, and what the
/// call may do, such as read files Parcel tracks. Every plugin method receives
/// one, borrowed for the call: it cannot be kept for a later one.
pub struct Options<'a> {
  raw: u64,
  lifetime: PhantomData<&'a ()>,
}

/// A `.parcelrc` entry's configuration, passed to [`Plugin::new`].
pub struct Config<'a> {
  bytes: &'a [u8],
  path: &'a Path,
}

impl<'a> Config<'a> {
  pub(crate) fn new(bytes: &'a [u8], path: &'a Path) -> Self {
    Config { bytes, path }
  }

  /// The entry's options as UTF-8 JSON. Empty when it has none.
  pub fn bytes(&self) -> &'a [u8] {
    self.bytes
  }

  /// The absolute path of the `.parcelrc` file whose entry named the plugin.
  /// When the entry comes from a config that file `extends`, this is that
  /// config's path.
  pub fn path(&self) -> &'a Path {
    self.path
  }

  /// Resolves `path`, as written in the options, against the directory of the
  /// `.parcelrc` they came from. An absolute `path` is used as is. `.` and `..`
  /// are resolved lexically, without following symlinks, and `..` at the root
  /// stays there, as the Go and Swift SDKs resolve it.
  pub fn resolve_path(&self, path: impl AsRef<Path>) -> PathBuf {
    use std::path::Component;
    let joined = self.path.parent().unwrap_or(Path::new("")).join(path);
    let mut resolved = PathBuf::new();
    for component in joined.components() {
      match component {
        Component::CurDir => {}
        Component::ParentDir => match resolved.file_name() {
          Some(_) => {
            resolved.pop();
          }
          None if resolved.has_root() => {}
          // Only a relative path can climb above where it starts.
          None => resolved.push(component),
        },
        component => resolved.push(component),
      }
    }
    resolved
  }
}

impl<'a> Options<'a> {
  pub(crate) unsafe fn from_raw(raw: u64) -> Self {
    Options {
      raw,
      lifetime: PhantomData,
    }
  }

  /// Returns the absolute project root path.
  pub fn project_root(&self) -> PathBuf {
    let mut buf = Buffer::default();
    unsafe { host!(options_get_project_root)(&mut buf, self.raw) };
    PathBuf::from(buf.to_string().unwrap_or_default())
  }

  /// Looks up `key` in the build environment map. Returns `None` if not set.
  pub fn env(&self, key: &str) -> Option<String> {
    let mut buf = Buffer::default();
    let b = key.as_bytes();
    unsafe { host!(options_get_env)(&mut buf, self.raw, b.as_ptr(), b.len()) };
    buf.to_string()
  }

  /// Returns the build mode.
  pub fn mode(&self) -> BuildMode {
    let mut buf = Buffer::default();
    unsafe { host!(options_get_mode)(&mut buf, self.raw) };
    match buf.to_string().unwrap_or_default().as_str() {
      "development" => BuildMode::Development,
      "production" => BuildMode::Production,
      mode => BuildMode::Other(mode.to_owned()),
    }
  }

  /// Returns whether hot module replacement is enabled for the build.
  pub fn hmr(&self) -> bool {
    unsafe { host!(options_get_hmr)(self.raw) }
  }

  /// The build's dist directory, which an entry's target defaults to, if it was given one.
  /// Otherwise targets default to `dist` in the project root.
  pub fn dist_dir(&self) -> Option<PathBuf> {
    let mut buf = Buffer::default();
    unsafe { host!(options_get_dist_dir)(&mut buf, self.raw) };
    buf.to_string().map(PathBuf::from)
  }

  /// The build's public URL, which an entry's target defaults to.
  pub fn public_url(&self) -> String {
    let mut buf = Buffer::default();
    unsafe { host!(options_get_public_url)(&mut buf, self.raw) };
    buf.to_string().unwrap_or_default()
  }

  /// Whether the build optimizes its output, which an entry's target defaults to.
  pub fn should_optimize(&self) -> bool {
    unsafe { host!(options_get_should_optimize)(self.raw) }
  }

  /// Returns the build's log level. Messages below it are dropped, so a plugin
  /// can skip formatting them.
  pub fn log_level(&self) -> LogLevel {
    unsafe { host!(options_get_log_level)(self.raw) }
  }

  /// Logs a message to whatever reporters the build has configured.
  ///
  /// Available from every plugin method, not just the reporter ones. Dropped
  /// when the build has no reporters, or when `level` is below its log level.
  pub fn log(&self, level: LogLevel, message: impl AsRef<str>) {
    let message = message.as_ref().as_bytes();
    unsafe { host!(options_log)(self.raw, level, message.as_ptr(), message.len()) };
  }

  /// Logs a diagnostic without failing the build — how a plugin raises a
  /// warning, as opposed to returning `Err`, which ends the build.
  ///
  /// The log level comes from the diagnostic's own severity.
  pub fn log_diagnostic(&self, diagnostic: &Diagnostic) {
    // Filled and dropped here: the host copies what it needs rather than taking
    // ownership, unlike the diagnostic a plugin method returns. Dropping the
    // `Buffer`s frees the message `write_to_raw` falls back to, if any.
    with_sized(|raw: &mut ffi::DiagnosticOptions| {
      let list = unsafe { host!(diagnostics_create)(self.raw) };
      unsafe { diagnostic.write_to_raw(raw, list) };
      unsafe { host!(options_log_diagnostic)(self.raw, raw) };
      unsafe { ptr::drop_in_place(raw) };
    })
  }

  /// Reads the file at the absolute `path`.
  ///
  /// Read files through this rather than `std::fs`: Parcel records the path, so
  /// a change to the file re-runs the transform that read it, and a file that was
  /// missing re-runs it when created. Read from [`Plugin::new`], a change
  /// initializes every plugin again. Not available while
  /// reporting, or reading or packaging custom content.
  pub fn read_file(&self, path: impl AsRef<Path>) -> std::io::Result<Vec<u8>> {
    let path = path_arg(path.as_ref())?;
    let mut buf = Buffer::default();
    let status = unsafe { host!(fs_read_file)(&mut buf, self.raw, path.as_ptr(), path.len()) };
    match status {
      IoStatus::Ok => Ok(buf.to_bytes().unwrap_or_default()),
      status => Err(io_error(status, buf)),
    }
  }

  /// Reads the file at the absolute `path` as UTF-8. See [`Options::read_file`].
  pub fn read_to_string(&self, path: impl AsRef<Path>) -> std::io::Result<String> {
    String::from_utf8(self.read_file(path)?)
      .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))
  }

  /// Returns what the absolute `path` refers to, or no flags when it does not
  /// exist. Tracked like [`Options::read_file`]: a missing path re-runs the
  /// transform when created, an existing one when deleted.
  pub fn file_kind(&self, path: impl AsRef<Path>) -> FileKind {
    // A path Parcel cannot be asked about is not one of its files.
    let Ok(path) = path_arg(path.as_ref()) else {
      return FileKind::empty();
    };
    unsafe { host!(fs_get_kind)(self.raw, path.as_ptr(), path.len()) }
  }

  /// Returns the paths matching the absolute glob `pattern`, such as
  /// `/app/routes/**/*.{js,jsx}`, sorted within each directory.
  ///
  /// Tracked for the pattern rather than each path: a new file matching it
  /// re-runs the transform or resolution that globbed, as does deleting a
  /// match. Not available while
  /// reporting, or reading or packaging custom content.
  pub fn glob(&self, pattern: impl AsRef<Path>) -> std::io::Result<Vec<PathBuf>> {
    let pattern = path_arg(pattern.as_ref())?;
    let Some(glob) = host_opt!(fs_glob) else {
      return Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "This version of Parcel does not support globbing",
      ));
    };
    let mut buf = Buffer::default();
    match unsafe { glob(&mut buf, self.raw, pattern.as_ptr(), pattern.len()) } {
      IoStatus::Ok => Ok(
        buf
          .to_string()
          .unwrap_or_default()
          .split_terminator('\0')
          .map(PathBuf::from)
          .collect(),
      ),
      status => Err(io_error(status, buf)),
    }
  }

  /// Returns the absolute `path` with every symlink resolved.
  pub fn canonicalize(&self, path: impl AsRef<Path>) -> std::io::Result<PathBuf> {
    let path = path_arg(path.as_ref())?;
    let mut buf = Buffer::default();
    let status = unsafe { host!(fs_canonicalize)(&mut buf, self.raw, path.as_ptr(), path.len()) };
    match status {
      IoStatus::Ok => Ok(PathBuf::from(buf.to_string().unwrap_or_default())),
      status => Err(io_error(status, buf)),
    }
  }
}

/// `path` as Parcel's path arguments take it: UTF-8, which every path Parcel
/// hands out is.
fn path_arg(path: &Path) -> std::io::Result<&str> {
  path.to_str().ok_or_else(|| {
    std::io::Error::new(
      std::io::ErrorKind::InvalidInput,
      format!("{} is not valid UTF-8", path.display()),
    )
  })
}

/// `path` as a resolver returns it: UTF-8 when it can be, the `bool`, and
/// otherwise, on Unix, where paths are bytes, its bytes. `None` for a path
/// Parcel cannot represent.
fn resolved_path_bytes(path: &Path) -> Option<(&[u8], bool)> {
  if let Some(path) = path.to_str() {
    return Some((path.as_bytes(), true));
  }
  #[cfg(unix)]
  {
    use std::os::unix::ffi::OsStrExt;
    Some((path.as_os_str().as_bytes(), false))
  }
  #[cfg(not(unix))]
  {
    None
  }
}

fn io_error(status: IoStatus, buf: Buffer) -> std::io::Error {
  match status {
    IoStatus::NotFound => std::io::ErrorKind::NotFound.into(),
    _ => std::io::Error::other(buf.to_string().unwrap_or_default()),
  }
}

// ── Types ──────────────────────────────────────────────────────────────────

/// How a dependency specifier is interpreted.
pub use ffi::SpecifierType;

impl Default for SpecifierType {
  fn default() -> Self {
    Self::Esm
  }
}

/// When a dependency is loaded relative to the importing asset.
pub use ffi::Priority;

impl Default for Priority {
  fn default() -> Self {
    Self::Sync
  }
}

/// What a dependency evaluates to in the code that imports it.
///
/// A file imported as `JavaScript`, the default, must have a transformer that turns it into
/// JavaScript, or it is an error. Other import types, such as `Url`, can reference any file.
pub use ffi::ImportType;

impl Default for ImportType {
  fn default() -> Self {
    Self::JavaScript
  }
}

/// Controls how the asset's output bundle is handled.
pub use ffi::BundleBehavior;

impl Default for BundleBehavior {
  fn default() -> Self {
    Self::None
  }
}

/// Target execution environment (read-only from a transformer).
pub use ffi::Environment;

/// Output module format (read-only from a transformer).
pub use ffi::OutputFormat;

/// Whether the target expects ES module or classic script source.
pub use ffi::SourceType;

/// Bitfield of target environment flags (read-only from a transformer).
pub use ffi::EnvironmentFlags;

/// Bitfield of asset state flags.
pub use ffi::AssetFlags;

/// Bitfield describing bundle state.
pub use ffi::BundleFlags;

pub use entries::{BuiltEntry, EntryOptions, OutputFile, TargetOptions};
pub use link::{
  DependencySymbol, GenerateDependency, GeneratedCode, GeneratedModule, LinkDependency,
};
pub use tag::Tag;

pub type AssetIndex = ffi::AssetIndex;
pub type BundleIndex = ffi::BundleIndex;

/// Bitfield of dependency flags.
pub use ffi::DependencyFlags;

/// What a path refers to, as returned by [`Options::file_kind`]. Empty when the
/// path does not exist.
pub use ffi::FileKind;

use ffi::IoStatus;

/// Conditions used when resolving package `exports` and `imports` fields.
pub use ffi::ExportsConditions;

/// Set operations for the bitfield newtypes, like a `bitflags` type's. Each is a
/// `u8` or `u32` newtype with one associated constant per flag, and `|` / `&`.
macro_rules! flags {
  ($($ty:ident),+ $(,)?) => {$(
    impl $ty {
      /// No flags.
      pub const fn empty() -> Self {
        Self(0)
      }

      /// Whether every flag in `other` is set.
      pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
      }

      /// Whether no flag is set.
      pub const fn is_empty(self) -> bool {
        self.0 == 0
      }

      /// Sets the flags in `other`.
      pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
      }

      /// Clears the flags in `other`.
      pub fn remove(&mut self, other: Self) {
        self.0 &= !other.0;
      }

      /// Sets the flags in `other` when `value`, and clears them otherwise.
      pub fn set(&mut self, other: Self, value: bool) {
        if value {
          self.insert(other);
        } else {
          self.remove(other);
        }
      }
    }

    impl Default for $ty {
      fn default() -> Self {
        Self::empty()
      }
    }

    impl std::ops::Not for $ty {
      type Output = Self;

      fn not(self) -> Self {
        Self(!self.0)
      }
    }
  )+};
}

flags!(
  EnvironmentFlags,
  AssetFlags,
  BundleFlags,
  DependencyFlags,
  FileKind,
  ExportsConditions,
);

/// Package `exports` (and `imports`) conditions: flags for those Parcel knows, and names for the
/// rest, e.g. a framework's.
///
/// ```rust,ignore
/// let conditions = Conditions::from(ExportsConditions::STYLE).custom("my-framework");
/// ```
#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct Conditions {
  pub flags: ExportsConditions,
  /// Conditions without a flag. Parcel reads a name that has one (e.g. `node`) as its flag.
  pub custom: Vec<String>,
}

impl Conditions {
  /// Adds the condition `name`, which has no flag.
  pub fn custom(mut self, name: impl Into<String>) -> Self {
    self.custom.push(name.into());
    self
  }

  pub fn is_empty(&self) -> bool {
    self.flags.is_empty() && self.custom.is_empty()
  }

  /// Whether every one of `flags` is set.
  pub fn contains(&self, flags: ExportsConditions) -> bool {
    self.flags.contains(flags)
  }

  /// The custom conditions as Parcel reads them: they borrow from `self`.
  fn raw_custom(&self) -> Vec<ffi::CustomCondition> {
    self
      .custom
      .iter()
      .map(|name| ffi::CustomCondition {
        name: name.as_ptr(),
        name_len: name.len(),
      })
      .collect()
  }

  /// The custom conditions Parcel reports through a count and an indexed getter, if it has them.
  fn read_custom(
    count: Option<unsafe extern "C" fn(u64) -> usize>,
    get: Option<unsafe extern "C" fn(*mut Buffer, u64, usize)>,
    raw: u64,
  ) -> Vec<String> {
    let (Some(count), Some(get)) = (count, get) else {
      return Vec::new();
    };
    (0..unsafe { count(raw) })
      .filter_map(|index| {
        let mut buf = Buffer::default();
        unsafe { get(&mut buf, raw, index) };
        buf.to_string()
      })
      .collect()
  }
}

impl From<ExportsConditions> for Conditions {
  fn from(flags: ExportsConditions) -> Self {
    Conditions {
      flags,
      custom: Vec::new(),
    }
  }
}

/// A dependency to be added to an asset from a transformer.
///
/// Non-exhaustive, so Parcel can add options: build one with [`new`](Self::new)
/// and the builder methods, or set its public fields.
#[derive(Default, Debug)]
#[non_exhaustive]
pub struct DependencyOptions {
  /// Module specifier (e.g. `"./foo.js"` or `"react"`).
  pub specifier: String,
  pub specifier_type: SpecifierType,
  pub priority: Priority,
  pub bundle_behavior: BundleBehavior,
  pub flags: DependencyFlags,
  /// Conditions to resolve package `exports` with, besides the target's.
  pub conditions: Conditions,
  pub import_type: ImportType,
  /// The environment the dependency is resolved and built in. Defaults to the asset's.
  pub environment: Option<Environment>,
}

impl DependencyOptions {
  /// Creates an ESM sync dependency with default flags.
  pub fn new(specifier: impl Into<String>) -> Self {
    DependencyOptions {
      specifier: specifier.into(),
      ..Default::default()
    }
  }

  /// How the specifier is interpreted.
  pub fn specifier_type(mut self, specifier_type: SpecifierType) -> Self {
    self.specifier_type = specifier_type;
    self
  }

  /// When the dependency is loaded relative to the importing asset.
  pub fn priority(mut self, priority: Priority) -> Self {
    self.priority = priority;
    self
  }

  /// How the dependency's bundle is output.
  pub fn bundle_behavior(mut self, bundle_behavior: BundleBehavior) -> Self {
    self.bundle_behavior = bundle_behavior;
    self
  }

  /// Sets `flags`, in addition to any already set.
  pub fn flags(mut self, flags: DependencyFlags) -> Self {
    self.flags.insert(flags);
    self
  }

  /// Sets `conditions` for resolving package `exports`, in addition to any
  /// already set.
  pub fn conditions(mut self, conditions: ExportsConditions) -> Self {
    self.conditions.flags.insert(conditions);
    self
  }

  /// Resolves package `exports` with the condition `name`, which has no flag, too.
  pub fn custom_condition(mut self, name: impl Into<String>) -> Self {
    self.conditions.custom.push(name.into());
    self
  }

  /// What the dependency evaluates to in the code that imports it.
  pub fn import_type(mut self, import_type: ImportType) -> Self {
    self.import_type = import_type;
    self
  }

  /// The environment the dependency is resolved and built in, rather than the asset's, as with
  /// the `with {env: '...'}` import attribute. With [`ImportType::None`], this includes code in
  /// another environment's build without the asset loading it, e.g. a browser module's server
  /// functions.
  pub fn environment(mut self, environment: Environment) -> Self {
    self.environment = Some(environment);
    self
  }

  fn with_raw<R>(&self, f: impl FnOnce(*const ffi::DependencyOptions) -> R) -> R {
    let specifier = self.specifier.as_bytes();
    let custom_conditions = self.conditions.raw_custom();
    with_sized(|raw: &mut ffi::DependencyOptions| {
      raw.specifier = specifier.as_ptr();
      raw.specifier_len = specifier.len();
      raw.specifier_type = self.specifier_type;
      raw.priority = self.priority;
      raw.bundle_behavior = self.bundle_behavior;
      raw.flags = self.flags;
      raw.conditions = self.conditions.flags;
      if !custom_conditions.is_empty() {
        raw.custom_conditions = custom_conditions.as_ptr();
        raw.custom_conditions_len = custom_conditions.len();
      }
      raw.import_type = self.import_type;
      if let Some(environment) = self.environment {
        raw.has_environment = true;
        raw.environment = environment.0;
      }
      f(raw)
    })
  }
}

// ── Diagnostic ─────────────────────────────────────────────────────────────

/// How a diagnostic is treated by Parcel.
pub use ffi::DiagnosticSeverity;

impl Default for DiagnosticSeverity {
  fn default() -> Self {
    Self::Error
  }
}

/// A structured error or warning returned by a plugin.
///
/// Implements [`std::error::Error`] so it can be used with `?` and `Box<dyn Error>`.
/// Also implements `From<String>` and `From<&str>` for quick error creation.
///
/// Use the builder methods to attach optional context:
/// ```rust,ignore
/// return Err(Diagnostic::new("bad input")
///     .with_code_frame(CodeFrame::file(asset.file_path()).with_highlight(CodeHighlight::at(10, 5)))
///     .with_hint("check the syntax"));
/// ```
///
/// Non-exhaustive, so Parcel can add fields: build one with [`new`](Self::new)
/// or [`warning`](Self::warning) and the builder methods, or set its public
/// fields.
#[derive(Default, Debug)]
#[non_exhaustive]
pub struct Diagnostic {
  pub message: String,
  pub severity: DiagnosticSeverity,
  /// Excerpts of the code the diagnostic is about.
  pub code_frames: Vec<CodeFrame>,
  /// Suggestions for fixing the problem.
  pub hints: Vec<String>,
  /// A URL to documentation about the diagnostic (optional).
  pub documentation_url: Option<String>,
  /// Diagnostics Parcel reported during this call, such as why a read failed,
  /// which this diagnostic stands for. Returned from a plugin method, it fails
  /// with exactly those, and none of its other fields are reported.
  pub parcel_diagnostics: Option<ParcelDiagnostics>,
}

/// Diagnostics Parcel reported to the plugin during the current call, such as
/// why [`Asset::content`] failed. Opaque: a [`Diagnostic`] carrying them reports
/// them exactly as Parcel produced them. Parcel ignores them in any later call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParcelDiagnostics(ffi::Diagnostics);

impl Diagnostic {
  /// An error saying `message`. Returning it from a plugin method fails the call.
  pub fn new(message: impl Into<String>) -> Self {
    Diagnostic {
      message: message.into(),
      ..Default::default()
    }
  }

  /// A warning saying `message`. Returning it from a plugin method still fails
  /// the call, with this severity; to warn without failing, pass it to
  /// [`Options::log_diagnostic`] instead.
  pub fn warning(message: impl Into<String>) -> Self {
    Diagnostic {
      message: message.into(),
      severity: DiagnosticSeverity::Warning,
      ..Default::default()
    }
  }

  /// Attaches a hint string. Call it again to attach more.
  pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
    self.hints.push(hint.into());
    self
  }

  /// Attaches a code frame. Call it again to attach more:
  ///
  /// ```rust,ignore
  /// Diagnostic::new("`a` is declared twice")
  ///     .with_code_frame(CodeFrame::file(a_path).with_highlight(CodeHighlight::at(3, 5)))
  ///     .with_code_frame(
  ///         CodeFrame::file(b_path)
  ///             .with_highlight(CodeHighlight::at(1, 5).to(1, 5).with_message("first here")),
  ///     );
  /// ```
  pub fn with_code_frame(mut self, frame: CodeFrame) -> Self {
    self.code_frames.push(frame);
    self
  }

  /// Attaches a URL to documentation about the diagnostic.
  pub fn with_documentation_url(mut self, url: impl Into<String>) -> Self {
    self.documentation_url = Some(url.into());
    self
  }

  /// Stands for the diagnostics Parcel reported in `diagnostics`, or for a
  /// diagnostic saying `fallback` when Parcel had nothing to report. Its message
  /// is the first diagnostic's.
  fn from_parcel(diagnostics: ffi::Diagnostics, fallback: &str) -> Self {
    if diagnostics == 0 {
      return Diagnostic::new(fallback);
    }
    let mut buf = Buffer::default();
    unsafe { host!(diagnostic_get_message)(&mut buf, diagnostics, 0) };
    Diagnostic {
      parcel_diagnostics: Some(ParcelDiagnostics(diagnostics)),
      ..Diagnostic::new(buf.to_string().unwrap_or_else(|| fallback.to_owned()))
    }
  }

  /// Writes this diagnostic into a [`ffi::DiagnosticOptions`]: builds it in
  /// `list`, the out-param's own or a new one to log through, and sets
  /// `raw.diagnostics` to it. Parcel only borrows what the list's builders are
  /// passed, so nothing is allocated.
  ///
  /// Should the list reject it, which no Parcel providing `init2` does for a
  /// diagnostic this builds, the struct's own `message` is set instead, so a
  /// failure is never mistaken for success.
  ///
  /// # Safety
  ///
  /// `raw` must be NULL or a diagnostic Parcel allocated, or one from `with_sized`.
  pub(crate) unsafe fn write_to_raw(
    &self,
    raw: *mut ffi::DiagnosticOptions,
    list: ffi::Diagnostics,
  ) {
    if raw.is_null() {
      return;
    }
    if let Some(ParcelDiagnostics(diagnostics)) = self.parcel_diagnostics {
      unsafe { (*raw).diagnostics = diagnostics };
      return;
    }
    if self.build_in_list(list) {
      unsafe { (*raw).diagnostics = list };
    } else {
      unsafe {
        (*raw).message = alloc(self.message());
        (*raw).severity = self.severity;
      }
    }
  }

  /// The message to report: Parcel reads an empty one as no diagnostic at all,
  /// which would turn a failure into a success.
  fn message(&self) -> &str {
    if self.message.is_empty() {
      "unknown error"
    } else {
      &self.message
    }
  }

  /// Builds this diagnostic in `list`. Returns false, having added nothing,
  /// when Parcel rejects it.
  fn build_in_list(&self, list: ffi::Diagnostics) -> bool {
    let push = host!(diagnostics_push);
    let add_code_frame = host!(diagnostics_add_code_frame);
    let add_code_highlight = host!(diagnostics_add_code_highlight);
    let add_hint = host!(diagnostics_add_hint);

    // Parcel copies what it keeps before each call returns, so every string is
    // passed by reference to this diagnostic's own.
    let pushed = with_sized(|diagnostic: &mut ffi::DiagnosticEntryOptions| {
      diagnostic.severity = self.severity;
      (diagnostic.message, diagnostic.message_len) = str_parts(Some(self.message()));
      (
        diagnostic.documentation_url,
        diagnostic.documentation_url_len,
      ) = str_parts(self.documentation_url.as_deref());
      unsafe { push(list, diagnostic) }
    });
    if !pushed {
      return false;
    }

    for frame in &self.code_frames {
      with_sized(|options: &mut ffi::CodeFrameOptions| {
        (options.file_path, options.file_path_len) = str_parts(frame.file_path.as_deref());
        (options.url, options.url_len) = str_parts(frame.url.as_deref());
        (options.code, options.code_len) = str_parts(frame.code.as_deref());
        (options.language, options.language_len) = str_parts(frame.language.as_deref());
        unsafe { add_code_frame(list, options) };
      });
      for highlight in &frame.highlights {
        with_sized(|options: &mut ffi::CodeHighlightOptions| {
          options.start_line = highlight.start_line;
          options.start_column = highlight.start_column;
          options.end_line = highlight.end_line;
          options.end_column = highlight.end_column;
          (options.message, options.message_len) = str_parts(highlight.message.as_deref());
          unsafe { add_code_highlight(list, options) };
        });
      }
    }
    for hint in &self.hints {
      unsafe { add_hint(list, hint.as_ptr(), hint.len()) };
    }
    true
  }
}

/// `text` as the pointer and length Parcel borrows it as: NULL and 0 for none.
fn str_parts(text: Option<&str>) -> (*const u8, usize) {
  text.map_or((ptr::null(), 0), |text| (text.as_ptr(), text.len()))
}

/// `text` in a buffer Parcel allocated.
fn alloc(text: &str) -> Buffer {
  unsafe { host!(buffer_alloc)(text.as_ptr(), text.len()) }
}

impl std::fmt::Display for Diagnostic {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(&self.message)
  }
}

impl std::error::Error for Diagnostic {}

impl From<String> for Diagnostic {
  fn from(message: String) -> Self {
    Diagnostic::new(message)
  }
}

impl From<&str> for Diagnostic {
  fn from(message: &str) -> Self {
    Diagnostic::new(message)
  }
}

/// The mode a build runs in, from [`Options::mode`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum BuildMode {
  Development,
  Production,
  /// A custom mode the build was given.
  Other(String),
}

// ── Reporter events ────────────────────────────────────────────────────────

/// The level of a log event.
pub use ffi::LogLevel;

impl Default for LogLevel {
  fn default() -> Self {
    Self::Info
  }
}

/// A build that finished and wrote its output, passed to
/// [`Plugin::build_success`].
#[non_exhaustive]
pub struct BuildSuccess<'a> {
  pub bundle_graph: BundleGraph<'a>,
  /// How long the build took.
  pub build_time: std::time::Duration,
  /// The assets transformed by this build. On a full build, that is every
  /// asset.
  pub changed_assets: &'a [AssetIndex],
}

/// A build that failed, passed to [`Plugin::build_failure`]. The same
/// diagnostics are returned to whoever asked for the build.
#[non_exhaustive]
pub struct BuildFailure<'a> {
  pub diagnostics: Diagnostics<'a>,
}

/// A message from Parcel or from another plugin, passed to [`Plugin::log`].
#[non_exhaustive]
pub struct Log<'a> {
  pub level: LogLevel,
  /// `None` when the event carries diagnostics instead.
  pub message: Option<&'a str>,
  /// `None` when the event carries a message instead.
  pub diagnostics: Option<Diagnostics<'a>>,
}

/// An event Parcel passed to `parcel_plugin_report`, before it is dispatched
/// to the [`Plugin`] method for its kind.
pub(crate) enum ReportEvent<'a> {
  BuildStart,
  BuildSuccess(BuildSuccess<'a>),
  BuildFailure(BuildFailure<'a>),
  Log(Log<'a>),
}

impl<'a> ReportEvent<'a> {
  /// Reads the event Parcel passed to `parcel_plugin_report`.
  ///
  /// Returns `None` for an event kind this SDK does not know about, which a
  /// plugin built against an older Parcel can be handed.
  ///
  /// # Safety
  ///
  /// `raw` must be the event pointer Parcel supplied, valid for the call, and
  /// `options` the options handle supplied alongside it.
  pub(crate) unsafe fn from_raw(
    raw: *const ffi::ReportEvent,
    options: u64,
  ) -> Option<ReportEvent<'a>> {
    if raw.is_null() {
      return None;
    }
    // Every field here is in the first layout, so none needs a `size` check.
    let event = unsafe {
      read_sized(
        raw,
        std::mem::offset_of!(ffi::ReportEvent, changed_asset_count) + size_of::<usize>(),
      )
    }?;

    let diagnostics = (event.diagnostics != 0).then(|| Diagnostics {
      raw: event.diagnostics,
      lifetime: PhantomData,
    });

    Some(match event.event_type {
      ffi::ReportEventType::BuildStart => ReportEvent::BuildStart,
      ffi::ReportEventType::BuildSuccess => ReportEvent::BuildSuccess(BuildSuccess {
        bundle_graph: unsafe { BundleGraph::from_raw(event.bundle_graph, options) },
        build_time: std::time::Duration::from_millis(event.build_time_ms),
        changed_assets: if event.changed_assets.is_null() {
          &[]
        } else {
          unsafe { std::slice::from_raw_parts(event.changed_assets, event.changed_asset_count) }
        },
      }),
      ffi::ReportEventType::BuildFailure => ReportEvent::BuildFailure(BuildFailure {
        diagnostics: diagnostics?,
      }),
      ffi::ReportEventType::Log => ReportEvent::Log(Log {
        level: event.level,
        message: (!event.message.is_null()).then(|| unsafe {
          std::str::from_utf8_unchecked(std::slice::from_raw_parts(
            event.message,
            event.message_len,
          ))
        }),
        diagnostics,
      }),
      _ => return None,
    })
  }
}

/// The diagnostics carried by a [`BuildFailure`] or [`Log`] event.
pub struct Diagnostics<'a> {
  raw: ffi::Diagnostics,
  lifetime: PhantomData<&'a ()>,
}

impl<'a> Diagnostics<'a> {
  pub fn len(&self) -> usize {
    unsafe { host!(diagnostics_get_count)(self.raw) }
  }

  pub fn is_empty(&self) -> bool {
    self.len() == 0
  }

  pub fn get(&self, index: usize) -> Option<DiagnosticInfo<'_>> {
    (index < self.len()).then(|| DiagnosticInfo {
      diagnostics: self,
      index,
    })
  }

  pub fn iter(&self) -> impl Iterator<Item = DiagnosticInfo<'_>> + '_ {
    (0..self.len()).filter_map(|index| self.get(index))
  }
}

/// One diagnostic within a [`Diagnostics`] list.
pub struct DiagnosticInfo<'a> {
  diagnostics: &'a Diagnostics<'a>,
  index: usize,
}

impl DiagnosticInfo<'_> {
  pub fn message(&self) -> String {
    let mut buf = Buffer::default();
    unsafe { host!(diagnostic_get_message)(&mut buf, self.diagnostics.raw, self.index) };
    buf.to_string().unwrap_or_default()
  }

  pub fn severity(&self) -> DiagnosticSeverity {
    unsafe { host!(diagnostic_get_severity)(self.diagnostics.raw, self.index) }
  }

  /// The plugin the diagnostic came from, if it recorded one.
  pub fn origin(&self) -> Option<String> {
    let mut buf = Buffer::default();
    unsafe { host!(diagnostic_get_origin)(&mut buf, self.diagnostics.raw, self.index) };
    buf.to_string()
  }

  pub fn hints(&self) -> Vec<String> {
    let count = unsafe { host!(diagnostic_get_hint_count)(self.diagnostics.raw, self.index) };
    (0..count)
      .map(|hint| {
        let mut buf = Buffer::default();
        unsafe { host!(diagnostic_get_hint)(&mut buf, self.diagnostics.raw, self.index, hint) };
        buf.to_string().unwrap_or_default()
      })
      .collect()
  }

  /// A URL to documentation about the diagnostic, if it has one.
  pub fn documentation_url(&self) -> Option<String> {
    let mut buf = Buffer::default();
    unsafe { host!(diagnostic_get_documentation_url)(&mut buf, self.diagnostics.raw, self.index) };
    buf.to_string()
  }

  /// Excerpts of the files the diagnostic is about, with parts of them
  /// highlighted. Empty when it has none.
  pub fn code_frames(&self) -> Vec<CodeFrame> {
    let count = host!(diagnostic_get_code_frame_count);
    let get_frame = host!(diagnostic_get_code_frame);
    let get_highlight = host!(diagnostic_get_code_highlight);
    let raw = self.diagnostics.raw;
    let index = self.index;

    (0..unsafe { count(raw, index) })
      .filter_map(|frame| {
        let (mut code_frame, highlight_count) = with_sized(|info: &mut ffi::CodeFrameInfo| {
          if !unsafe { get_frame(info, raw, index, frame) } {
            return None;
          }
          let code_frame = CodeFrame {
            file_path: info.file_path.to_string(),
            url: info.url.to_string(),
            code: info.code.to_string(),
            language: info.language.to_string(),
            highlights: Vec::new(),
          };
          let highlight_count = info.highlight_count;
          unsafe { ptr::drop_in_place(info) };
          Some((code_frame, highlight_count))
        })?;

        code_frame.highlights = (0..highlight_count)
          .filter_map(|highlight| {
            with_sized(|info: &mut ffi::CodeHighlightInfo| {
              if !unsafe { get_highlight(info, raw, index, frame, highlight) } {
                return None;
              }
              let highlight = CodeHighlight {
                start_line: info.start_line,
                start_column: info.start_column,
                end_line: info.end_line,
                end_column: info.end_column,
                message: info.message.to_string(),
              };
              unsafe { ptr::drop_in_place(info) };
              Some(highlight)
            })
          })
          .collect();
        Some(code_frame)
      })
      .collect()
  }
}

/// An excerpt of a file a diagnostic is about, with parts of it highlighted.
#[non_exhaustive]
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CodeFrame {
  /// The absolute path of the file, when it is one on disk.
  pub file_path: Option<String>,
  /// The URL of the file, e.g. a `file:` URL, when the frame names one.
  pub url: Option<String>,
  /// The code to show, when it differs from the file's contents.
  pub code: Option<String>,
  /// The code's language, as a file extension, when known.
  pub language: Option<String>,
  pub highlights: Vec<CodeHighlight>,
}

impl CodeFrame {
  /// A frame showing the file at the absolute `path` on disk.
  pub fn file(path: impl AsRef<Path>) -> Self {
    CodeFrame {
      file_path: Some(path.as_ref().to_string_lossy().into_owned()),
      ..Default::default()
    }
  }

  /// A frame showing `code`, which is not a file on disk, such as generated
  /// code. `url` names it, and `language` is a file extension for syntax
  /// highlighting.
  pub fn code(
    url: impl Into<String>,
    code: impl Into<String>,
    language: Option<impl Into<String>>,
  ) -> Self {
    CodeFrame {
      url: Some(url.into()),
      code: Some(code.into()),
      language: language.map(Into::into),
      ..Default::default()
    }
  }

  /// Shows `code` instead of what is on disk, e.g. an asset's content after an
  /// earlier transformer changed it, which the highlights refer to.
  ///
  /// ```rust,ignore
  /// CodeFrame::file(asset.file_path())
  ///     .with_code(asset.content()?)
  ///     .with_highlight(CodeHighlight::at(1, 5))
  /// ```
  pub fn with_code(mut self, code: impl Into<String>) -> Self {
    self.code = Some(code.into());
    self
  }

  /// Highlights part of the frame. Call it again to highlight more.
  pub fn with_highlight(mut self, highlight: CodeHighlight) -> Self {
    self.highlights.push(highlight);
    self
  }
}

/// A highlighted range in a [`CodeFrame`]. Lines and columns are 1-based, and
/// the end is the last highlighted character.
#[non_exhaustive]
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CodeHighlight {
  pub start_line: u32,
  pub start_column: u32,
  pub end_line: u32,
  pub end_column: u32,
  /// A message shown at the highlight.
  pub message: Option<String>,
}

impl CodeHighlight {
  /// Highlights the character at the 1-based `line` and `column`.
  pub fn at(line: u32, column: u32) -> Self {
    CodeHighlight {
      start_line: line,
      start_column: column,
      ..Default::default()
    }
  }

  /// Extends the highlight to the 1-based line and column of its last character.
  pub fn to(mut self, end_line: u32, end_column: u32) -> Self {
    self.end_line = end_line;
    self.end_column = end_column;
    self
  }

  /// Attaches a message shown at the highlight.
  pub fn with_message(mut self, message: impl Into<String>) -> Self {
    self.message = Some(message.into());
    self
  }
}

// ── Asset ──────────────────────────────────────────────────────────────────

/// A handle to the asset being transformed.
///
/// Every method forwards to the corresponding `parcel_asset_*` ABI function.
/// The handle is valid only for the duration of the transformer call.
pub struct Asset<'a> {
  raw: u64,
  options: u64,
  lifetime: PhantomData<&'a ()>,
}

/// Reads an asset's content, as UTF-8 text when `text` is set.
fn read_content(raw: u64, options: u64, text: bool) -> Result<Buffer, Diagnostic> {
  let read = if text {
    host!(asset_get_content_utf8)
  } else {
    host!(asset_get_content)
  };
  let mut buf = Buffer::default();
  let mut diagnostics = 0;
  if unsafe { read(&mut buf, raw, options, &mut diagnostics) } {
    Ok(buf)
  } else {
    Err(Diagnostic::from_parcel(
      diagnostics,
      "Parcel could not read the asset's content",
    ))
  }
}

impl<'a> Asset<'a> {
  /// Wraps the raw Parcel asset handle. Called by [`register_plugin!`].
  ///
  /// # Safety
  ///
  /// `raw` must be the opaque asset pointer supplied by Parcel, and
  /// `options` must be the opaque options handle supplied alongside it.
  pub(crate) unsafe fn from_raw(raw: u64, options: u64) -> Self {
    Asset {
      raw,
      options,
      lifetime: PhantomData,
    }
  }

  // ── Content ──────────────────────────────────────────────────────────────

  /// Reads the asset's content as text. Fails when it cannot be read, or is
  /// not valid UTF-8, with a diagnostic to return as is: `asset.content()?`.
  pub fn content(&self) -> Result<String, Diagnostic> {
    read_content(self.raw, self.options, true).map(|buf| buf.to_string().unwrap_or_default())
  }

  /// Reads the asset's content as bytes. Fails when it cannot be read, with a
  /// diagnostic to return as is.
  pub fn content_bytes(&self) -> Result<Vec<u8>, Diagnostic> {
    read_content(self.raw, self.options, false).map(|buf| buf.to_bytes().unwrap_or_default())
  }

  /// Replaces the asset content with a UTF-8 string.
  pub fn set_content(&mut self, content: impl AsRef<str>) {
    // Parcel trusts content passed to a `_utf8` function, or written with
    // `buffer_write_utf8`, without checking it. Every such call in this SDK is
    // made with the bytes of a `str`, which is always valid UTF-8, and that is
    // what keeps them sound.
    let bytes = content.as_ref().as_bytes();
    unsafe { host!(asset_set_content_utf8)(self.raw, bytes.as_ptr(), bytes.len(), ptr::null(), 0) };
  }

  /// Replaces the asset content with raw bytes.
  pub fn set_content_bytes(&mut self, bytes: &[u8]) {
    unsafe { host!(asset_set_content)(self.raw, bytes.as_ptr(), bytes.len(), ptr::null(), 0) };
  }

  /// Replaces the asset content, along with a JSON (v3) source map describing it.
  ///
  /// The map's `sources` may be absolute paths, `file://` URLs, or paths relative to the asset's
  /// directory. Parcel composes it with the maps of later transformers, so the final bundle maps
  /// back to the files this transformer read.
  pub fn set_content_with_map(&mut self, content: impl AsRef<str>, map: impl AsRef<str>) {
    let content = content.as_ref().as_bytes();
    let map = map.as_ref().as_bytes();
    unsafe {
      host!(asset_set_content_utf8)(
        self.raw,
        content.as_ptr(),
        content.len(),
        map.as_ptr(),
        map.len(),
      )
    };
  }

  /// Replaces the asset content with raw bytes, along with a JSON (v3) source map describing them.
  /// See [`set_content_with_map`](Self::set_content_with_map).
  pub fn set_content_bytes_with_map(&mut self, bytes: &[u8], map: impl AsRef<str>) {
    let map = map.as_ref().as_bytes();
    unsafe {
      host!(asset_set_content)(
        self.raw,
        bytes.as_ptr(),
        bytes.len(),
        map.as_ptr(),
        map.len(),
      )
    };
  }

  /// Returns the JSON (v3) source map describing the current content, or `None` if it has none.
  ///
  /// This is the map an earlier transformer attached (with [`set_content_with_map`] in a native
  /// plugin, or `setCode(code, map)` in a JS one), exactly as it was set: its `sources` may be
  /// absolute paths, `file://` URLs, or paths relative to the asset's directory. Replacing the
  /// content without a map drops it, so a transformer that edits the content should update this map
  /// and pass it back with [`set_content_with_map`] to keep the bundle mapping to the original files.
  ///
  /// [`set_content_with_map`]: Self::set_content_with_map
  pub fn source_map(&self) -> Option<String> {
    let mut buf = Buffer::default();
    unsafe { host!(asset_get_map)(&mut buf, self.raw) };
    buf.to_string()
  }

  pub fn set_custom_content<T: AssetContent>(&mut self, content: T) {
    unsafe extern "C" fn read_content<T: AssetContent>(
      content: *const c_void,
      buf: *mut Buffer,
      diagnostic: *mut ffi::DiagnosticOptions,
    ) {
      let content = unsafe { &(*(content as *const ContentBox<T>)).content };
      if let Some(read) = entry::guard("custom content read", diagnostic, || content.read()) {
        unsafe { write_content(buf, read) };
      }
    }

    unsafe extern "C" fn package_content<T: AssetContent>(
      content: *const c_void,
      bundle_graph: ffi::BundleGraph,
      bundle: ffi::Bundle,
      options: ffi::Options,
      buf: *mut Buffer,
      diagnostic: *mut ffi::DiagnosticOptions,
    ) {
      let content = unsafe { &(*(content as *const ContentBox<T>)).content };
      let bundle_graph = unsafe { BundleGraph::from_raw(bundle_graph, options) };
      let bundle = unsafe { Bundle::from_raw(bundle, options) };
      let options = unsafe { Options::from_raw(options) };
      if let Some(packaged) = entry::guard("custom content package", diagnostic, || {
        content.package(&bundle_graph, &bundle, &options)
      }) {
        unsafe { write_content(buf, packaged) };
      }
    }

    unsafe extern "C" fn free_content<T: AssetContent>(content: *mut c_void) {
      // A panic in the content's `Drop` must not unwind into Parcel, and there
      // is no diagnostic to report it through.
      let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        drop(unsafe { Box::from_raw(content as *mut ContentBox<T>) })
      }));
    }

    /// Writes content the plugin produced into the buffer Parcel passed.
    unsafe fn write_content(buf: *mut Buffer, content: ContentBuffer) {
      match content {
        ContentBuffer::Bytes(bytes) => unsafe {
          host!(buffer_write)(buf, bytes.as_ptr(), bytes.len())
        },
        ContentBuffer::String(string) => unsafe {
          host!(buffer_write_utf8)(buf, string.as_ptr(), string.len())
        },
      }
    }

    let content = Box::leak(Box::new(ContentBox {
      rust_type: rust_type_witness::<T>(),
      content,
    }));
    unsafe {
      host!(asset_set_custom_content)(
        self.raw,
        &T::TYPE_ID,
        content as *mut ContentBox<T> as *mut c_void,
        Some(read_content::<T>),
        Some(package_content::<T>),
        Some(free_content::<T>),
      );
    }
  }

  pub fn custom_content<T: AssetContent>(&self) -> Option<&T> {
    let mut ty = [0; 16];
    let mut content = std::ptr::null_mut();
    unsafe {
      if !host!(asset_get_custom_content)(&mut ty, &mut content, self.raw) {
        return None;
      }
      if !content.is_null() {
        if ty != T::TYPE_ID {
          return None;
        }
        return downcast_content::<T>(content);
      }
    }

    None
  }

  // ── Type ─────────────────────────────────────────────────────────────────

  /// Returns the asset type extension (e.g. `"js"`, `"css"`).
  pub fn asset_type(&self) -> String {
    let mut buf = Buffer::default();
    unsafe { host!(asset_get_type)(&mut buf, self.raw) };
    buf.to_string().unwrap_or_default()
  }

  /// Changes the asset type to the given file extension.
  pub fn set_type(&mut self, ty: &str) {
    let b = ty.as_bytes();
    unsafe { host!(asset_set_type)(self.raw, b.as_ptr(), b.len()) };
  }

  // ── File path (read-only) ─────────────────────────────────────────────────

  /// Returns the absolute filesystem path of the source asset.
  pub fn file_path(&self) -> PathBuf {
    let mut buf = Buffer::default();
    unsafe { host!(asset_get_file_path)(&mut buf, self.raw, self.options) };
    PathBuf::from(buf.to_string().unwrap_or_default())
  }

  /// Returns the query string from the asset's source URL.
  pub fn query(&self) -> String {
    let mut buf = Buffer::default();
    unsafe { host!(asset_get_query)(&mut buf, self.raw) };
    buf.to_string().unwrap_or_default()
  }

  // ── Pipeline ─────────────────────────────────────────────────────────────

  /// Returns the named pipeline, or `None` if not set.
  pub fn pipeline(&self) -> Option<String> {
    let mut buf = Buffer::default();
    unsafe { host!(asset_get_pipeline)(&mut buf, self.raw) };
    buf.to_string()
  }

  /// Sets the named pipeline.  Pass `None` to clear.
  pub fn set_pipeline(&mut self, pipeline: Option<&str>) {
    match pipeline {
      None => unsafe { host!(asset_set_pipeline)(self.raw, ptr::null(), 0) },
      Some(p) => {
        let b = p.as_bytes();
        unsafe { host!(asset_set_pipeline)(self.raw, b.as_ptr(), b.len()) };
      }
    }
  }

  // ── BundleBehavior ────────────────────────────────────────────────────────

  pub fn bundle_behavior(&self) -> BundleBehavior {
    unsafe { host!(asset_get_bundle_behavior)(self.raw) }
  }

  pub fn set_bundle_behavior(&mut self, behavior: BundleBehavior) {
    unsafe { host!(asset_set_bundle_behavior)(self.raw, behavior) };
  }

  // ── Flags ─────────────────────────────────────────────────────────────────

  pub fn flags(&self) -> AssetFlags {
    unsafe { host!(asset_get_flags)(self.raw) }
  }

  pub fn set_flags(&mut self, flags: AssetFlags) {
    unsafe { host!(asset_set_flags)(self.raw, flags) };
  }

  /// Returns `true` if all bits in `mask` are set.
  pub fn has_flag(&self, mask: AssetFlags) -> bool {
    self.flags().contains(mask)
  }

  // ── UniqueKey ─────────────────────────────────────────────────────────────

  /// Returns the unique key, or `None` if not set.
  pub fn unique_key(&self) -> Option<String> {
    let mut buf = Buffer::default();
    unsafe { host!(asset_get_unique_key)(&mut buf, self.raw) };
    buf.to_string()
  }

  /// Sets the unique key.  Pass `None` to clear.
  pub fn set_unique_key(&mut self, key: Option<&str>) {
    match key {
      None => unsafe { host!(asset_set_unique_key)(self.raw, ptr::null(), 0) },
      Some(k) => {
        let b = k.as_bytes();
        unsafe { host!(asset_set_unique_key)(self.raw, b.as_ptr(), b.len()) };
      }
    }
  }

  // ── Tags ──────────────────────────────────────────────────────────────────

  /// Tags the asset with `tag`, for plugins to find it by later, e.g. a linker finding the assets
  /// this transformer tagged with [`BundleGraph::assets_tagged`]. See [`Tag`].
  pub fn add_tag(&mut self, tag: Tag) {
    tag::add(self.raw, &tag)
  }

  /// Removes `tag` from the asset.
  pub fn remove_tag(&mut self, tag: Tag) {
    tag::remove(self.raw, &tag)
  }

  /// Whether the asset has `tag`.
  pub fn has_tag(&self, tag: Tag) -> bool {
    tag::has(self.raw, &tag)
  }

  // ── Target (read-only) ────────────────────────────────────────────────────

  /// Returns the target configuration for this asset.
  pub fn target(&self) -> Target<'a> {
    Target {
      raw: unsafe { host!(asset_get_target)(self.raw) },
      options: self.options,
      lifetime: PhantomData,
    }
  }

  // ── Dependencies ─────────────────────────────────────────────────────────

  /// Appends a dependency.  The dependency inherits the asset's target.
  ///
  /// Fails when Parcel cannot honor `dep`, e.g. because it uses a
  /// [`SpecifierType`], [`Priority`], [`BundleBehavior`], or [`ImportType`]
  /// value this version of Parcel does not support.
  pub fn add_dependency(&mut self, dep: DependencyOptions) -> Result<(), Diagnostic> {
    let added = dep.with_raw(|raw| unsafe { host!(asset_add_dependency)(self.raw, raw) });
    if added {
      Ok(())
    } else {
      Err(Diagnostic::new(format!(
        "Parcel could not add the dependency {:?}: it uses an option this version of Parcel does not support.",
        dep.specifier
      )))
    }
  }

  /// Resolves `dep` with the configured resolver plugins, exactly as if it had been added with
  /// [`add_dependency`](Self::add_dependency), without adding it.
  ///
  /// `from` is the absolute path of the file containing the import, when that is not the asset
  /// itself, e.g. a Sass partial the asset pulled in. Every file the resolvers read or probe
  /// invalidates the asset, so the transform re-runs when the result would change.
  ///
  /// Returns [`ResolveResult::None`] when no resolver claimed the dependency. Fails when one
  /// failed, with the diagnostics it reported, which returning the error reports unchanged, or
  /// when Parcel cannot honor `dep`. Only available while transforming.
  pub fn resolve(
    &self,
    dep: &DependencyOptions,
    from: Option<&Path>,
  ) -> Result<ResolveResult, Diagnostic> {
    let failed = || Diagnostic::new(format!("Could not resolve {:?}", dep.specifier));
    let from = match from {
      Some(from) => path_arg(from).map_err(|_| failed())?,
      None => "",
    };
    with_sized(|result: &mut ffi::ResolveResult| {
      let mut diagnostics = 0;
      let resolved = dep.with_raw(|raw| unsafe {
        host!(asset_resolve)(
          self.raw,
          self.options,
          raw,
          from.as_ptr(),
          from.len(),
          result,
          &mut diagnostics,
        )
      });
      // Dropping the buffers frees them.
      let file_path = std::mem::take(&mut result.file_path);
      let pipeline = std::mem::take(&mut result.pipeline);
      if !resolved {
        return Err(Diagnostic::from_parcel(
          diagnostics,
          &format!("Could not resolve {:?}", dep.specifier),
        ));
      }

      Ok(match result.resolution_type {
        ffi::ResolutionType::FilePath => ResolveResult::Resolved {
          file_path: PathBuf::from(file_path.to_string().ok_or_else(failed)?),
          pipeline: pipeline.to_string(),
          code: None,
          tags: Vec::new(),
          load: false,
        },
        ffi::ResolutionType::External => ResolveResult::External,
        ffi::ResolutionType::Excluded => ResolveResult::Excluded,
        ffi::ResolutionType::Generated => ResolveResult::Generated,
        ffi::ResolutionType::None => ResolveResult::None,
        // A kind of resolution this SDK predates, which a plugin cannot act on.
        _ => return Err(failed()),
      })
    })
  }

  /// Returns the number of dependencies the asset has so far.
  pub fn dependency_count(&self) -> usize {
    unsafe { host!(asset_get_dependency_count)(self.raw) }
  }

  /// Returns the dependency at `index`, as of now: a dependency borrows the asset, so it can't
  /// outlive a later [`add_dependency`](Self::add_dependency).
  pub fn dependency(&self, index: usize) -> Option<Dependency<'_>> {
    let raw = unsafe { host!(asset_get_dependency)(self.raw, index) };
    (raw != 0).then(|| unsafe { Dependency::from_raw(raw, self.options) })
  }

  /// Returns the asset's dependencies so far: those earlier transformers added, and this one.
  /// They borrow the asset, so they can't outlive a later
  /// [`add_dependency`](Self::add_dependency).
  pub fn dependencies(&self) -> impl Iterator<Item = Dependency<'_>> + '_ {
    (0..self.dependency_count()).filter_map(|index| self.dependency(index))
  }

  // ── Symbols ───────────────────────────────────────────────────────────────

  /// Registers an exported symbol name (e.g. `"default"`, `"foo"`, `"*"`).
  pub fn add_export_symbol(&mut self, name: &str) {
    let b = name.as_bytes();
    unsafe { host!(asset_add_export_symbol)(self.raw, b.as_ptr(), b.len()) };
  }
}

/// Custom content is boxed together with a witness of its concrete Rust type
/// so `custom_content` can verify it before casting. The stable
/// [`AssetContent::TYPE_ID`] is not proof of layout, since another copy of a
/// plugin (e.g. a different version loaded as a separate library) can use the
/// same id for a type that has changed; `TypeId` bytes only match within one
/// compiled copy, which is exactly the guarantee the cast needs.
///
/// `repr(C)` keeps the witness at offset 0 in every SDK build. Reading it from
/// a pointer another SDK copy created is sound because a [`TYPE_ID`] match
/// implies that copy used this same header: the `parcel.content.v1` namespace
/// in [`type_id!`] versions this layout — change it, bump the namespace.
#[repr(C)]
struct ContentBox<T> {
  rust_type: [u8; 16],
  content: T,
}

fn rust_type_witness<T: 'static>() -> [u8; 16] {
  // TypeId's layout is unspecified; a size change fails this transmute at
  // compile time — handle that (and bump the id namespace) if it ever happens.
  unsafe { std::mem::transmute(TypeId::of::<T>()) }
}

/// Downcasts a custom content pointer to `T` after verifying its witness.
///
/// # Safety
/// `content` must be non-null and point to a live `ContentBox` whose
/// [`AssetContent::TYPE_ID`] matched `T`'s.
unsafe fn downcast_content<'a, T: AssetContent>(content: *const c_void) -> Option<&'a T> {
  // Read only the header: the pointee may be a ContentBox<U> smaller than
  // ContentBox<T>, so no ContentBox<T> place may be formed before the witness
  // matches.
  let witness = unsafe { (content as *const [u8; 16]).read() };
  if witness != rust_type_witness::<T>() {
    return None;
  }
  Some(unsafe { &(*(content as *const ContentBox<T>)).content })
}

fn panic_message(payload: Box<dyn Any + Send>) -> String {
  if let Some(message) = payload.downcast_ref::<&str>() {
    (*message).to_owned()
  } else if let Some(message) = payload.downcast_ref::<String>() {
    message.clone()
  } else {
    "unknown panic".to_owned()
  }
}

pub enum ContentBuffer {
  Bytes(Vec<u8>),
  String(String),
}

/// Output returned by an optimizer plugin.
///
/// Non-exhaustive: build one with [`new`](Self::new) or from a [`ContentBuffer`].
#[non_exhaustive]
pub struct OptimizeResult {
  pub contents: ContentBuffer,
  /// A replacement source map, or `None` to remove the source map.
  pub source_map: Option<Vec<u8>>,
}

impl OptimizeResult {
  pub fn new(contents: ContentBuffer) -> Self {
    Self {
      contents,
      source_map: None,
    }
  }

  pub fn with_source_map(mut self, source_map: impl Into<Vec<u8>>) -> Self {
    self.source_map = Some(source_map.into());
    self
  }
}

impl From<ContentBuffer> for OptimizeResult {
  fn from(contents: ContentBuffer) -> Self {
    Self::new(contents)
  }
}

/// Builds a stable content type id by prefixing the plugin crate's package name.
#[macro_export]
macro_rules! type_id {
  ($name:literal) => {
    $crate::content_type_id(concat!(
      "parcel.content.v1\0",
      env!("CARGO_PKG_NAME"),
      "\0",
      $name
    ))
  };
}

/// Derives the stable 16-byte content type id for an [`AssetContent::TYPE_ID`].
pub const fn content_type_id(name: &str) -> [u8; 16] {
  let digest = sha2_const_stable::Sha256::new()
    .update(name.as_bytes())
    .finalize();
  let mut id = [0u8; 16];
  let mut i = 0;
  while i < 16 {
    id[i] = digest[i];
    i += 1;
  }
  id
}

pub trait AssetContent: Send + Sync + 'static {
  /// Globally unique, stable id for this content type.
  ///
  /// ```rust,ignore
  /// const TYPE_ID: [u8; 16] = parcel_plugin::type_id!("MyContent");
  /// ```
  const TYPE_ID: [u8; 16];

  fn read(&self) -> Result<ContentBuffer, Diagnostic>;

  fn package(
    &self,
    bundle_graph: &BundleGraph,
    bundle: &Bundle,
    options: &Options,
  ) -> Result<ContentBuffer, Diagnostic>;
}

// ── Bundle graph ───────────────────────────────────────────────────────────

/// Takes text from the start of `bytes`: its byte length, then UTF-8.
fn read_text(bytes: &mut &[u8]) -> Option<String> {
  let (len, rest) = bytes.split_first_chunk::<4>()?;
  let (text, rest) = rest.split_at_checked(u32::from_le_bytes(*len) as usize)?;
  *bytes = rest;
  Some(String::from_utf8_lossy(text).into_owned())
}

/// Read-only view of the bundle graph during packaging or naming.
pub struct BundleGraph<'a> {
  raw: ffi::BundleGraph,
  options: ffi::Options,
  lifetime: PhantomData<&'a ()>,
}

impl<'a> BundleGraph<'a> {
  /// Wraps the raw bundle graph handle supplied by Parcel.
  ///
  /// # Safety
  /// `raw` and `options` must be the handles supplied to the package callback.
  pub(crate) unsafe fn from_raw(raw: ffi::BundleGraph, options: ffi::Options) -> Self {
    Self {
      raw,
      options,
      lifetime: PhantomData,
    }
  }

  pub fn asset_count(&self) -> usize {
    unsafe { host!(bundle_graph_get_asset_count)(self.raw) }
  }

  pub fn asset(&'a self, index: AssetIndex) -> Option<AssetRef<'a>> {
    let raw = unsafe { host!(bundle_graph_get_asset)(self.raw, index) };
    (raw != 0).then_some(AssetRef {
      raw,
      options: self.options,
      index,
      phantom: PhantomData,
    })
  }

  pub fn assets(&'a self) -> impl Iterator<Item = AssetRef<'a>> + 'a {
    (0..self.asset_count()).filter_map(|index| self.asset(index as AssetIndex))
  }

  /// The bundled assets that have `tag`, e.g. those a transformer marked for a linker to find. See
  /// [`Tag`].
  pub fn assets_tagged(&'a self, tag: Tag) -> impl Iterator<Item = AssetRef<'a>> + 'a {
    let mut buf = Buffer::default();
    unsafe { host!(bundle_graph_get_assets_with_tag)(&mut buf, self.raw, &tag.id()) };
    let bytes = buf.to_bytes().unwrap_or_default();
    (0..bytes.len() / 4).filter_map(move |i| {
      let (indices, _) = bytes.as_chunks::<4>();
      self.asset(AssetIndex::from_le_bytes(indices[i]))
    })
  }

  pub fn bundle_count(&self) -> usize {
    unsafe { host!(bundle_graph_get_bundle_count)(self.raw) }
  }

  pub fn bundle(&'a self, index: BundleIndex) -> Option<Bundle<'a>> {
    let raw = unsafe { host!(bundle_graph_get_bundle)(self.raw, index) };
    (raw != 0).then_some(Bundle {
      raw,
      options: self.options,
      lifetime: PhantomData,
    })
  }

  pub fn bundles(&'a self) -> impl Iterator<Item = Bundle<'a>> + 'a {
    (0..self.bundle_count()).filter_map(|index| self.bundle(index))
  }

  /// The bundles that loading the bundle at index `bundle` loads: `bundle` itself first, then the
  /// bundles it references, transitively, in pre-order. Siblings keep their reference order,
  /// which is cascade order for CSS.
  pub fn referenced_bundles(&self, bundle: BundleIndex) -> Vec<BundleIndex> {
    let mut buf = Buffer::default();
    if !unsafe { host!(bundle_graph_get_referenced_bundles)(&mut buf, self.raw, bundle) } {
      return Vec::new();
    }
    let bytes = buf.to_bytes().unwrap_or_default();
    let (indices, _) = bytes.as_chunks::<8>();
    indices
      .iter()
      .map(|index| u64::from_le_bytes(*index) as BundleIndex)
      .collect()
  }

  /// The names of `asset`'s exports that something in the graph uses, including those it
  /// re-exports.
  pub fn used_exports(&self, asset: AssetIndex) -> Vec<String> {
    let mut buf = Buffer::default();
    if !unsafe { host!(bundle_graph_get_used_exports)(&mut buf, self.raw, asset) } {
      return Vec::new();
    }
    let encoded = buf.to_bytes().unwrap_or_default();
    let mut bytes = encoded.as_slice();
    std::iter::from_fn(|| read_text(&mut bytes)).collect()
  }

  /// The symbols that one of `asset`'s dependencies requests, and the asset each comes from: those
  /// `asset` uses, or re-exports for something that does. There are none if the dependency is only
  /// imported for its side effects.
  ///
  /// Symbols come from the asset that declares them, which may be one the dependency's own target
  /// re-exports. If `asset` needs the whole module, e.g. for `import()` or `import * as ns`, these are
  /// all of its used exports, or a single `*` symbol if its exports aren't known, as for CommonJS
  /// modules.
  pub fn dependency_symbols(
    &self,
    asset: AssetIndex,
    dependency_index: usize,
  ) -> Vec<DependencySymbol> {
    let mut buf = Buffer::default();
    if !unsafe {
      host!(bundle_graph_get_dependency_symbols)(&mut buf, self.raw, asset, dependency_index)
    } {
      return Vec::new();
    }
    let encoded = buf.to_bytes().unwrap_or_default();
    let mut bytes = encoded.as_slice();
    let mut symbols = Vec::new();
    while let Some(name) = read_text(&mut bytes)
      && let Some((asset, rest)) = bytes.split_first_chunk::<4>()
    {
      bytes = rest;
      let Some(export_name) = read_text(&mut bytes) else {
        break;
      };
      let asset = AssetIndex::from_le_bytes(*asset);
      symbols.push(DependencySymbol {
        name,
        resolved: (asset != AssetIndex::MAX).then_some((asset, export_name)),
      });
    }
    symbols
  }

  /// The resolution of one of `asset`'s dependencies. [`Invalid`] for an index
  /// out of range, and for a kind of resolution this SDK predates.
  ///
  /// [`Invalid`]: BundleGraphDependencyResolution::Invalid
  pub fn dependency_resolution(
    &self,
    asset: AssetIndex,
    dependency_index: usize,
  ) -> BundleGraphDependencyResolution {
    let resolution = with_sized(|resolution: &mut ffi::BundleGraphDependencyResolution| {
      unsafe {
        host!(bundle_graph_get_dependency_resolution)(resolution, self.raw, asset, dependency_index)
      };
      *resolution
    });
    match resolution.resolution_type {
      ffi::BundleGraphResolutionType::None => BundleGraphDependencyResolution::None,
      ffi::BundleGraphResolutionType::Deferred => BundleGraphDependencyResolution::Deferred,
      ffi::BundleGraphResolutionType::External => BundleGraphDependencyResolution::External,
      ffi::BundleGraphResolutionType::Excluded => BundleGraphDependencyResolution::Excluded,
      ffi::BundleGraphResolutionType::Generated => BundleGraphDependencyResolution::Generated,
      ffi::BundleGraphResolutionType::Asset => {
        BundleGraphDependencyResolution::Asset(resolution.asset)
      }
      ffi::BundleGraphResolutionType::Bundle => BundleGraphDependencyResolution::Bundle {
        bundle_index: resolution.bundle,
        asset_index: resolution.asset,
      },
      ffi::BundleGraphResolutionType::Internalized => {
        BundleGraphDependencyResolution::Internalized(resolution.asset)
      }
      _ => BundleGraphDependencyResolution::Invalid,
    }
  }

  /// The assets `asset` depends on, as `(dependency index, asset index)` pairs, in the order it
  /// depends on them: each dependency's own resolution when the asset needs it (it has side
  /// effects, or the asset re-exports through it), followed by the assets the symbols imported
  /// through it resolved to. These may be past side-effect free re-exports, so not the asset the
  /// dependency resolved to. The same asset may appear more than once.
  ///
  /// Pass the dependency index to [`dependency_resolution`](Self::dependency_resolution) to find
  /// out which bundle the asset is in. Empty for an index out of range.
  pub fn resolved_dependencies(
    &self,
    asset: AssetIndex,
  ) -> impl Iterator<Item = (usize, AssetIndex)> + '_ {
    let next = host!(bundle_graph_get_next_resolved_dependency);
    let mut cursor = 0u64;
    std::iter::from_fn(move || {
      with_sized(|dependency: &mut ffi::ResolvedDependency| {
        unsafe { next(dependency, self.raw, asset, &mut cursor) }
          .then_some((dependency.dependency_index, dependency.asset))
      })
    })
  }
}

/// Read-only view of an asset in a [`BundleGraph`].
pub struct AssetRef<'a> {
  raw: ffi::Asset,
  options: ffi::Options,
  index: AssetIndex,
  phantom: PhantomData<&'a ()>,
}

impl<'a> AssetRef<'a> {
  pub fn index(&self) -> AssetIndex {
    self.index
  }

  /// Reads the asset's content as text. See [`Asset::content`].
  pub fn content(&self) -> Result<String, Diagnostic> {
    read_content(self.raw, self.options, true).map(|buf| buf.to_string().unwrap_or_default())
  }

  /// Reads the asset's content as bytes. See [`Asset::content_bytes`].
  pub fn content_bytes(&self) -> Result<Vec<u8>, Diagnostic> {
    read_content(self.raw, self.options, false).map(|buf| buf.to_bytes().unwrap_or_default())
  }

  /// Returns the JSON (v3) source map of the asset's content, or `None` if it has none. See
  /// [`Asset::source_map`].
  pub fn source_map(&self) -> Option<String> {
    let mut buf = Buffer::default();
    unsafe { host!(asset_get_map)(&mut buf, self.raw) };
    buf.to_string()
  }

  pub fn custom_content<T: AssetContent>(&self) -> Option<&'a T> {
    let mut ty = [0; 16];
    let mut content = std::ptr::null_mut();
    unsafe {
      if !host!(asset_get_custom_content)(&mut ty, &mut content, self.raw) {
        return None;
      }
      if !content.is_null() {
        if ty != T::TYPE_ID {
          return None;
        }
        return downcast_content::<T>(content);
      }
    }

    None
  }

  pub fn asset_type(&self) -> String {
    let mut buf = Buffer::default();
    unsafe { host!(asset_get_type)(&mut buf, self.raw) };
    buf.to_string().unwrap_or_default()
  }

  pub fn file_path(&self) -> PathBuf {
    let mut buf = Buffer::default();
    unsafe { host!(asset_get_file_path)(&mut buf, self.raw, self.options) };
    PathBuf::from(buf.to_string().unwrap_or_default())
  }

  pub fn query(&self) -> String {
    let mut buf = Buffer::default();
    unsafe { host!(asset_get_query)(&mut buf, self.raw) };
    buf.to_string().unwrap_or_default()
  }

  pub fn pipeline(&self) -> Option<String> {
    let mut buf = Buffer::default();
    unsafe { host!(asset_get_pipeline)(&mut buf, self.raw) };
    buf.to_string()
  }

  pub fn bundle_behavior(&self) -> BundleBehavior {
    unsafe { host!(asset_get_bundle_behavior)(self.raw) }
  }

  pub fn flags(&self) -> AssetFlags {
    unsafe { host!(asset_get_flags)(self.raw) }
  }

  pub fn has_flag(&self, mask: AssetFlags) -> bool {
    self.flags().contains(mask)
  }

  pub fn unique_key(&self) -> Option<String> {
    let mut buf = Buffer::default();
    unsafe { host!(asset_get_unique_key)(&mut buf, self.raw) };
    buf.to_string()
  }

  /// Whether the asset has `tag`. See [`Tag`].
  pub fn has_tag(&self, tag: Tag) -> bool {
    tag::has(self.raw, &tag)
  }

  pub fn target(&'a self) -> Target<'a> {
    Target {
      raw: unsafe { host!(asset_get_target)(self.raw) },
      options: self.options,
      lifetime: PhantomData,
    }
  }

  pub fn dependency_count(&self) -> usize {
    unsafe { host!(asset_get_dependency_count)(self.raw) }
  }

  pub fn dependency(&'a self, index: usize) -> Option<Dependency<'a>> {
    let raw = unsafe { host!(asset_get_dependency)(self.raw, index) };
    (raw != 0).then_some(Dependency {
      raw,
      options: self.options,
      lifetime: PhantomData,
    })
  }

  pub fn dependencies(&'a self) -> impl Iterator<Item = Dependency<'a>> + 'a {
    (0..self.dependency_count()).filter_map(|index| self.dependency(index))
  }
}

/// What a dependency resolved to in the bundle graph.
///
/// Non-exhaustive, as is [`Bundle`](Self::Bundle): match with a catch-all, so a
/// plugin keeps working when Parcel adds a kind of resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum BundleGraphDependencyResolution {
  Invalid,
  None,
  Deferred,
  External,
  Excluded,
  /// A module its resolver generates ([`Plugin::generate`]).
  Generated,
  Asset(AssetIndex),
  #[non_exhaustive]
  Bundle {
    bundle_index: BundleIndex,
    asset_index: AssetIndex,
  },
  Internalized(AssetIndex),
}

impl BundleGraphDependencyResolution {
  /// The asset for the file that the dependency's specifier resolved to, if any. The symbols the
  /// dependency requests may come from other assets, which the file re-exports: see
  /// [`BundleGraph::dependency_symbols`].
  pub fn asset(&self) -> Option<AssetIndex> {
    match *self {
      BundleGraphDependencyResolution::Asset(asset)
      | BundleGraphDependencyResolution::Internalized(asset)
      | BundleGraphDependencyResolution::Bundle {
        asset_index: asset, ..
      } => Some(asset),
      _ => None,
    }
  }
}

// ── Bundle ─────────────────────────────────────────────────────────────────

/// Read-only view of a bundle during packaging or naming.
pub struct Bundle<'a> {
  raw: ffi::Bundle,
  options: ffi::Options,
  lifetime: PhantomData<&'a ()>,
}

impl<'a> Bundle<'a> {
  /// Wraps the raw bundle handle supplied by Parcel.
  ///
  /// # Safety
  /// `raw` and `options` must be the handles supplied to the package callback.
  pub(crate) unsafe fn from_raw(raw: ffi::Bundle, options: ffi::Options) -> Self {
    Self {
      raw,
      options,
      lifetime: PhantomData,
    }
  }

  pub fn asset_type(&self) -> String {
    let mut buf = Buffer::default();
    unsafe { host!(bundle_get_type)(&mut buf, self.raw) };
    buf.to_string().unwrap_or_default()
  }

  pub fn target(&'a self) -> Target<'a> {
    Target {
      raw: unsafe { host!(bundle_get_target)(self.raw) },
      options: self.options,
      lifetime: PhantomData,
    }
  }

  pub fn bundle_behavior(&self) -> BundleBehavior {
    unsafe { host!(bundle_get_bundle_behavior)(self.raw) }
  }

  pub fn flags(&self) -> BundleFlags {
    unsafe { host!(bundle_get_flags)(self.raw) }
  }

  pub fn has_flag(&self, flag: BundleFlags) -> bool {
    self.flags().contains(flag)
  }

  pub fn dist_path(&self) -> Option<PathBuf> {
    let mut buf = Buffer::default();
    unsafe { host!(bundle_get_dist_path)(&mut buf, self.raw) };
    buf.to_string().map(PathBuf::from)
  }

  pub fn asset_count(&self) -> usize {
    unsafe { host!(bundle_get_asset_count)(self.raw) }
  }

  pub fn asset(&self, index: usize) -> Option<AssetIndex> {
    let asset = unsafe { host!(bundle_get_asset)(self.raw, index) };
    (asset != ffi::PARCEL_INVALID_ASSET_INDEX).then_some(asset)
  }

  pub fn assets(&self) -> impl Iterator<Item = AssetIndex> + '_ {
    (0..self.asset_count()).filter_map(|index| self.asset(index))
  }

  pub fn entry_asset_count(&self) -> usize {
    unsafe { host!(bundle_get_entry_asset_count)(self.raw) }
  }

  pub fn entry_asset(&self, index: usize) -> Option<AssetIndex> {
    let asset = unsafe { host!(bundle_get_entry_asset)(self.raw, index) };
    (asset != ffi::PARCEL_INVALID_ASSET_INDEX).then_some(asset)
  }

  pub fn entry_assets(&self) -> impl Iterator<Item = AssetIndex> + '_ {
    (0..self.entry_asset_count()).filter_map(|index| self.entry_asset(index))
  }

  pub fn main_entry_asset(&self) -> Option<AssetIndex> {
    let asset = unsafe { host!(bundle_get_main_entry_asset)(self.raw) };
    (asset != ffi::PARCEL_INVALID_ASSET_INDEX).then_some(asset)
  }

  pub fn name(&self) -> Option<String> {
    let mut buf = Buffer::default();
    unsafe { host!(bundle_get_name)(&mut buf, self.raw) };
    buf.to_string()
  }

  pub fn absolute_url(&self) -> Option<String> {
    let mut buf = Buffer::default();
    unsafe { host!(bundle_get_absolute_url)(&mut buf, self.raw) };
    buf.to_string()
  }

  pub fn relative_url(&self, from: &Bundle) -> Option<String> {
    let mut buf = Buffer::default();
    unsafe { host!(bundle_get_relative_url)(&mut buf, self.raw, from.raw) };
    buf.to_string()
  }

  pub fn relative_specifier(&self, from: &Bundle) -> Option<String> {
    let mut buf = Buffer::default();
    unsafe { host!(bundle_get_relative_specifier)(&mut buf, self.raw, from.raw) };
    buf.to_string()
  }

  /// A dist-relative name that doesn't change with the bundle's content. Runtimes resolve it to the
  /// final name through a manifest, so accessing it is not a bundle dependency.
  pub fn stable_key(&self) -> Option<String> {
    let mut buf = Buffer::default();
    unsafe { host!(bundle_get_stable_key)(&mut buf, self.raw) };
    buf.to_string()
  }

  /// The string a namer must include exactly once in the file name of a bundle that may be
  /// content hashed.
  pub fn hash_reference(&self) -> String {
    let mut buf = Buffer::default();
    unsafe { host!(bundle_get_hash_reference)(&mut buf, self.raw) };
    buf.to_string().unwrap_or_default()
  }
}

// ── Target ─────────────────────────────────────────────────────────────────

/// Read-only view of the build target associated with an asset.
///
/// Obtain via [`Asset::target`].
pub struct Target<'a> {
  raw: u64,
  options: u64,
  lifetime: PhantomData<&'a ()>,
}

impl<'a> Target<'a> {
  /// Returns the target execution environment.
  pub fn environment(&self) -> Environment {
    unsafe { host!(target_get_environment)(self.raw) }
  }

  /// Returns the conditions packages' `exports` are resolved with, besides the environment's.
  /// Empty when Parcel is too old to know.
  pub fn conditions(&self) -> Conditions {
    Conditions {
      flags: host_opt!(target_get_conditions)
        .map_or(ExportsConditions::empty(), |get| unsafe { get(self.raw) }),
      custom: Conditions::read_custom(
        host_opt!(target_get_custom_condition_count),
        host_opt!(target_get_custom_condition),
        self.raw,
      ),
    }
  }

  /// Returns the output module format.
  pub fn output_format(&self) -> OutputFormat {
    unsafe { host!(target_get_output_format)(self.raw) }
  }

  /// Returns the source type (module or script).
  pub fn source_type(&self) -> SourceType {
    unsafe { host!(target_get_source_type)(self.raw) }
  }

  /// Returns the environment flags bitfield.
  pub fn env_flags(&self) -> EnvironmentFlags {
    unsafe { host!(target_get_env_flags)(self.raw) }
  }

  /// Returns the public URL (e.g. `"/"` or `"https://cdn.example.com/"`).
  pub fn public_url(&self) -> String {
    let mut buf = Buffer::default();
    unsafe { host!(target_get_public_url)(&mut buf, self.raw) };
    buf.to_string().unwrap_or_default()
  }

  /// Returns the absolute path of the dist directory.
  pub fn dist_dir(&self) -> PathBuf {
    let mut buf = Buffer::default();
    unsafe { host!(target_get_dist_dir)(&mut buf, self.raw, self.options) };
    PathBuf::from(buf.to_string().unwrap_or_default())
  }

  /// Returns the minimum engine versions the target supports.
  pub fn engines(&self) -> Engines {
    let raw = with_sized(|engines: &mut ffi::Engines| {
      unsafe { host!(target_get_engines)(engines, self.raw) };
      *engines
    });
    Engines::from(raw)
  }
}

/// The minimum engine versions a [`Target`] supports. `None` for an engine
/// the target does not specify.
#[non_exhaustive]
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Engines {
  pub browsers: Browsers,
  pub electron: Option<Version>,
  pub node: Option<Version>,
  pub parcel: Option<Version>,
}

/// The minimum browser versions a [`Target`] supports, resolved from its
/// browserslist query.
#[non_exhaustive]
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Browsers {
  pub android: Option<Version>,
  pub chrome: Option<Version>,
  pub edge: Option<Version>,
  pub firefox: Option<Version>,
  pub ie: Option<Version>,
  pub ios_saf: Option<Version>,
  pub opera: Option<Version>,
  pub safari: Option<Version>,
  pub samsung: Option<Version>,
}

impl From<ffi::Engines> for Engines {
  fn from(raw: ffi::Engines) -> Self {
    Engines {
      browsers: Browsers {
        android: Version::from_raw(raw.android),
        chrome: Version::from_raw(raw.chrome),
        edge: Version::from_raw(raw.edge),
        firefox: Version::from_raw(raw.firefox),
        ie: Version::from_raw(raw.ie),
        ios_saf: Version::from_raw(raw.ios_saf),
        opera: Version::from_raw(raw.opera),
        safari: Version::from_raw(raw.safari),
        samsung: Version::from_raw(raw.samsung),
      },
      electron: Version::from_raw(raw.electron),
      node: Version::from_raw(raw.node),
      parcel: Version::from_raw(raw.parcel),
    }
  }
}

/// A `major.minor` engine version. Versions order by major, then minor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
  pub major: u8,
  pub minor: u8,
}

impl Version {
  /// Unpacks a version from the ABI's `major << 8 | minor`, where zero means unset.
  fn from_raw(raw: u16) -> Option<Self> {
    (raw != 0).then_some(Version {
      major: (raw >> 8) as u8,
      minor: (raw & 0xff) as u8,
    })
  }
}

impl std::fmt::Display for Version {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "{}.{}", self.major, self.minor)
  }
}

// ── Dependency ─────────────────────────────────────────────────────────────

/// Read-only view of a Parcel dependency.
///
/// Passed to [`Plugin::resolve`] and returned by [`AssetRef::dependency`].
pub struct Dependency<'a> {
  raw: u64,
  options: u64,
  lifetime: PhantomData<&'a ()>,
}

impl<'a> Dependency<'a> {
  /// Wraps the raw dependency handle supplied by Parcel.
  ///
  /// # Safety
  /// `raw` must be the pointer supplied by Parcel and `options` must be the
  /// opaque options handle supplied alongside it.
  pub(crate) unsafe fn from_raw(raw: u64, options: u64) -> Self {
    Dependency {
      raw,
      options,
      lifetime: PhantomData,
    }
  }

  /// Returns the raw specifier string (e.g. `"custom:greeting"`).
  pub fn specifier(&self) -> String {
    let mut buf = Buffer::default();
    unsafe { host!(dep_get_specifier)(&mut buf, self.raw) };
    buf.to_string().unwrap_or_default()
  }

  /// Returns the specifier type.
  pub fn specifier_type(&self) -> SpecifierType {
    unsafe { host!(dep_get_specifier_type)(self.raw) }
  }

  /// Returns the dependency priority.
  pub fn priority(&self) -> Priority {
    unsafe { host!(dep_get_priority)(self.raw) }
  }

  /// Returns the bundle behavior.
  pub fn bundle_behavior(&self) -> BundleBehavior {
    unsafe { host!(dep_get_bundle_behavior)(self.raw) }
  }

  /// Returns the raw `DependencyFlags` bitfield.
  pub fn flags(&self) -> DependencyFlags {
    unsafe { host!(dep_get_flags)(self.raw) }
  }

  /// Returns the package `exports` and `imports` conditions the dependency is resolved with,
  /// besides the target's. Custom ones are empty when Parcel is too old to report them.
  pub fn conditions(&self) -> Conditions {
    Conditions {
      flags: unsafe { host!(dep_get_conditions)(self.raw) },
      custom: Conditions::read_custom(
        host_opt!(dep_get_custom_condition_count),
        host_opt!(dep_get_custom_condition),
        self.raw,
      ),
    }
  }

  /// Returns how the importing asset uses the resolved one.
  pub fn import_type(&self) -> ImportType {
    unsafe { host!(dep_get_import_type)(self.raw) }
  }

  /// Returns the absolute path of the file that contains this import, if it
  /// came from one.
  pub fn source_path(&self) -> Option<PathBuf> {
    let mut buf = Buffer::default();
    unsafe { host!(dep_get_source_path)(&mut buf, self.raw, self.options) };
    buf.to_string().map(PathBuf::from)
  }

  /// Returns the path to resolve the specifier from: the one set explicitly,
  /// or else the file that contains the import.
  pub fn resolve_from(&self) -> Option<PathBuf> {
    let mut buf = Buffer::default();
    unsafe { host!(dep_get_resolve_from)(&mut buf, self.raw, self.options) };
    buf.to_string().map(PathBuf::from)
  }

  /// Returns the target configuration for this dependency.
  pub fn target(&'a self) -> Target<'a> {
    Target {
      raw: unsafe { host!(dep_get_target)(self.raw) },
      options: self.options,
      lifetime: PhantomData,
    }
  }
}

// ── ResolveResult ──────────────────────────────────────────────────────────

/// The outcome of resolving a dependency.
///
/// Non-exhaustive, as is [`Resolved`](Self::Resolved): match with a catch-all,
/// and build one with [`ResolveResult::file`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ResolveResult {
  /// Not resolved: continue to the next resolver.
  #[default]
  None,
  /// Resolve to an absolute file path, optionally using a transformer pipeline.
  #[non_exhaustive]
  Resolved {
    file_path: PathBuf,
    pipeline: Option<String>,
    /// The asset's contents, for a module the resolver generates. `None` reads `file_path`.
    code: Option<Vec<u8>>,
    /// Tags for the asset, set with [`ResolveResult::with_tag`].
    tags: Vec<Tag>,
    /// Whether [`Plugin::load`] generates the asset's contents, as [`ResolveResult::load`] sets.
    load: bool,
  },
  /// Treat the dependency as external (not bundled).
  External,
  /// Exclude the dependency from the bundle.
  Excluded,
  /// A module this plugin generates once the bundle graph is complete ([`Plugin::generate`]), e.g.
  /// one listing assets a framework found in it. There's no file. Only for application targets.
  Generated,
}

impl ResolveResult {
  /// Resolves to the file at the absolute `path`.
  pub fn file(path: impl Into<PathBuf>) -> Self {
    ResolveResult::Resolved {
      file_path: path.into(),
      pipeline: None,
      code: None,
      tags: Vec::new(),
      load: false,
    }
  }

  /// Resolves to a virtual module at the absolute `path`, whose contents this resolver generates
  /// with [`Plugin::load`] when the asset is transformed. The path only names it, as with
  /// [`with_code`](Self::with_code): Parcel takes its type from the extension and resolves
  /// relative imports in it from its directory, but never reads it, so the file need not exist.
  ///
  /// Unlike `with_code`, the contents are generated once however many dependencies resolve to the
  /// module, and the files `load` reads invalidate only the module, rather than the modules that
  /// import it. Prefer it for a module that's costly to generate or reads files.
  pub fn load(path: impl Into<PathBuf>) -> Self {
    let mut result = ResolveResult::file(path);
    if let ResolveResult::Resolved { load, .. } = &mut result {
      *load = true;
    }
    result
  }

  /// Tags the resolved asset with `tag`, e.g. to mark a module the resolver generates for a
  /// linker to find in the bundle graph. See [`Tag`]. Only meaningful for a file; any other
  /// result is returned unchanged.
  pub fn with_tag(mut self, tag: Tag) -> Self {
    if let ResolveResult::Resolved { tags, .. } = &mut self
      && !tags.contains(&tag)
    {
      tags.push(tag);
    }
    self
  }

  /// Makes the resolved asset a module the resolver generates, whose contents are `code`. Its
  /// path then only names it: Parcel takes its type from the extension and resolves relative
  /// imports in it from its directory, but never reads it, so the file need not exist. Only
  /// meaningful for a file; any other result is returned unchanged. Replaces
  /// [`load`](Self::load).
  pub fn with_code(mut self, contents: impl Into<Vec<u8>>) -> Self {
    if let ResolveResult::Resolved { code, load, .. } = &mut self {
      *code = Some(contents.into());
      *load = false;
    }
    self
  }

  /// Transforms the resolved file with the named `pipeline`. Only meaningful for
  /// a file; any other result is returned unchanged.
  pub fn with_pipeline(mut self, name: impl Into<String>) -> Self {
    if let ResolveResult::Resolved { pipeline, .. } = &mut self {
      *pipeline = Some(name.into());
    }
    self
  }

  /// Writes this result into the [`ffi::ResolveResult`] Parcel allocated, field
  /// by field, leaving its `size` alone. Fails for a path Parcel cannot
  /// represent.
  ///
  /// # Safety
  ///
  /// `raw` must be the zeroed result Parcel passed to `parcel_plugin_resolve`.
  pub(crate) unsafe fn write_to_raw(self, raw: *mut ffi::ResolveResult) -> Result<(), Diagnostic> {
    // Through field places rather than a `&mut` to the whole struct, which would
    // claim more than Parcel allocated once this SDK's struct outgrows it.
    unsafe {
      match self {
        ResolveResult::None => (*raw).resolution_type = ffi::ResolutionType::None,
        ResolveResult::Resolved {
          file_path,
          pipeline,
          code,
          tags,
          load,
        } => {
          // Checked first, so an error leaves nothing written for Parcel to free.
          let has_load =
            (*raw).size >= std::mem::offset_of!(ffi::ResolveResult, load) + size_of::<bool>();
          if load && !has_load {
            return Err(Diagnostic::new(
              "This version of Parcel does not support resolvers that load virtual modules",
            ));
          }
          let has_code = (*raw).size
            >= std::mem::offset_of!(ffi::ResolveResult, code) + size_of::<ffi::Buffer>();
          if code.is_some() && !has_code {
            return Err(Diagnostic::new(
              "This version of Parcel does not support resolvers that generate code",
            ));
          }
          let has_tags = (*raw).size
            >= std::mem::offset_of!(ffi::ResolveResult, tags) + size_of::<ffi::Buffer>();
          if !tags.is_empty() && !has_tags {
            return Err(Diagnostic::new(
              "This version of Parcel does not support resolvers that tag assets",
            ));
          }
          let Some((bytes, is_utf8)) = resolved_path_bytes(&file_path) else {
            return Err(Diagnostic::new(format!(
              "Resolved to {}, which is not valid UTF-8",
              file_path.display()
            )));
          };
          (*raw).resolution_type = ffi::ResolutionType::FilePath;
          let write = if is_utf8 {
            host!(buffer_write_utf8)
          } else {
            host!(buffer_write)
          };
          write(&mut (*raw).file_path, bytes.as_ptr(), bytes.len());
          if let Some(pipeline) = pipeline {
            host!(buffer_write_utf8)(&mut (*raw).pipeline, pipeline.as_ptr(), pipeline.len());
          }
          if let Some(code) = code {
            host!(buffer_write)(&mut (*raw).code, code.as_ptr(), code.len());
            // An empty buffer is the same as none.
            if code.is_empty() {
              (*raw).has_code = true;
            }
          }
          if !tags.is_empty() {
            let ids: Vec<u8> = tags.iter().flat_map(Tag::id).collect();
            host!(buffer_write)(&mut (*raw).tags, ids.as_ptr(), ids.len());
          }
          if load {
            (*raw).load = true;
          }
        }
        ResolveResult::External => (*raw).resolution_type = ffi::ResolutionType::External,
        ResolveResult::Excluded => (*raw).resolution_type = ffi::ResolutionType::Excluded,
        ResolveResult::Generated => (*raw).resolution_type = ffi::ResolutionType::Generated,
      }
    }
    Ok(())
  }
}

// ── Plugin trait ──────────────────────────────────────────────────────────

/// The single trait to implement for any Parcel plugin.
///
/// Override [`transform`] to act as a transformer, [`resolve`] to act as a
/// resolver, [`name`] to act as a namer, [`optimize`] to act as an optimizer, or
/// any of [`build_start`], [`build_success`], [`build_failure`] and [`log`] to
/// act as a reporter. The default implementations return an error, so Parcel
/// surfaces a clear message if a method is unexpectedly called, except the
/// reporter methods, which do nothing.
///
/// [`transform`]: Plugin::transform
/// [`resolve`]: Plugin::resolve
/// [`name`]: Plugin::name
/// [`optimize`]: Plugin::optimize
/// [`build_start`]: Plugin::build_start
/// [`build_success`]: Plugin::build_success
/// [`build_failure`]: Plugin::build_failure
/// [`log`]: Plugin::log
///
/// # Threading
///
/// Parcel calls one instance from many threads at once: transforms and resolves
/// run in parallel, as do optimizers, and log events reach [`log`] on
/// whichever thread logged them. That is why the trait requires `Send + Sync`;
/// keep any state that changes behind a `Mutex` or in atomics.
///
/// ```rust,ignore
/// use parcel_plugin::{Asset, Config, Diagnostic, Options, Plugin, register_plugin};
///
/// struct MyPlugin { prefix: String }
///
/// impl Plugin for MyPlugin {
///     fn new(config: &Config, _options: &Options) -> Result<Self, Diagnostic> {
///         // parse config.bytes(), e.g. via serde_json
///         Ok(MyPlugin { prefix: "hello".into() })
///     }
///     fn transform(&self, asset: &mut Asset, _options: &Options) -> Result<(), Diagnostic> {
///         asset.set_content(format!("{}: {}", self.prefix, asset.content()?));
///         Ok(())
///     }
/// }
///
/// register_plugin!(MyPlugin);
/// ```
pub trait Plugin: Sized + Send + Sync {
  /// Called once for each `.parcelrc` entry naming the plugin, which may name it
  /// more than once with different configs, before any other method. `config`
  /// is that entry's config, and where it came from.
  ///
  /// Files read through `options`, such as with [`Options::read_file`], are
  /// tracked: when one changes, Parcel starts over and calls `new` again, so
  /// read configuration files that way rather than with `std::fs`.
  fn new(config: &Config, options: &Options) -> Result<Self, Diagnostic>;

  /// Called once per asset that matches the plugin's configured glob.
  /// The default returns an error; override when acting as a transformer.
  fn transform(&self, _asset: &mut Asset, _options: &Options) -> Result<(), Diagnostic> {
    Err(Diagnostic::new("transform not implemented"))
  }

  /// Called for each dependency that reaches this resolver.
  /// The default returns an error; override when acting as a resolver.
  fn resolve(
    &self,
    _dep: &Dependency,
    _specifier: &str,
    _pipeline: Option<&str>,
    _options: &Options,
  ) -> Result<ResolveResult, Diagnostic> {
    Err(Diagnostic::new("resolve not implemented"))
  }

  /// Generates the contents of a virtual module this resolver resolved with
  /// [`ResolveResult::load`], when it's transformed, before its transformers: set them with
  /// [`Asset::set_content`] or [`Asset::set_content_with_map`]. Called once for the module,
  /// however many dependencies resolve to it. Its path, query, target and tags are those it was
  /// resolved with.
  ///
  /// Files read through `options` invalidate only this module: a change to one loads and
  /// transforms it again, without resolving the dependencies on it again.
  fn load(&self, _asset: &mut Asset, _options: &Options) -> Result<(), Diagnostic> {
    Err(Diagnostic::new("load not implemented"))
  }

  /// Resolves an entry the build was given, at the absolute `path` of a file or directory, to the
  /// entries to build, e.g. the project directory to a framework's server and browser entries,
  /// generating either when the project doesn't have its own. Return `None` to leave it to the
  /// next entry resolver. Files read through `options` are tracked: a change resolves the entries
  /// again. Override when acting as an entry resolver.
  fn resolve_entry(
    &self,
    _path: &Path,
    _options: &Options,
  ) -> Result<Option<Vec<EntryOptions>>, Diagnostic> {
    Ok(None)
  }

  /// Generates files from the finished build, e.g. a deployment platform's configuration naming the
  /// server's modules and the browser's assets. `entries` are all those
  /// [`resolve_entry`](Self::resolve_entry) returned, in order, for each path the build was given in
  /// turn. Called once per build, after every bundle is written, so bundle names are final. Parcel
  /// writes the files, skipping those whose contents didn't change, and deletes those a later build
  /// no longer generates. Files read through `options` are tracked: a change to one generates the
  /// files again. Override when acting as an entry resolver.
  fn generate_outputs(
    &self,
    _entries: &[BuiltEntry],
    _bundle_graph: &BundleGraph,
    _options: &Options,
  ) -> Result<Vec<OutputFile>, Diagnostic> {
    Ok(Vec::new())
  }

  /// Called for each bundle that needs a name. Return a path relative to the
  /// bundle target's dist directory, or `None` to continue to the next namer.
  fn name(
    &self,
    _bundle_graph: &BundleGraph,
    _bundle: &Bundle,
    _options: &Options,
  ) -> Result<Option<String>, Diagnostic> {
    Err(Diagnostic::new("name not implemented"))
  }

  /// Called for each bundle selected by the optimizer pipeline. `contents`
  /// contains the packaged bundle bytes, and `source_map` contains the current
  /// source map when one exists.
  fn optimize(
    &self,
    _bundle_graph: &BundleGraph,
    _bundle: &Bundle,
    _contents: &[u8],
    _source_map: Option<&[u8]>,
    _options: &Options,
  ) -> Result<OptimizeResult, Diagnostic> {
    Err(Diagnostic::new("optimize not implemented"))
  }

  /// Called when a build is about to start, once per build, including
  /// rebuilds. Override when acting as a reporter.
  ///
  /// Returning `Err` from any reporter method reports the diagnostic and moves
  /// on: a reporter cannot fail the build.
  fn build_start(&self, _options: &Options) -> Result<(), Diagnostic> {
    Ok(())
  }

  /// Called when a build finished and wrote its output. Override when acting
  /// as a reporter.
  fn build_success(&self, _event: &BuildSuccess, _options: &Options) -> Result<(), Diagnostic> {
    Ok(())
  }

  /// Called when a build failed. Override when acting as a reporter.
  fn build_failure(&self, _event: &BuildFailure, _options: &Options) -> Result<(), Diagnostic> {
    Ok(())
  }

  /// Called for each message Parcel or another plugin logs. Override when
  /// acting as a reporter.
  fn log(&self, _event: &Log, _options: &Options) -> Result<(), Diagnostic> {
    Ok(())
  }

  /// Called once the application bundle graph is complete, for each dependency that
  /// resolves to an asset, in parallel. Return the module the importer sees in place of what it
  /// resolved to, or `None` to leave the dependency to the next linker. The module replaces all of
  /// the symbols the dependency requests (see [`BundleGraph::dependency_symbols`]). Override when
  /// acting as a linker, and return quickly for dependencies the linker doesn't handle.
  fn link(
    &self,
    _dependency: &LinkDependency,
    _bundle_graph: &BundleGraph,
    _options: &Options,
  ) -> Result<Option<GeneratedModule>, Diagnostic> {
    Ok(None)
  }

  /// Called once the application bundle graph is complete, for each dependency that
  /// this plugin resolved as [`ResolveResult::Generated`], in parallel. Return the module the
  /// importer sees, generated from the bundle graph. It's an error to return `None`. Override when
  /// acting as a resolver that resolves dependencies that way.
  fn generate(
    &self,
    _dependency: &GenerateDependency,
    _bundle_graph: &BundleGraph,
    _options: &Options,
  ) -> Result<Option<GeneratedModule>, Diagnostic> {
    Ok(None)
  }

  /// Called for each application bundle once the bundle graph is complete. Return a module that runs
  /// when the bundle starts, before its entries, or `None`. Override when acting as a linker.
  fn link_entry(
    &self,
    _bundle: BundleIndex,
    _bundle_graph: &BundleGraph,
    _options: &Options,
  ) -> Result<Option<GeneratedModule>, Diagnostic> {
    Ok(None)
  }
}

// ── register_plugin! macro ────────────────────────────────────────────────

/// Generates all twelve ABI exports for a type that implements [`Plugin`]:
/// `parcel_plugin_init2`, `parcel_plugin_deinit`, `parcel_plugin_transform`,
/// `parcel_plugin_resolve`, `parcel_plugin_load`, `parcel_plugin_resolve_entry`, `parcel_plugin_generate_outputs`, `parcel_plugin_name`, `parcel_plugin_optimize`,
/// `parcel_plugin_report`, `parcel_plugin_link`, `parcel_plugin_generate`, and
/// `parcel_plugin_link_entry`.
///
/// ```rust,ignore
/// register_plugin!(MyPlugin);
/// ```
///
/// `parcel_plugin_init2` calls [`Plugin::new`] and boxes the result as the
/// per-entry state pointer, and `parcel_plugin_deinit` drops the box. The other
/// ten borrow it as `&MyPlugin` and call the corresponding trait method. Each
/// catches panics, reporting them as diagnostics rather than unwinding into
/// Parcel.
#[macro_export]
macro_rules! register_plugin {
  ($type:ty) => {
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn parcel_plugin_link(
      bundle_graph: u64,
      dependency: *const ::core::ffi::c_void,
      options: u64,
      result: *mut ::core::ffi::c_void,
      state: *mut ::core::ffi::c_void,
      diagnostic: *mut ::core::ffi::c_void,
    ) {
      unsafe {
        $crate::__private::link::<$type>(
          bundle_graph,
          dependency,
          options,
          result,
          state,
          diagnostic,
        )
      }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn parcel_plugin_generate(
      bundle_graph: u64,
      dependency: *const ::core::ffi::c_void,
      options: u64,
      result: *mut ::core::ffi::c_void,
      state: *mut ::core::ffi::c_void,
      diagnostic: *mut ::core::ffi::c_void,
    ) {
      unsafe {
        $crate::__private::generate::<$type>(
          bundle_graph,
          dependency,
          options,
          result,
          state,
          diagnostic,
        )
      }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn parcel_plugin_link_entry(
      bundle_graph: u64,
      bundle: usize,
      options: u64,
      result: *mut ::core::ffi::c_void,
      state: *mut ::core::ffi::c_void,
      diagnostic: *mut ::core::ffi::c_void,
    ) {
      unsafe {
        $crate::__private::link_entry::<$type>(
          bundle_graph,
          bundle,
          options,
          result,
          state,
          diagnostic,
        )
      }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn parcel_plugin_init2(
      args: *const ::core::ffi::c_void,
      state: *mut *mut ::core::ffi::c_void,
      diagnostic: *mut ::core::ffi::c_void,
    ) -> u8 {
      unsafe { $crate::__private::init::<$type>(args, state, diagnostic) }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn parcel_plugin_deinit(state: *mut ::core::ffi::c_void) {
      unsafe { $crate::__private::deinit::<$type>(state) }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn parcel_plugin_transform(
      asset: u64,
      options: u64,
      state: *mut ::core::ffi::c_void,
      diagnostic: *mut ::core::ffi::c_void,
    ) {
      unsafe { $crate::__private::transform::<$type>(asset, options, state, diagnostic) }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn parcel_plugin_resolve(
      dependency: u64,
      specifier: *const u8,
      specifier_len: usize,
      pipeline: *const u8,
      pipeline_len: usize,
      options: u64,
      result: *mut ::core::ffi::c_void,
      state: *mut ::core::ffi::c_void,
      diagnostic: *mut ::core::ffi::c_void,
    ) {
      unsafe {
        $crate::__private::resolve::<$type>(
          dependency,
          specifier,
          specifier_len,
          pipeline,
          pipeline_len,
          options,
          result,
          state,
          diagnostic,
        )
      }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn parcel_plugin_load(
      args: *const ::core::ffi::c_void,
      state: *mut ::core::ffi::c_void,
      diagnostic: *mut ::core::ffi::c_void,
    ) {
      unsafe { $crate::__private::load::<$type>(args, state, diagnostic) }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn parcel_plugin_resolve_entry(
      path: *const u8,
      path_len: usize,
      options: u64,
      entries: u64,
      state: *mut ::core::ffi::c_void,
      diagnostic: *mut ::core::ffi::c_void,
    ) -> bool {
      unsafe {
        $crate::__private::resolve_entry::<$type>(
          path, path_len, options, entries, state, diagnostic,
        )
      }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn parcel_plugin_generate_outputs(
      entries: *const ::core::ffi::c_void,
      entries_len: usize,
      bundle_graph: u64,
      options: u64,
      outputs: u64,
      state: *mut ::core::ffi::c_void,
      diagnostic: *mut ::core::ffi::c_void,
    ) {
      unsafe {
        $crate::__private::generate_outputs::<$type>(
          entries,
          entries_len,
          bundle_graph,
          options,
          outputs,
          state,
          diagnostic,
        )
      }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn parcel_plugin_name(
      bundle_graph: u64,
      bundle: u64,
      options: u64,
      name: *mut ::core::ffi::c_void,
      state: *mut ::core::ffi::c_void,
      diagnostic: *mut ::core::ffi::c_void,
    ) {
      unsafe {
        $crate::__private::name::<$type>(bundle_graph, bundle, options, name, state, diagnostic)
      }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn parcel_plugin_optimize(
      bundle_graph: u64,
      bundle: u64,
      contents: *const u8,
      contents_len: usize,
      source_map: *const u8,
      source_map_len: usize,
      options: u64,
      result: *mut ::core::ffi::c_void,
      state: *mut ::core::ffi::c_void,
      diagnostic: *mut ::core::ffi::c_void,
    ) {
      unsafe {
        $crate::__private::optimize::<$type>(
          bundle_graph,
          bundle,
          contents,
          contents_len,
          source_map,
          source_map_len,
          options,
          result,
          state,
          diagnostic,
        )
      }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn parcel_plugin_report(
      event: *const ::core::ffi::c_void,
      options: u64,
      state: *mut ::core::ffi::c_void,
      diagnostic: *mut ::core::ffi::c_void,
    ) {
      unsafe { $crate::__private::report::<$type>(event, options, state, diagnostic) }
    }
  };
}

/// What [`register_plugin!`] expands to calls. Not part of the SDK's API.
#[doc(hidden)]
pub mod __private {
  pub use crate::entry::*;
}

#[cfg(test)]
mod tests {
  use super::*;

  struct TestContent;

  impl AssetContent for TestContent {
    const TYPE_ID: [u8; 16] = type_id!("TestContent");

    fn read(&self) -> Result<ContentBuffer, Diagnostic> {
      Ok(ContentBuffer::Bytes(Vec::new()))
    }

    fn package(
      &self,
      _bundle_graph: &BundleGraph,
      _bundle: &Bundle,
      _options: &Options,
    ) -> Result<ContentBuffer, Diagnostic> {
      Ok(ContentBuffer::Bytes(Vec::new()))
    }
  }

  #[test]
  fn flags_set_and_clear() {
    let mut flags = AssetFlags::empty();
    assert!(flags.is_empty());
    assert_eq!(flags, AssetFlags::default());

    flags.insert(AssetFlags::IS_SOURCE | AssetFlags::SIDE_EFFECTS);
    assert!(flags.contains(AssetFlags::IS_SOURCE | AssetFlags::SIDE_EFFECTS));

    flags.remove(AssetFlags::SIDE_EFFECTS);
    assert!(flags.contains(AssetFlags::IS_SOURCE));
    assert!(!flags.contains(AssetFlags::SIDE_EFFECTS));

    flags.set(AssetFlags::IS_ESM, true);
    flags.set(AssetFlags::IS_SOURCE, false);
    assert_eq!(flags, AssetFlags::IS_ESM);
    assert!(!(!AssetFlags::IS_ESM).contains(AssetFlags::IS_ESM));
  }

  #[test]
  fn code_frames_of_files_can_show_other_code() {
    let frame = CodeFrame::file("/a.js")
      .with_code("let a = 1;")
      .with_highlight(CodeHighlight::at(1, 5));
    assert_eq!(frame.file_path.as_deref(), Some("/a.js"));
    assert_eq!(frame.code.as_deref(), Some("let a = 1;"));
    assert_eq!(frame.url, None);
    assert_eq!(frame.highlights.len(), 1);
  }

  #[cfg(unix)]
  #[test]
  fn config_paths_resolve_against_the_parcelrc() {
    let config = Config::new(b"", Path::new("/project/config/.parcelrc"));
    let resolve = |path: &str| config.resolve_path(path);
    assert_eq!(
      resolve("./banner.txt"),
      Path::new("/project/config/banner.txt")
    );
    assert_eq!(
      resolve("banner.txt"),
      Path::new("/project/config/banner.txt")
    );
    assert_eq!(
      resolve("../src/./a b.txt"),
      Path::new("/project/src/a b.txt")
    );
    assert_eq!(
      resolve("/elsewhere/../banner.txt"),
      Path::new("/banner.txt")
    );
    assert_eq!(resolve("/a/../../b"), Path::new("/b"));
  }

  #[test]
  fn engines_unpack_versions() {
    let engines = Engines::from(ffi::Engines {
      size: size_of::<ffi::Engines>(),
      chrome: 100 << 8,
      safari: 15 << 8 | 4,
      node: 18 << 8 | 2,
      ..unsafe { std::mem::zeroed() }
    });
    assert_eq!(
      engines.browsers.chrome,
      Some(Version {
        major: 100,
        minor: 0
      })
    );
    assert_eq!(engines.browsers.safari.unwrap().to_string(), "15.4");
    assert_eq!(engines.browsers.firefox, None);
    assert_eq!(engines.electron, None);
    assert!(
      engines.node.unwrap()
        > Version {
          major: 16,
          minor: 9
        }
    );
    assert!(
      engines.node.unwrap()
        < Version {
          major: 18,
          minor: 3
        }
    );
  }

  #[test]
  fn builders_set_what_they_name() {
    let dep = DependencyOptions::new("./a.css")
      .priority(Priority::Lazy)
      .conditions(ExportsConditions::SASS)
      .conditions(ExportsConditions::STYLE)
      .custom_condition("my-framework")
      .import_type(ImportType::StyleSheet);
    assert_eq!(dep.specifier, "./a.css");
    assert_eq!(dep.priority, Priority::Lazy);
    assert!(
      dep
        .conditions
        .contains(ExportsConditions::SASS | ExportsConditions::STYLE)
    );
    assert_eq!(dep.conditions.custom, ["my-framework"]);
    dep.with_raw(|raw| {
      let raw = unsafe { &*raw };
      let custom =
        unsafe { std::slice::from_raw_parts(raw.custom_conditions, raw.custom_conditions_len) };
      let name = unsafe { std::slice::from_raw_parts(custom[0].name, custom[0].name_len) };
      assert_eq!((custom.len(), name), (1, &b"my-framework"[..]));
    });
    assert_eq!(dep.import_type, ImportType::StyleSheet);

    assert_eq!(
      ResolveResult::file("/a.js").with_pipeline("url"),
      ResolveResult::Resolved {
        file_path: "/a.js".into(),
        pipeline: Some("url".into()),
        code: None,
        tags: Vec::new(),
        load: false,
      }
    );
    assert_eq!(
      ResolveResult::load("/a.js"),
      ResolveResult::Resolved {
        file_path: "/a.js".into(),
        pipeline: None,
        code: None,
        tags: Vec::new(),
        load: true,
      }
    );
    // Code replaces loading.
    assert_eq!(
      ResolveResult::load("/a.js").with_code("x"),
      ResolveResult::file("/a.js").with_code("x")
    );
    // Only a file has a pipeline.
    assert_eq!(
      ResolveResult::External.with_pipeline("url"),
      ResolveResult::External
    );
  }

  #[test]
  fn content_type_id_derivation_is_stable() {
    // Golden value. If this assertion ever fails, the id derivation changed,
    // which invalidates every user's cache and changes their bundle ids.
    assert_eq!(
      TestContent::TYPE_ID,
      [
        0xd8, 0x71, 0x00, 0x6b, 0x60, 0x16, 0x0e, 0x55, 0xaf, 0xdc, 0xbb, 0x06, 0x0b, 0x0d, 0xb0,
        0xd2,
      ]
    );
  }
}
