//! What an entry resolver resolves an entry the build was given to.

use std::path::{Path, PathBuf};

use crate::{
  BundleIndex, Conditions, Diagnostic, Engines, Environment, ExportsConditions, OutputFormat,
  SourceType, Version, ffi, with_sized,
};

/// The target of an entry an entry resolver returns. Whatever is left `None` is filled in as for
/// any entry: the output format from the entry's extension and its package.json `type`, the engines
/// from the package.json, and the dist dir, public URL and optimization from the build's options
/// (see [`Options::dist_dir`](crate::Options::dist_dir) and so on).
///
/// ```rust,ignore
/// let target = TargetOptions::new(Environment::Node).include_node_modules(true);
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct TargetOptions {
  pub environment: Environment,
  pub output_format: Option<OutputFormat>,
  pub source_type: Option<SourceType>,
  /// The minimum engine versions. `Some(Engines::default())` for none.
  pub engines: Option<Engines>,
  /// An absolute path.
  pub dist_dir: Option<PathBuf>,
  pub public_url: Option<String>,
  /// Whether to bundle packages from node_modules, rather than leave them to be imported at
  /// runtime.
  pub include_node_modules: Option<bool>,
  pub should_optimize: Option<bool>,
  /// Globals replaced by expressions: see [`TargetOptions::define`].
  pub defines: Option<Vec<(String, String)>>,
  /// Conditions to resolve packages' `exports` with: see [`TargetOptions::conditions`].
  pub conditions: Option<Conditions>,
  pub is_library: bool,
  /// Whether servers run the code too: see [`TargetOptions::isomorphic`].
  pub is_isomorphic: bool,
  /// The targets of other environments the entry's code switches to: see
  /// [`TargetOptions::environment_target`].
  pub environments: Vec<TargetOptions>,
}

impl Default for TargetOptions {
  fn default() -> Self {
    TargetOptions::new(Environment::Browser)
  }
}

impl TargetOptions {
  /// A target for `environment`, with every other option left to its default.
  pub fn new(environment: Environment) -> Self {
    TargetOptions {
      environment,
      output_format: None,
      source_type: None,
      engines: None,
      dist_dir: None,
      public_url: None,
      include_node_modules: None,
      should_optimize: None,
      defines: None,
      conditions: None,
      is_library: false,
      is_isomorphic: false,
      environments: Vec::new(),
    }
  }

  pub fn output_format(mut self, output_format: OutputFormat) -> Self {
    self.output_format = Some(output_format);
    self
  }

  pub fn source_type(mut self, source_type: SourceType) -> Self {
    self.source_type = Some(source_type);
    self
  }

  pub fn engines(mut self, engines: Engines) -> Self {
    self.engines = Some(engines);
    self
  }

  pub fn dist_dir(mut self, dist_dir: impl Into<PathBuf>) -> Self {
    self.dist_dir = Some(dist_dir.into());
    self
  }

  pub fn public_url(mut self, public_url: impl Into<String>) -> Self {
    self.public_url = Some(public_url.into());
    self
  }

  pub fn include_node_modules(mut self, include: bool) -> Self {
    self.include_node_modules = Some(include);
    self
  }

  pub fn should_optimize(mut self, should_optimize: bool) -> Self {
    self.should_optimize = Some(should_optimize);
    self
  }

  /// Replaces the global `name`, or a member path such as `process.env.API_URL` or
  /// `import.meta.env.API_URL`, in the target's code with `expression`, JavaScript source code:
  /// `.define("__DEV__", "false")`, or `.define("VERSION", "\"1.2.3\"")` for a
  /// string. Code for other environments derived from this target has them too, unless their own
  /// targets define their own.
  pub fn define(mut self, name: impl Into<String>, expression: impl Into<String>) -> Self {
    self
      .defines
      .get_or_insert_with(Vec::new)
      .push((name.into(), expression.into()));
    self
  }

  /// Resolves packages' `exports` with `conditions` too, besides the environment's,
  /// e.g. [`ExportsConditions::REACT_SERVER`]. Code for other environments of the same kind
  /// (server or browser) derived from this target has them too, unless their own targets set their
  /// own.
  pub fn conditions(mut self, conditions: ExportsConditions) -> Self {
    self
      .conditions
      .get_or_insert_with(Conditions::default)
      .flags
      .insert(conditions);
    self
  }

  /// Resolves packages' `exports` with the condition `name`, which has no flag, too: see
  /// [`TargetOptions::conditions`].
  pub fn custom_condition(mut self, name: impl Into<String>) -> Self {
    self
      .conditions
      .get_or_insert_with(Conditions::default)
      .custom
      .push(name.into());
    self
  }

  pub fn library(mut self) -> Self {
    self.is_library = true;
    self
  }

  /// Marks the code of a browser target as also running on servers, e.g. components a server
  /// renders to HTML. Server code can then import it with `env: 'browser'` and run it. An error
  /// for any other environment.
  pub fn isomorphic(mut self) -> Self {
    self.is_isomorphic = true;
    self
  }

  /// Configures the target of code the entry's code switches to `target.environment`, e.g. the
  /// browser target of a server entry's client components. What `target` leaves `None` is that of
  /// the target derived from this one (as for code switched to an environment that isn't
  /// configured), not filled in as for an entry. It can't be a library or configure environments
  /// of its own, nor configure this target's environment, or another one twice.
  ///
  /// ```rust,ignore
  /// let target = TargetOptions::new(Environment::Node)
  ///   .environment_target(TargetOptions::new(Environment::Browser).public_url("/static/"));
  /// ```
  pub fn environment_target(mut self, target: TargetOptions) -> Self {
    self.environments.push(target);
    self
  }

  fn with_raw<R>(&self, f: impl FnOnce(*const ffi::TargetOptions) -> R) -> Result<R, Diagnostic> {
    let mut environments = Vec::with_capacity(self.environments.len());
    with_raw_targets(&self.environments, &mut environments, |environments| {
      self.with_raw_one(environments, f)
    })?
  }

  /// Calls `f` with this target, configuring `environments`.
  fn with_raw_one<R>(
    &self,
    environments: &[ffi::TargetOptions],
    f: impl FnOnce(*const ffi::TargetOptions) -> R,
  ) -> Result<R, Diagnostic> {
    let dist_dir = self.dist_dir.as_deref().map(utf8_path).transpose()?;
    let engines = self.engines.as_ref().map(|engines| {
      with_sized(|raw: &mut ffi::Engines| {
        let browsers = &engines.browsers;
        raw.android = raw_version(browsers.android);
        raw.chrome = raw_version(browsers.chrome);
        raw.edge = raw_version(browsers.edge);
        raw.firefox = raw_version(browsers.firefox);
        raw.ie = raw_version(browsers.ie);
        raw.ios_saf = raw_version(browsers.ios_saf);
        raw.opera = raw_version(browsers.opera);
        raw.safari = raw_version(browsers.safari);
        raw.samsung = raw_version(browsers.samsung);
        raw.electron = raw_version(engines.electron);
        raw.node = raw_version(engines.node);
        raw.parcel = raw_version(engines.parcel);
        *raw
      })
    });
    let raw_defines = |defines: &[(String, String)]| -> Vec<ffi::TargetDefine> {
      defines
        .iter()
        .map(|(name, value)| ffi::TargetDefine {
          name: name.as_ptr(),
          name_len: name.len(),
          value: value.as_ptr(),
          value_len: value.len(),
        })
        .collect()
    };
    let defines = self.defines.as_deref().map(raw_defines);
    let custom_conditions = self.conditions.as_ref().map(Conditions::raw_custom);
    Ok(with_sized(|raw: &mut ffi::TargetOptions| {
      raw.environment = self.environment.0;
      if let Some(defines) = &defines {
        raw.flags |= ffi::TargetOptionFlags::DEFINES;
        raw.defines = defines.as_ptr();
        raw.defines_len = defines.len();
      }
      if let (Some(conditions), Some(custom)) = (&self.conditions, &custom_conditions) {
        raw.flags |= ffi::TargetOptionFlags::CONDITIONS;
        raw.conditions = conditions.flags;
        raw.custom_conditions = custom.as_ptr();
        raw.custom_conditions_len = custom.len();
      }
      if let Some(output_format) = self.output_format {
        raw.flags |= ffi::TargetOptionFlags::OUTPUT_FORMAT;
        raw.output_format = output_format;
      }
      if let Some(source_type) = self.source_type {
        raw.flags |= ffi::TargetOptionFlags::SOURCE_TYPE;
        raw.source_type = source_type;
      }
      if let Some(should_optimize) = self.should_optimize {
        raw.flags |= ffi::TargetOptionFlags::SHOULD_OPTIMIZE;
        raw.should_optimize = should_optimize;
      }
      if let Some(include) = self.include_node_modules {
        raw.flags |= ffi::TargetOptionFlags::INCLUDE_NODE_MODULES;
        raw.include_node_modules = include;
      }
      raw.is_library = self.is_library;
      raw.is_isomorphic = self.is_isomorphic;
      if let Some(engines) = &engines {
        raw.engines = engines;
      }
      if let Some(dist_dir) = dist_dir {
        raw.dist_dir = dist_dir.as_ptr();
        raw.dist_dir_len = dist_dir.len();
      }
      if let Some(public_url) = &self.public_url {
        // Non-null even when empty, as Rust's pointers are: an empty public URL is set, not left to
        // the default.
        raw.public_url = public_url.as_ptr();
        raw.public_url_len = public_url.len();
      }
      if !environments.is_empty() {
        raw.environments = environments.as_ptr();
        raw.environments_len = environments.len();
      }
      f(raw)
    }))
  }
}

/// Calls `f` with `targets` as raw structs, collected into `raw`. Each is made within the previous
/// one's call, so the data their pointers point to lives until `f` returns.
fn with_raw_targets<R>(
  targets: &[TargetOptions],
  raw: &mut Vec<ffi::TargetOptions>,
  f: impl FnOnce(&[ffi::TargetOptions]) -> R,
) -> Result<R, Diagnostic> {
  let Some((first, rest)) = targets.split_first() else {
    return Ok(f(raw));
  };
  if !first.environments.is_empty() {
    return Err(Diagnostic::new(
      "A target configured for another environment can't configure environments of its own",
    ));
  }
  first.with_raw_one(&[], |target| {
    raw.push(unsafe { *target });
    with_raw_targets(rest, raw, f)
  })?
}

/// An entry an entry resolver returns from [`Plugin::resolve_entry`](crate::Plugin::resolve_entry).
///
/// ```rust,ignore
/// let entry = EntryOptions::file(root.join("src/server.tsx"))
///   .target(TargetOptions::new(Environment::Node))
///   .code("export default () => 'hello';");
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct EntryOptions {
  file_path: PathBuf,
  target: TargetOptions,
  code: Option<String>,
  dist_entry: Option<PathBuf>,
}

impl EntryOptions {
  /// An entry for the file at the absolute `path`, for a browser target with every default.
  pub fn file(path: impl Into<PathBuf>) -> Self {
    EntryOptions {
      file_path: path.into(),
      target: TargetOptions::default(),
      code: None,
      dist_entry: None,
    }
  }

  pub fn target(mut self, target: TargetOptions) -> Self {
    self.target = target;
    self
  }

  /// Makes this an entry the plugin generates, e.g. a framework's default when the project doesn't
  /// have its own. Its file path then only names it: its type comes from the extension, and imports
  /// in it resolve from its directory, but the file need not exist.
  pub fn code(mut self, code: impl Into<String>) -> Self {
    self.code = Some(code.into());
    self
  }

  /// The absolute path to write the entry's bundle to, in place of a name a namer chooses.
  pub fn dist_entry(mut self, path: impl Into<PathBuf>) -> Self {
    self.dist_entry = Some(path.into());
    self
  }

  /// Adds the entry to `entries` during `parcel_plugin_resolve_entry`.
  pub(crate) fn add(&self, entries: ffi::Entries) -> Result<(), Diagnostic> {
    let file_path = utf8_path(&self.file_path)?;
    let dist_entry = self.dist_entry.as_deref().map(utf8_path).transpose()?;
    let added = self.target.with_raw(|target| {
      with_sized(|raw: &mut ffi::EntryOptions| {
        raw.file_path = file_path.as_ptr();
        raw.file_path_len = file_path.len();
        if let Some(code) = &self.code {
          raw.code = code.as_ptr();
          raw.code_len = code.len();
        }
        if let Some(dist_entry) = dist_entry {
          raw.dist_entry = dist_entry.as_ptr();
          raw.dist_entry_len = dist_entry.len();
        }
        raw.target = target;
        unsafe { crate::api::host!(entries_add)(entries, raw) }
      })
    })?;
    if !added {
      return Err(Diagnostic::new(format!(
        "Parcel could not add the entry {}: its paths must be absolute, and its target only use \
         options this version of Parcel supports",
        self.file_path.display()
      )));
    }
    Ok(())
  }
}

/// An entry the plugin resolved in [`Plugin::resolve_entry`](crate::Plugin::resolve_entry), once
/// it's built, for [`Plugin::generate_outputs`](crate::Plugin::generate_outputs).
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct BuiltEntry<'a> {
  /// The path the build was given, which the plugin resolved to the entry.
  pub path: &'a Path,
  /// The entry's bundle, for [`BundleGraph::bundle`](crate::BundleGraph::bundle).
  pub bundle: BundleIndex,
}

impl<'a> BuiltEntry<'a> {
  /// # Safety
  ///
  /// `raw` must be from the array Parcel passed, and `'a` must not outlive the call.
  pub(crate) unsafe fn from_raw(raw: &ffi::BuiltEntry) -> Result<Self, Diagnostic> {
    let path = unsafe { std::slice::from_raw_parts(raw.path, raw.path_len) };
    let path = std::str::from_utf8(path)
      .map_err(|_| Diagnostic::new("Parcel passed an entry path that is not valid UTF-8"))?;
    Ok(BuiltEntry {
      path: Path::new(path),
      bundle: raw.bundle,
    })
  }
}

/// A file an entry resolver generates from the finished build, in
/// [`Plugin::generate_outputs`](crate::Plugin::generate_outputs).
#[derive(Debug, Clone, PartialEq)]
pub struct OutputFile {
  /// The absolute path to write the file to.
  pub path: PathBuf,
  pub contents: Vec<u8>,
}

impl OutputFile {
  pub fn new(path: impl Into<PathBuf>, contents: impl Into<Vec<u8>>) -> Self {
    OutputFile {
      path: path.into(),
      contents: contents.into(),
    }
  }

  pub(crate) fn add(&self, outputs: ffi::Outputs) -> Result<(), Diagnostic> {
    let path = utf8_path(&self.path)?;
    let added = unsafe {
      crate::api::host!(outputs_add)(
        outputs,
        path.as_ptr(),
        path.len(),
        self.contents.as_ptr(),
        self.contents.len(),
      )
    };
    if !added {
      return Err(Diagnostic::new(format!(
        "Parcel could not write the generated file {}: its path must be absolute",
        self.path.display()
      )));
    }
    Ok(())
  }
}

fn utf8_path(path: &Path) -> Result<&str, Diagnostic> {
  path
    .to_str()
    .ok_or_else(|| Diagnostic::new(format!("{} is not valid UTF-8", path.display())))
}

fn raw_version(version: Option<Version>) -> u16 {
  version.map_or(0, |version| {
    (version.major as u16) << 8 | version.minor as u16
  })
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn targets_pass_the_targets_of_other_environments() {
    let target = TargetOptions::new(Environment::Node)
      .environment_target(TargetOptions::new(Environment::Browser).public_url("/static/"))
      .environment_target(TargetOptions::new(Environment::ReactServer));
    target
      .with_raw(|raw| {
        let raw = unsafe { &*raw };
        assert_eq!(raw.environment, Environment::Node.0);
        assert_eq!(raw.environments_len, 2);
        let others = unsafe { std::slice::from_raw_parts(raw.environments, 2) };
        assert_eq!(others[0].environment, Environment::Browser.0);
        assert_eq!(others[0].size, size_of::<ffi::TargetOptions>());
        let public_url =
          unsafe { std::slice::from_raw_parts(others[0].public_url, others[0].public_url_len) };
        assert_eq!(public_url, b"/static/");
        assert!(others[0].environments.is_null());
        assert_eq!(others[1].environment, Environment::ReactServer.0);
      })
      .unwrap();

    // Only the entry's target configures environments.
    let nested = TargetOptions::new(Environment::Node).environment_target(
      TargetOptions::new(Environment::Browser)
        .environment_target(TargetOptions::new(Environment::ReactServer)),
    );
    assert!(nested.with_raw(|_| ()).is_err());
  }

  #[test]
  fn targets_pass_their_defines() {
    let read = |define: &ffi::TargetDefine| unsafe {
      (
        std::str::from_utf8(std::slice::from_raw_parts(define.name, define.name_len)).unwrap(),
        std::str::from_utf8(std::slice::from_raw_parts(define.value, define.value_len)).unwrap(),
      )
    };
    TargetOptions::new(Environment::Browser)
      .define("__DEV__", "false")
      .define("import.meta.env.API", "\"/api\"")
      .with_raw(|raw| {
        let raw = unsafe { &*raw };
        assert_ne!(
          raw.flags & ffi::TargetOptionFlags::DEFINES,
          ffi::TargetOptionFlags(0)
        );
        let defines = unsafe { std::slice::from_raw_parts(raw.defines, raw.defines_len) };
        assert_eq!(
          defines.iter().map(read).collect::<Vec<_>>(),
          [("__DEV__", "false"), ("import.meta.env.API", "\"/api\"")]
        );
      })
      .unwrap();

    // Unset.
    TargetOptions::new(Environment::Browser)
      .with_raw(|raw| {
        let raw = unsafe { &*raw };
        assert_eq!(
          raw.flags & ffi::TargetOptionFlags::DEFINES,
          ffi::TargetOptionFlags(0)
        );
        assert!(raw.defines.is_null());
      })
      .unwrap();
  }

  #[test]
  fn targets_pass_their_conditions() {
    TargetOptions::new(Environment::Workerd)
      .conditions(ExportsConditions::REACT_SERVER)
      .custom_condition("my-framework")
      .with_raw(|raw| {
        let raw = unsafe { &*raw };
        let has = |flag| raw.flags & flag != ffi::TargetOptionFlags(0);
        assert!(has(ffi::TargetOptionFlags::CONDITIONS));
        assert_eq!(raw.conditions, ExportsConditions::REACT_SERVER);
        let custom =
          unsafe { std::slice::from_raw_parts(raw.custom_conditions, raw.custom_conditions_len) };
        let name = unsafe { std::slice::from_raw_parts(custom[0].name, custom[0].name_len) };
        assert_eq!((custom.len(), name), (1, &b"my-framework"[..]));
      })
      .unwrap();

    TargetOptions::new(Environment::Node)
      .with_raw(|raw| {
        let raw = unsafe { &*raw };
        assert_eq!(
          raw.flags & ffi::TargetOptionFlags::CONDITIONS,
          ffi::TargetOptionFlags(0)
        );
      })
      .unwrap();
  }
}
