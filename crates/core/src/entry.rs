use std::{
  collections::{HashMap, HashSet},
  path::{Component, Path, PathBuf},
  sync::Arc,
};

use serde_json::Value;

use crate::{
  AssetNodeIndex, AssetRequest, AssetType, BuildOptions, BundleGraph, Conditions, Content,
  DefaultTargetOptions, Defines, Diagnostic, DiagnosticList, Engines, EntryTargets, Environment,
  EnvironmentFlags, ExportsCondition, FileContent, FileKind, FileSystem, IncludeNodeModules,
  OutputFormat, ParcelOptions, PathId, SourceLocation, SourceType, SourceUrl, SubPath, Target,
  TargetConfig, Version, configured_environment, is_glob,
};

/// An entry point of the build: a module built for a target, whose bundle the build outputs.
#[derive(Debug, Clone)]
pub struct Entry {
  pub url: SourceUrl,
  pub target: Arc<Target>,
  /// The full dist path requested for this entry's bundle (e.g. from a package.json `main`
  /// field), used in place of a namer-generated name.
  pub dist_entry: Option<PathId>,
  /// The entry's contents, for an entry an entry resolver generates, e.g. a framework's default
  /// entry when the project doesn't have its own. Its `url` then only names it: its type comes
  /// from the extension, and imports in it resolve from its directory, but the file need not
  /// exist. `None` reads the file at `url`.
  pub content: Option<Arc<dyn Content>>,
  pub asset: Option<AssetNodeIndex>,
  pub loc: Option<SourceLocation>,
}

impl PartialEq for Entry {
  fn eq(&self, other: &Self) -> bool {
    self.url == other.url
      && self.target == other.target
      && self.dist_entry == other.dist_entry
      && match (&self.content, &other.content) {
        (Some(a), Some(b)) => a.eq(&**b),
        (None, None) => true,
        _ => false,
      }
      && self.asset == other.asset
      && self.loc == other.loc
  }
}

impl Eq for Entry {}

impl Entry {
  /// An entry for the file at `url`, built for `target`.
  pub fn file(url: SourceUrl, target: Arc<Target>) -> Entry {
    Entry {
      url,
      target,
      dist_entry: None,
      content: None,
      asset: None,
      loc: None,
    }
  }

  /// Makes this an entry whose contents are `content` rather than the file at its url. See
  /// [`Entry::content`].
  pub fn with_content(mut self, content: Arc<dyn Content>) -> Entry {
    self.content = Some(content);
    self
  }

  /// Whether the entry is read from the file at its url, rather than generated.
  pub fn is_file(&self) -> bool {
    self.content.is_none()
  }

  /// The request for the entry's asset, whose file is read through `fs`.
  pub fn request(&self, fs: &Arc<dyn FileSystem>) -> Result<AssetRequest, Diagnostic> {
    Ok(AssetRequest {
      loc: SourceLocation {
        url: self.url.clone(),
        start: Default::default(),
        end: Default::default(),
      },
      ty: AssetType::from_url(&self.url),
      content: match &self.content {
        Some(content) => content.clone(),
        None => Arc::new(FileContent::new(self.url.to_file_path()?, fs.clone())),
      },
      target: self.target.clone(),
      pipeline: None,
      // A placeholder: this only affects how importers of the entry resolve its symbols, and
      // their requests carry the file's real side effects, which replace this one.
      side_effects: true,
      unique_key: None,
      tags: Default::default(),
    })
  }
}

/// Resolves an entry the build was given, such as a CLI argument, to the entries to build and
/// their targets, e.g. a framework resolving the project directory to its server and browser
/// entries, generating either when the project doesn't have its own.
pub trait EntryResolver: Send + Sync {
  /// Resolves the entry at `path`, or returns `Ok(None)` to leave it to the next entry resolver.
  /// Files read through `options.input_fs` are tracked: changing one resolves the entries again.
  fn resolve(
    &self,
    path: PathId,
    options: &ParcelOptions,
  ) -> Result<Option<Vec<Entry>>, DiagnosticList>;

  /// Generates files from the finished build, e.g. a deployment platform's configuration naming the
  /// server's modules and the browser's assets. `entries` are all those this resolver resolved, in
  /// the order the build was given their paths, and then the order it returned them in.
  ///
  /// It runs once per build, after every bundle is written, so bundles have their final names.
  /// Parcel writes the files, skipping those whose contents didn't change, and deletes those a later
  /// build no longer generates. Files read through `options.bundle_fs()` are tracked: changing one
  /// generates the files again.
  fn generate_outputs(
    &self,
    _entries: &[BuiltEntry],
    _bundle_graph: &BundleGraph,
    _options: &ParcelOptions,
  ) -> Result<Vec<OutputFile>, DiagnosticList> {
    Ok(Vec::new())
  }
}

/// An entry an [`EntryResolver`] resolved, once it's built.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BuiltEntry {
  /// The path the build was given, which the resolver resolved to the entry.
  pub path: PathId,
  /// The index of the entry's bundle.
  pub bundle: usize,
}

/// A file an [`EntryResolver`] generates from the finished build.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputFile {
  pub path: PathId,
  pub contents: Vec<u8>,
}

/// Resolves each of `specifiers` with the first of `resolvers` that resolves it, or with
/// [`DefaultEntryResolver`] if there are none.
pub fn resolve_entries(
  paths: &[PathId],
  resolvers: &[Arc<dyn EntryResolver>],
  options: &ParcelOptions,
) -> Result<Vec<Entry>, DiagnosticList> {
  Ok(resolve_entries_with_resolvers(paths, resolvers, options)?.0)
}

/// The entries an entry resolver resolved.
#[derive(Clone)]
pub struct ResolvedEntries {
  pub resolver: Arc<dyn EntryResolver>,
  /// The path the build was given, and the index of the entry it resolved to, for each.
  entries: Vec<(PathId, usize)>,
}

impl ResolvedEntries {
  /// The entries' bundles, in a finished build of them.
  pub(crate) fn built(&self, bundle_graph: &BundleGraph) -> Vec<BuiltEntry> {
    let entries = &bundle_graph.asset_graph.entries;
    self
      .entries
      .iter()
      .filter_map(|&(path, index)| {
        Some(BuiltEntry {
          path,
          bundle: bundle_graph.entry_bundle(&entries[index])?,
        })
      })
      .collect()
  }
}

/// [`resolve_entries`], also returning which each resolver resolved.
pub fn resolve_entries_with_resolvers(
  paths: &[PathId],
  resolvers: &[Arc<dyn EntryResolver>],
  options: &ParcelOptions,
) -> Result<(Vec<Entry>, Vec<ResolvedEntries>), DiagnosticList> {
  let default: [Arc<dyn EntryResolver>; 1];
  let resolvers = if resolvers.is_empty() {
    default = [Arc::new(DefaultEntryResolver::default())];
    &default
  } else {
    resolvers
  };

  // Entries with equal targets share them.
  let mut targets: HashSet<Arc<Target>> = HashSet::new();
  let mut entries: Vec<Entry> = Vec::new();
  let mut resolved_entries: Vec<_> = resolvers
    .iter()
    .map(|resolver| ResolvedEntries {
      resolver: resolver.clone(),
      entries: Vec::new(),
    })
    .collect();
  for path in paths {
    let mut resolved = None;
    for (index, resolver) in resolvers.iter().enumerate() {
      if let Some(entries) = resolver.resolve(*path, options)? {
        resolved = Some((index, entries));
        break;
      }
    }
    let Some((resolver, resolved)) = resolved else {
      return Err(
        Diagnostic::from_message(format!(
          "No entry resolver resolved the entry \"{}\"",
          path.to_path_buf().display()
        ))
        .into(),
      );
    };
    for mut entry in resolved {
      match targets.get(&entry.target) {
        Some(target) => entry.target = target.clone(),
        None => {
          targets.insert(entry.target.clone());
        }
      }
      let index = match entries.iter().position(|existing| *existing == entry) {
        Some(index) => index,
        None => {
          entries.push(entry);
          entries.len() - 1
        }
      };
      resolved_entries[resolver].entries.push((*path, index));
    }
  }
  resolved_entries.retain(|resolved| !resolved.entries.is_empty());
  Ok((entries, resolved_entries))
}

/// Expands entry globs to paths.
pub fn expand_entries(
  specifiers: &[String],
  options: &BuildOptions,
) -> Result<Vec<PathId>, Diagnostic> {
  let cwd = options.cwd;
  let mut paths = Vec::new();
  for entry in specifiers {
    let matches = options.input_fs.glob(entry, cwd);
    if matches.is_empty() {
      return Err(Diagnostic::from_message(format!(
        "Entry {} does not exist",
        entry
      )));
    }
    paths.extend(matches);
  }

  Ok(paths)
}

/// A target for an entry, as an entry resolver describes it: whatever it leaves unset is filled in
/// as for any entry (see [`resolve_target`]).
#[derive(Debug, Clone, Default)]
pub struct TargetOptions {
  pub environment: Environment,
  /// Default: per the entry's extension (`.mjs`, `.cjs`), else ES modules for React clients, Deno
  /// and workerd, and for other servers per the package.json `type`.
  pub output_format: Option<OutputFormat>,
  pub source_type: Option<SourceType>,
  /// For every kind of environment the entry's code switches to: browsers for browser code, and the
  /// Electron or Node version otherwise. Default: from the nearest package.json's `engines` and
  /// `browserslist`. Pass `Some(Engines::default())` for none.
  pub engines: Option<Engines>,
  /// Default: the build's `--dist-dir`, else `dist` in the project root.
  pub dist_dir: Option<PathId>,
  /// Default: the build's `--public-url`.
  pub public_url: Option<String>,
  pub include_node_modules: Option<IncludeNodeModules>,
  /// Default: the build's `--optimize`, else in production mode.
  pub should_optimize: Option<bool>,
  /// Global names and member paths the target's code has replaced by JavaScript expressions,
  /// given as source code: `{"__DEV__": "true"}`. Paths are rooted in a
  /// global or `import.meta` (`import.meta.env.VERSION`). Default: none, or for the target of
  /// another environment, the entry's.
  pub defines: Option<HashMap<String, String>>,
  /// Conditions to resolve packages' `exports` with, besides the environment's, e.g.
  /// `react-server`. Default: none, or for the target of another environment of the same kind
  /// (server or browser), the entry's.
  pub conditions: Option<Conditions>,
  pub is_library: bool,
  /// Whether the entry's server runs this browser code too, e.g. to render it to HTML (see
  /// [`Target::is_isomorphic`]). Always so for an entry with a React server.
  pub is_isomorphic: bool,
  /// The targets of other environments the entry's code switches to, e.g. the browser target of a
  /// server entry's client components. What they leave unset is that of the target derived from
  /// the entry's (see [`Target::with_environment`]), not filled in as for an entry. They can't set
  /// `is_library` or `environments` of their own, nor configure the entry's environment, or one
  /// twice.
  pub environments: Vec<TargetOptions>,
}

/// The target `options` describes for the entry at `path`, with what it leaves unset filled in from
/// the entry's package.json and the build's options.
pub fn resolve_target(
  path: PathId,
  options: TargetOptions,
  parcel_options: &ParcelOptions,
) -> Result<Target, Diagnostic> {
  let needs_package = options.output_format.is_none() || options.engines.is_none();
  let pkg = needs_package
    .then(|| find_package(path, &*parcel_options.input_fs))
    .flatten();
  let default_dist_dir = parcel_options
    .default_target_options
    .dist_dir
    .unwrap_or_else(|| parcel_options.project_root.child("dist"));
  resolve_target_in(
    path,
    options,
    pkg.as_ref().map(|(_, pkg)| pkg),
    default_dist_dir,
    &parcel_options.default_target_options,
    false,
  )
}

/// Like [`resolve_target`], for an entry of the package `pkg`, building into `default_dist_dir`
/// unless the target says otherwise. See [`with_environments`] for `rsc`.
fn resolve_target_in(
  path: PathId,
  options: TargetOptions,
  pkg: Option<&Value>,
  default_dist_dir: PathId,
  defaults: &DefaultTargetOptions,
  rsc: bool,
) -> Result<Target, Diagnostic> {
  let output_format = options
    .output_format
    .unwrap_or_else(|| default_output_format(path, options.environment, pkg));
  let engines = match (options.engines, pkg) {
    (Some(engines), _) => engines,
    (None, Some(pkg)) => {
      package_engines(pkg, pkg.get("engines"), options.environment, output_format)
    }
    (None, None) => Engines::default(),
  };

  let mut flags = EnvironmentFlags::empty();
  flags.set(
    EnvironmentFlags::SHOULD_OPTIMIZE,
    options.should_optimize.unwrap_or(defaults.should_optimize),
  );
  flags.set(
    EnvironmentFlags::MODULE_TYPE_EXTENSION,
    matches!(path.extension(), Some("mjs" | "cjs")),
  );
  flags.set(EnvironmentFlags::IS_LIBRARY, options.is_library);
  check_isomorphic(options.environment, options.is_isomorphic)?;
  flags.set(EnvironmentFlags::ISOMORPHIC, options.is_isomorphic);

  let entry = TargetConfig {
    environment: options.environment,
    output_format,
    source_type: options.source_type.unwrap_or_default(),
    engines,
    flags,
    include_node_modules: options.include_node_modules.unwrap_or_default(),
    dist_dir: options.dist_dir.unwrap_or(default_dist_dir),
    public_url: options
      .public_url
      .unwrap_or_else(|| defaults.public_url.clone()),
    source_map: defaults.source_map.clone(),
    defines: options.defines.map_or_else(Defines::empty, Defines::new),
    conditions: options.conditions.unwrap_or_default(),
  };
  with_environments(path, entry, options.environments, rsc)
}

/// Apply environment overrides after resolving the entry's own target, so each
/// environment inherits the entry's final settings, including library defaults.
/// With `rsc`, every server environment is a React server.
fn with_environments(
  path: PathId,
  mut entry: TargetConfig,
  environments: Vec<TargetOptions>,
  rsc: bool,
) -> Result<Target, Diagnostic> {
  let mut others: Vec<TargetConfig> = Vec::with_capacity(environments.len());
  let mut has_browser = false;
  for other in environments {
    let environment = other.environment;
    if environment == entry.environment || others.iter().any(|t| t.environment == environment) {
      return Err(Diagnostic::from_message(format!(
        "The target of {:?} configures the {environment:?} environment twice",
        path.to_path_buf()
      )));
    }
    if other.is_library || !other.environments.is_empty() {
      return Err(Diagnostic::from_message(format!(
        "The {environment:?} target of {:?} can't set `isLibrary` or `environments`: the entry's \
         target does",
        path.to_path_buf()
      )));
    }
    check_isomorphic(environment, other.is_isomorphic)?;
    let mut target = configure(entry.derive(environment), other);
    if rsc {
      if target.environment.is_server() {
        target.conditions.flags |= ExportsCondition::REACT_SERVER;
      } else if target.environment == Environment::Browser {
        target.flags.insert(EnvironmentFlags::ISOMORPHIC);
        has_browser = true;
      }
    }
    others.push(target);
  }

  if rsc && entry.environment.is_server() {
    entry.conditions.flags |= ExportsCondition::REACT_SERVER;
    if !has_browser {
      let mut browser = entry.derive(Environment::Browser);
      browser.flags.insert(EnvironmentFlags::ISOMORPHIC);
      others.push(browser);
    }
  }

  Ok(EntryTargets::new(entry, others).entry_target())
}

/// Only code for browser windows can be isomorphic.
fn check_isomorphic(environment: Environment, is_isomorphic: bool) -> Result<(), Diagnostic> {
  if is_isomorphic && environment != Environment::Browser {
    return Err(Diagnostic::from_message(format!(
      "Only a target's browser environment can be `isomorphic`, not {environment}"
    )));
  }
  Ok(())
}

/// The `isomorphic` option of a package.json target.
fn package_isomorphic(isomorphic: Option<&Value>) -> Result<bool, Diagnostic> {
  match isomorphic {
    None => Ok(false),
    Some(Value::Bool(isomorphic)) => Ok(*isomorphic),
    Some(_) => Err(Diagnostic::from_message(
      "A package.json target's \"isomorphic\" must be a boolean".into(),
    )),
  }
}

/// The `conditions` option of a package.json target.
fn package_conditions(conditions: Option<&Value>) -> Result<Option<Conditions>, Diagnostic> {
  let not_strings = || {
    Diagnostic::from_message(
      "A package.json target's \"conditions\" must be an array of strings".into(),
    )
  };
  let conditions = match conditions {
    Some(Value::Array(conditions)) => Some(Conditions::from_names(
      conditions
        .iter()
        .map(|condition| condition.as_str().ok_or_else(not_strings))
        .collect::<Result<Vec<_>, _>>()?,
    )),
    Some(_) => return Err(not_strings()),
    None => None,
  };
  Ok(conditions)
}

/// The targets a package.json target configures for other environments its code switches to, in
/// its `environments` object, keyed by environment, e.g.
/// `"environments": {"browser": {"distDir": "./dist/browser"}}`. Each takes a target's options,
/// other than `context`, and what it leaves out is that of the target derived from the parent
/// target (see [`Target::with_environment`]).
fn package_environments(
  pkg: &Value,
  pkg_dir: PathId,
  environments: Option<&Value>,
) -> Result<Vec<TargetOptions>, Diagnostic> {
  let Some(environments) = environments else {
    return Ok(Vec::new());
  };
  let Some(environments) = environments.as_object() else {
    return Err(Diagnostic::from_message(
      "A package.json target's \"environments\" must be an object of targets, keyed by environment"
        .into(),
    ));
  };
  environments
    .iter()
    .map(|(environment, options)| {
      let name = environment;
      let Some(options) = options.as_object() else {
        return Err(Diagnostic::from_message(format!(
          "The \"{name}\" target in a package.json target's \"environments\" must be an \
           object"
        )));
      };
      let output_format = match options.get("outputFormat") {
        Some(Value::String(format)) => Some(OutputFormat::try_from(format.as_str())?),
        _ => None,
      };
      let (environment, conditions) =
        configured_environment(name, package_conditions(options.get("conditions"))?)?;
      Ok(TargetOptions {
        environment,
        output_format,
        conditions,
        engines: options.get("engines").map(|engines| {
          // Browser code switched to is an ES module unless it says otherwise.
          let format = output_format.unwrap_or(OutputFormat::Esmodule);
          package_engines(pkg, Some(engines), environment, format)
        }),
        dist_dir: match options.get("distDir") {
          Some(Value::String(dir)) => Some(pkg_dir.join(Path::new(dir))),
          _ => None,
        },
        public_url: package_public_url(options.get("publicUrl")),
        include_node_modules: options
          .get("includeNodeModules")
          .and_then(|t| serde_json::from_value(t.clone()).ok()),
        // As for the parent target, only turned off: otherwise it's the parent's.
        should_optimize: matches!(options.get("optimize"), Some(Value::Bool(false)))
          .then_some(false),
        defines: package_defines(options.get("defines"))?,
        is_isomorphic: package_isomorphic(options.get("isomorphic"))?,
        ..Default::default()
      })
    })
    .collect()
}

/// A package.json target's `publicUrl`.
fn package_public_url(public_url: Option<&Value>) -> Option<String> {
  public_url.and_then(Value::as_str).map(Into::into)
}

/// A package.json target's `defines`: see [`TargetOptions::defines`].
fn package_defines(defines: Option<&Value>) -> Result<Option<HashMap<String, String>>, Diagnostic> {
  let Some(defines) = defines else {
    return Ok(None);
  };
  let Some(defines) = defines.as_object() else {
    return Err(Diagnostic::from_message(
      "A package.json target's \"defines\" must be an object of expressions, keyed by name".into(),
    ));
  };
  defines
    .iter()
    .map(|(name, expression)| match expression {
      Value::String(expression) => Ok((name.clone(), expression.clone())),
      _ => Err(Diagnostic {
        hints: vec![format!(
          "Write it as source code in a string, e.g. {}",
          Value::String(expression.to_string())
        )],
        ..Diagnostic::from_message(format!(
          "{name:?} in a package.json target's \"defines\" must be a string, but got {expression}"
        ))
      }),
    })
    .collect::<Result<_, _>>()
    .map(Some)
}

/// `target` with what `options` sets.
fn configure(mut target: TargetConfig, options: TargetOptions) -> TargetConfig {
  if let Some(output_format) = options.output_format {
    target.output_format = output_format;
  }
  if let Some(source_type) = options.source_type {
    target.source_type = source_type;
  }
  if let Some(engines) = options.engines {
    target.engines = engines;
  }
  if let Some(dist_dir) = options.dist_dir {
    target.dist_dir = dist_dir;
  }
  if let Some(public_url) = options.public_url {
    target.public_url = public_url;
  }
  if let Some(include_node_modules) = options.include_node_modules {
    target.include_node_modules = include_node_modules;
  }
  if let Some(should_optimize) = options.should_optimize {
    target
      .flags
      .set(EnvironmentFlags::SHOULD_OPTIMIZE, should_optimize);
  }
  if let Some(defines) = options.defines {
    target.defines = Defines::new(defines);
  }
  if let Some(conditions) = options.conditions {
    target.conditions = conditions;
  }
  if options.is_isomorphic {
    target.flags.insert(EnvironmentFlags::ISOMORPHIC);
  }
  target
}

/// The output format of an entry at `path` built for `environment`, when its target doesn't say.
fn default_output_format(
  path: PathId,
  environment: Environment,
  pkg: Option<&Value>,
) -> OutputFormat {
  match path.extension() {
    Some("mjs") => OutputFormat::Esmodule,
    Some("cjs") => OutputFormat::Commonjs,
    _ => match environment {
      // workerd only runs ES modules, and Deno only runs CommonJS in npm packages.
      Environment::Deno | Environment::Workerd => OutputFormat::Esmodule,
      // Node (and Bun) load `.js` files in `"type": "module"` packages as ES modules, and others as
      // CommonJS.
      Environment::Node | Environment::ElectronMain | Environment::Bun => {
        if pkg.and_then(|pkg| pkg.get("type")).and_then(Value::as_str) == Some("module") {
          OutputFormat::Esmodule
        } else {
          OutputFormat::Commonjs
        }
      }
      _ => OutputFormat::default(),
    },
  }
}

/// Parcel's own entry resolver: resolves a file, a glob of files, or a package directory, building
/// files for the targets in their package.json, and a package for its targets' `source`s.
#[derive(Default, serde::Deserialize)]
#[serde(default)]
pub struct DefaultEntryResolver {
  /// Whether apps use React Server Components: their server targets get the `react-server`
  /// condition. Libraries' don't, since they may be for servers without it too.
  rsc: bool,
}

impl EntryResolver for DefaultEntryResolver {
  fn resolve(
    &self,
    path: PathId,
    options: &ParcelOptions,
  ) -> Result<Option<Vec<Entry>>, DiagnosticList> {
    let defaults = &options.default_target_options;
    let mut entries = EntryCollector::new(defaults.should_optimize, self.rsc);
    if options.input_fs.kind(path).contains(FileKind::IS_DIR) {
      entries.resolve_package_entries(&*options.input_fs, path, &options.project_root, defaults)?;
    } else {
      let pkg = find_package(path, &*options.input_fs);
      let dist_dir = defaults
        .dist_dir
        .unwrap_or_else(|| options.project_root.child("dist"));
      entries.resolve_file_entry(
        path,
        pkg.as_ref().map(|(dir, pkg)| (*dir, pkg)),
        dist_dir,
        defaults,
      )?;
    }

    Ok(Some(entries.entries))
  }
}

/// Collects the entries the default entry resolver finds for one specifier.
struct EntryCollector {
  entries: Vec<Entry>,
  targets: HashSet<Arc<Target>>,
  should_optimize: bool,
  rsc: bool,
}

impl EntryCollector {
  fn new(should_optimize: bool, rsc: bool) -> Self {
    EntryCollector {
      entries: Vec::new(),
      targets: HashSet::new(),
      should_optimize,
      rsc,
    }
  }

  fn add_entry(&mut self, entry: Entry) {
    // TODO: hashset?
    if !self.entries.contains(&entry) {
      self.entries.push(entry);
    }
  }

  fn target(&mut self, env: Target) -> Arc<Target> {
    if let Some(existing) = self.targets.get(&env) {
      return existing.clone();
    }

    let arc = Arc::new(env);
    self.targets.insert(arc.clone());
    arc
  }

  /// Adds an app entry for a file, building it for each target in its package.json, with
  /// `default_dist_dir` as the default output directory. `pkg` is the package's directory and
  /// contents. Anything a target leaves unset is filled in as for any entry (see
  /// [`resolve_target`]).
  fn resolve_file_entry(
    &mut self,
    path: PathId,
    pkg: Option<(PathId, &Value)>,
    default_dist_dir: PathId,
    defaults: &DefaultTargetOptions,
  ) -> Result<(), Diagnostic> {
    let Some((pkg_dir, pkg)) = pkg else {
      let target = resolve_target_in(
        path,
        TargetOptions::default(),
        None,
        default_dist_dir,
        defaults,
        self.rsc,
      )?;
      let target = self.target(target);
      self.add_entry(Entry::file(SourceUrl::from_path(&path), target));
      return Ok(());
    };

    // Targets set to `false` are skipped.
    let targets: Vec<_> = pkg
      .get("targets")
      .and_then(Value::as_object)
      .into_iter()
      .flatten()
      .filter_map(|(name, target)| Some((name.as_str(), target.as_object()?)))
      .collect();
    let target_count = targets.len();
    let iter = if targets.is_empty() {
      either::Either::Left(std::iter::once(None))
    } else {
      either::Either::Right(targets.into_iter().map(Some))
    };

    // Build all targets.
    for named_target in iter {
      let target = named_target.map(|(_, target)| target);
      let engines = target
        .and_then(|target| target.get("engines"))
        .or_else(|| pkg.get("engines"));
      let conditions = package_conditions(target.and_then(|t| t.get("conditions")))?;
      let (environment, conditions) =
        if let Some(Value::String(context)) = target.and_then(|target| target.get("context")) {
          configured_environment(context, conditions)?
        } else if engines.and_then(|e| e.get("electron")).is_some() {
          (Environment::ElectronMain, conditions)
        } else if engines.and_then(|e| e.get("node")).is_some() || self.rsc {
          (Environment::Node, conditions)
        } else {
          (Environment::Browser, conditions)
        };

      let output_format = match target.and_then(|target| target.get("outputFormat")) {
        Some(Value::String(format)) => Some(OutputFormat::try_from(format.as_str())?),
        _ => None,
      };

      // A target's own engines replace the package's.
      let engines = target
        .and_then(|target| target.get("engines"))
        .map(|engines| {
          let format =
            output_format.unwrap_or_else(|| default_output_format(path, environment, Some(pkg)));
          package_engines(pkg, Some(engines), environment, format)
        });

      // As in Parcel 2, a target's `distDir` is relative to the package and takes precedence over
      // `--dist-dir`. Otherwise, each of multiple targets builds into a subdirectory named after it.
      let dist_dir = match named_target {
        Some((name, target)) => match target.get("distDir") {
          Some(Value::String(dir)) => Some(pkg_dir.join(Path::new(dir))),
          _ if target_count > 1 => Some(default_dist_dir.child(name)),
          _ => None,
        },
        None => None,
      };

      let target = resolve_target_in(
        path,
        TargetOptions {
          environment,
          output_format,
          engines,
          dist_dir,
          public_url: package_public_url(target.and_then(|t| t.get("publicUrl"))),
          conditions,
          include_node_modules: target
            .and_then(|t| t.get("includeNodeModules"))
            .and_then(|t| serde_json::from_value(t.clone()).ok()),
          // Apps are optimized unless the target's `optimize` option is false.
          should_optimize: matches!(
            target.and_then(|t| t.get("optimize")),
            Some(Value::Bool(false))
          )
          .then_some(false),
          defines: package_defines(target.and_then(|t| t.get("defines")))?,
          is_isomorphic: package_isomorphic(target.and_then(|t| t.get("isomorphic")))?,
          environments: package_environments(
            pkg,
            pkg_dir,
            target.and_then(|t| t.get("environments")),
          )?,
          ..Default::default()
        },
        Some(pkg),
        default_dist_dir,
        defaults,
        self.rsc,
      )?;
      let target = self.target(target);
      self.add_entry(Entry::file(SourceUrl::from_path(&path), target));
    }

    Ok(())
  }

  fn resolve_package_entries(
    &mut self,
    fs: &dyn FileSystem,
    dir: PathId,
    project_root: &PathId,
    options: &DefaultTargetOptions,
  ) -> Result<(), Diagnostic> {
    let pkg_path = dir.child("package.json");
    let contents = fs.read(pkg_path)?;
    let json: Value = serde_json::from_slice(&contents)?;
    let context = ExportsContext {
      condition: ExportsCondition::empty(),
      should_optimize: self.should_optimize,
      engines: json.get("engines"),
      context: None,
      output_format: None,
      include_node_modules: None,
      optimize: None,
      public_url: None,
      defines: None,
      conditions: None,
      environments: None,
    };

    let start = self.entries.len();
    if let Some(exports) = json.get("exports") {
      self.extract_exports(
        fs,
        dir,
        &json,
        exports,
        Vec::new(),
        &context,
        project_root,
        options,
      )?;
    }

    // The top-level `source` field may list multiple entries.
    let sources: Vec<&str> = match json.get("source") {
      Some(Value::String(source)) => vec![source],
      Some(Value::Array(sources)) => sources.iter().filter_map(Value::as_str).collect(),
      _ => Vec::new(),
    };

    for (field, cond) in &[
      ("main", ExportsCondition::DEFAULT),
      ("module", ExportsCondition::MODULE),
      ("browser", ExportsCondition::BROWSER),
    ] {
      let Some(Value::String(main)) = json.get(field) else {
        continue;
      };
      let source = match sources.as_slice() {
        [] => continue,
        [source] => source,
        _ => {
          return Err(Diagnostic::from_message(format!(
            "package.json \"source\" must be a single file when used with the {field:?} field"
          )));
        }
      };

      if is_glob(source) {
        // TODO: error
      }

      if let Some(child) = context.child(&json, field) {
        let source_path = dir.join(Path::new(source));
        let (dist_dir, dist_entry) = dist_dir_entry(dir, main, source_path)?;
        let mut env = child.to_env(&json, dist_dir, dist_entry, options)?;
        if *cond == ExportsCondition::MODULE {
          env.output_format = OutputFormat::Esmodule;
        }

        self.add_library_entry(
          source_path,
          dist_entry,
          env,
          package_environments(&json, dir, child.environments)?,
        )?;
      }
    }

    // Without library outputs, the sources are app entries, built like CLI entries but into the
    // package's dist directory by default.
    if self.entries.len() == start {
      let dist_dir = options.dist_dir.unwrap_or_else(|| dir.child("dist"));
      for source in sources {
        for path in fs.glob(source, dir) {
          self.resolve_file_entry(path, Some((dir, &json)), dist_dir, options)?;
        }
      }
    }

    Ok(())
  }

  fn add_library_entry(
    &mut self,
    source: PathId,
    dist_entry: PathId,
    config: TargetConfig,
    environments: Vec<TargetOptions>,
  ) -> Result<(), Diagnostic> {
    let target = self.target(with_environments(source, config, environments, false)?);
    self.add_entry(Entry {
      dist_entry: Some(dist_entry),
      ..Entry::file(SourceUrl::from_path(&source), target)
    });
    Ok(())
  }

  fn extract_exports(
    &mut self,
    fs: &dyn FileSystem,
    dir: PathId,
    pkg: &Value,
    value: &Value,
    source: Vec<(PathId, Option<String>)>,
    context: &ExportsContext,
    project_root: &PathId,
    options: &DefaultTargetOptions,
  ) -> Result<(), Diagnostic> {
    if let Value::Object(exports) = value {
      let source = if let Some(Value::String(source)) = value.get("source") {
        if source.contains('*') {
          // Normalize so the `*`-match byte offsets below align with the glob results, which are
          // interned `PathId`s and therefore normalized (e.g. `./` segments removed).
          let source_path = dir.join(Path::new(source)).to_path_buf();
          let source_bytes = source_path.to_str().unwrap().as_bytes();
          let start = source_bytes.iter().position(|b| *b == b'*').unwrap();
          let end = source_bytes.len() - start;

          let source_glob =
            if start == 0 || std::path::is_separator(source_bytes[start - 1] as char) {
              source.replace('*', "**/*")
            } else {
              source.clone()
            };

          fs.glob(&source_glob, dir)
            .into_iter()
            .map(|path| {
              // Find the part of the path that matched the "*".
              // This will be replaced in the target dist entry.
              let matched = path.with_path(|p| {
                let dest_bytes = p.to_str().unwrap().as_bytes();
                String::from_utf8(dest_bytes[start..=dest_bytes.len() - end].to_vec()).unwrap()
              });
              (path, Some(matched))
            })
            .collect()
        } else {
          vec![(dir.join(Path::new(source)), None)]
        }
      } else {
        source
      };

      for (key, value) in exports {
        if key == "source" {
          continue;
        }

        if !key.starts_with('.') {
          if let Some(child) = context.child(pkg, key) {
            self.extract_exports(
              fs,
              dir,
              pkg,
              value,
              source.clone(),
              &child,
              project_root,
              options,
            )?;
          }
        } else {
          self.extract_exports(
            fs,
            dir,
            pkg,
            value,
            source.clone(),
            context,
            project_root,
            options,
          )?;
        }
      }
    } else if let Value::String(value) = value {
      if value.starts_with('.') {
        for (source, part) in source {
          let dist_entry = if let Some(part) = part {
            value.replace('*', &part)
          } else {
            value.clone()
          };

          let (dist_dir, dist_entry) = dist_dir_entry(dir, &dist_entry, source)?;
          let env = context.to_env(pkg, dist_dir, dist_entry, options)?;
          self.add_library_entry(
            source,
            dist_entry,
            env,
            package_environments(pkg, dir, context.environments)?,
          )?;
        }
      }
    }

    Ok(())
  }
}

fn dist_dir_entry(
  dir: PathId,
  dist_entry: &str,
  source: PathId,
) -> Result<(PathId, PathId), Diagnostic> {
  let dist_entry_path = Path::new(&dist_entry);
  let dist_entry = dir.join(dist_entry_path);
  let mut dist_dir = dir.to_path_buf();
  let source = source.to_path_buf();
  let mut source_components = match source.strip_prefix(&dist_dir) {
    Ok(stripped) => stripped.components(),
    Err(_) => {
      return Err(Diagnostic::from_message(format!(
        "package.json \"source\" {:?} must be inside the package directory {:?}",
        source, dist_dir
      )));
    }
  };
  let mut dist_components = dist_entry_path.components();
  let mut source = source_components.next();
  let mut dist = dist_components.next();

  // Add components from dist_entry to dist_dir while they match the source path.
  while let (Some(a), Some(b)) = (source, dist) {
    // Skip meaningless "./" segments.
    if a == Component::CurDir {
      source = source_components.next();
      continue;
    }

    if b == Component::CurDir {
      dist = dist_components.next();
      continue;
    }

    if a == b {
      dist_dir.push(a);
    } else {
      // If there is more than one component remaining, add the root dist directory to the dist_dir.
      // This is where non-entry bundles in this target will be placed.
      if dist_components.next().is_some() {
        dist_dir.push(b);
      }
      break;
    }

    source = source_components.next();
    dist = dist_components.next();
  }

  let dist_dir = PathId::new(&dist_dir);
  Ok((dist_dir, dist_entry))
}

struct ExportsContext<'a> {
  condition: ExportsCondition,
  should_optimize: bool,
  engines: Option<&'a Value>,
  context: Option<&'a Value>,
  output_format: Option<&'a Value>,
  include_node_modules: Option<&'a Value>,
  optimize: Option<&'a Value>,
  public_url: Option<&'a Value>,
  defines: Option<&'a Value>,
  conditions: Option<&'a Value>,
  environments: Option<&'a Value>,
}

impl<'a> ExportsContext<'a> {
  fn child(&'a self, pkg: &'a Value, condition: &str) -> Option<ExportsContext<'a>> {
    // Parcel doesn't generate type declarations, so `types` outputs are left to other tools.
    if condition == "types" {
      return None;
    }

    let target = pkg
      .get("targets")
      .and_then(|targets| targets.get(condition));
    if matches!(target, Some(Value::Bool(false))) {
      return None;
    }

    Some(ExportsContext {
      condition: self.condition
        | ExportsCondition::try_from(condition).unwrap_or(ExportsCondition::empty()),
      should_optimize: self.should_optimize,
      engines: target
        .and_then(|t| t.get("engines"))
        .or(self.engines.clone()),
      context: target
        .and_then(|t| t.get("context"))
        .or(self.context.clone()),
      output_format: target
        .and_then(|t| t.get("outputFormat"))
        .or(self.output_format.clone()),
      include_node_modules: target
        .and_then(|t| t.get("includeNodeModules"))
        .or(self.include_node_modules.clone()),
      optimize: target
        .and_then(|t| t.get("optimize"))
        .or(self.optimize.clone()),
      public_url: target.and_then(|t| t.get("publicUrl")).or(self.public_url),
      defines: target.and_then(|t| t.get("defines")).or(self.defines),
      conditions: target.and_then(|t| t.get("conditions")).or(self.conditions),
      environments: target
        .and_then(|t| t.get("environments"))
        .or(self.environments),
    })
  }

  fn to_env(
    &self,
    pkg: &Value,
    dir: PathId,
    entry: PathId,
    options: &DefaultTargetOptions,
  ) -> Result<TargetConfig, Diagnostic> {
    let mut conditions = package_conditions(self.conditions)?;
    let context = if let Some(Value::String(context)) = self.context {
      let environment;
      (environment, conditions) = configured_environment(context, conditions)?;
      environment
    } else if self.condition.contains(ExportsCondition::REACT_SERVER) {
      let environment;
      (environment, conditions) = configured_environment("react-server", conditions)?;
      environment
    } else if self.condition.contains(ExportsCondition::ELECTRON) {
      if self.condition.contains(ExportsCondition::NODE) {
        Environment::ElectronMain
      } else {
        Environment::ElectronRenderer
      }
    } else if self.condition.contains(ExportsCondition::NODE) {
      Environment::Node
    } else if self.condition.contains(ExportsCondition::WORKER) {
      Environment::WebWorker
    } else if self.condition.contains(ExportsCondition::WORKLET) {
      Environment::Worklet
    } else if self.condition.contains(ExportsCondition::BROWSER) {
      Environment::Browser
    } else if self.engines.and_then(|e| e.get("node")).is_some() {
      Environment::Node
    } else {
      Environment::Browser
    };

    let output_format = if let Some(Value::String(format)) = self.output_format {
      OutputFormat::try_from(format.as_str())?
    } else if entry.extension() == Some("mjs") {
      OutputFormat::Esmodule
    } else if entry.extension() == Some("cjs") {
      OutputFormat::Commonjs
    } else if let Some(Value::String(ty)) = pkg.get("type") {
      if ty == "module" {
        OutputFormat::Esmodule
      } else {
        OutputFormat::Commonjs
      }
    } else {
      OutputFormat::Commonjs
    };

    // Bundle devDependencies but not dependencies or peerDependencies.
    let include_node_modules = if let Some(include) = self.include_node_modules {
      serde_json::from_value(include.clone())?
    } else if let Some(Value::Object(deps)) = pkg.get("devDependencies") {
      let empty = serde_json::Map::new();
      let peers = pkg
        .get("peerDependencies")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
      IncludeNodeModules::Array(
        deps
          .keys()
          .filter(|k| !peers.contains_key(*k))
          .cloned()
          .collect(),
      )
    } else {
      IncludeNodeModules::Bool(false)
    };

    let mut flags = EnvironmentFlags::IS_LIBRARY;
    flags.set(
      EnvironmentFlags::MODULE_TYPE_EXTENSION,
      matches!(entry.extension(), Some("mjs" | "cjs")),
    );
    // Libraries are only minified when optimizing, and when the target's `optimize` option is set or
    // the output is for the `production` condition.
    let optimize = match self.optimize {
      Some(Value::Bool(optimize)) => *optimize,
      _ => self.condition.contains(ExportsCondition::PRODUCTION),
    };
    flags.set(
      EnvironmentFlags::SHOULD_OPTIMIZE,
      self.should_optimize && optimize,
    );

    Ok(TargetConfig {
      environment: context,
      output_format,
      source_type: SourceType::Module,
      flags,
      source_map: options.source_map.clone(),
      include_node_modules,
      engines: package_engines(pkg, self.engines, context, output_format),
      dist_dir: dir,
      public_url: package_public_url(self.public_url).unwrap_or_else(|| options.public_url.clone()),
      defines: package_defines(self.defines)?.map_or_else(Defines::empty, Defines::new),
      conditions: conditions.unwrap_or_default(),
    })
  }
}

/// The engines `pkg` gives a target in `context`, from `engines` (a package's or a target's own),
/// with the package's `browserslist` for browsers when it doesn't list them. Every kind is kept, so
/// code switched to another environment has its engines too (see [`Target::engines`]): browsers are
/// resolved for `output_format` in a browser, and otherwise for the ES modules browser code
/// switched to is always built as.
fn package_engines(
  pkg: &Value,
  engines: Option<&Value>,
  context: Environment,
  output_format: OutputFormat,
) -> Engines {
  let browsers_format = if context.is_browser() {
    output_format
  } else {
    OutputFormat::Esmodule
  };
  let browsers = match engines
    .and_then(|e| e.get("browsers"))
    .or_else(|| pkg.get("browserslist"))
  {
    Some(Value::String(browsers)) => {
      Engines::from_browserslist(std::iter::once(browsers.as_str()), browsers_format).browsers
    }
    Some(Value::Array(browsers)) => {
      Engines::from_browserslist(browsers.iter().filter_map(|b| b.as_str()), browsers_format)
        .browsers
    }
    _ => Default::default(),
  };
  let version = |name| match engines.and_then(|e| e.get(name)) {
    Some(Value::String(version)) => Version::from_semver_range(version).ok(),
    _ => None,
  };
  Engines {
    browsers,
    electron: version("electron"),
    node: version("node"),
    parcel: None,
  }
}

pub fn find_project_root(fs: &dyn FileSystem, entries: &Vec<PathId>, cwd: PathId) -> PathId {
  let root = common_root_path(entries.iter()).unwrap_or(cwd);

  for dir in root.ancestors() {
    for file in &[
      "yarn.lock",
      "package-lock.json",
      "pnpm-lock.yaml",
      "bun.lock",
      "bun.lockb",
      ".git",
      ".hg",
    ] {
      let p = dir.child(file);
      if !fs.kind(p).is_empty() {
        return dir;
      }
    }
  }

  cwd
}

fn common_root_path<'a>(paths: impl IntoIterator<Item = &'a PathId>) -> Option<PathId> {
  let mut path_iter = paths.into_iter();
  let mut root = path_iter.next()?.to_path_buf();

  for path in path_iter {
    let mut new_root = PathBuf::new();
    let mut found = false;
    for (a, b) in root.components().zip(path.to_path_buf().components()) {
      if a == b {
        found = true;
        new_root.push(a);
      } else {
        break;
      }
    }
    root = new_root;
    if !found {
      return None;
    }
  }

  Some(PathId::new(&root))
}

/// Finds the package.json that contains `path`, returning its directory and contents.
fn find_package(path: PathId, fs: &dyn FileSystem) -> Option<(PathId, serde_json::Value)> {
  let pkg = fs.find_ancestor(path, SubPath::package_json(), FileKind::IS_FILE, None)?;
  let contents = fs.read(pkg).ok()?;
  Some((pkg.parent()?, serde_json::from_slice(&contents).ok()?))
}

#[cfg(test)]
mod tests {
  use crate::test_utils::{path as test_path, url as test_url};
  use crate::{
    DefaultTargetOptions, Entry, Environment, EnvironmentFlags, FileSystem, MemoryFileSystem,
    ParcelOptions, PathId, SourceUrl, Target, Version,
  };
  use pretty_assertions::assert_eq;
  use std::{collections::HashMap, num::NonZero, sync::Arc};

  /// Resolves `specifiers` with the default entry resolver, as a build with no entry resolvers
  /// configured does.
  fn resolve_entries(
    specifiers: &Vec<String>,
    options: &crate::BuildOptions,
  ) -> Result<(Vec<Entry>, PathId), crate::Diagnostic> {
    let entries = super::expand_entries(specifiers, options)?;
    let project_root = super::find_project_root(&*options.input_fs, &entries, options.cwd);
    let entries = super::resolve_entries(&entries, &[], &parcel_options(options, project_root))
      .map_err(|mut diagnostics| diagnostics.0.remove(0))?;
    Ok((entries, project_root))
  }

  fn parcel_options(options: &crate::BuildOptions, project_root: PathId) -> ParcelOptions {
    ParcelOptions {
      mode: options.mode.clone(),
      input_fs: options.input_fs.clone(),
      output_fs: options.output_fs.clone(),
      cwd: options.cwd,
      project_root,
      default_target_options: DefaultTargetOptions::new(options),
      ..Default::default()
    }
  }

  fn test(input: &str, expected: Vec<Entry>) {
    let fs = MemoryFileSystem::new();
    fs.create_dir(PathId::new(&test_path("/root"))).unwrap();
    fs.write(
      PathId::new(test_path("/root/package.json").as_path()),
      &input.as_bytes().to_owned(),
    )
    .unwrap();
    fs.create_dir(PathId::new(&test_path("/root/src"))).unwrap();
    fs.write(
      PathId::new(test_path("/root/src/foo.tsx").as_path()),
      &Vec::new(),
    )
    .unwrap();
    fs.write(
      PathId::new(test_path("/root/src/bar.tsx").as_path()),
      &Vec::new(),
    )
    .unwrap();
    let fs = Arc::new(fs);
    let (result, _) = resolve_entries(
      &vec![test_path("/root").to_string_lossy().into_owned()],
      &crate::BuildOptions {
        input_fs: fs.clone(),
        output_fs: fs,
        env: HashMap::new(),
        log_level: crate::LogLevel::Error,
        mode: crate::BuildMode::Development,
        optimize: None,
        content_hash: None,
        config: None,
        cwd: PathId::new(&std::env::current_dir().unwrap()),
        source_map: Some(Default::default()),
        dist_dir: None,
        public_url: Default::default(),
        hmr: None,
        reporters: Vec::new(),
      },
    )
    .unwrap();
    assert_eq!(result, as_entries(expected));
  }

  /// `entries`, with targets of entries that configure no other environments.
  fn as_entries(entries: Vec<Entry>) -> Vec<Entry> {
    entries
      .into_iter()
      .map(|mut entry| {
        entry.target = Arc::new(entry.target.as_entry_targets().entry_target());
        entry
      })
      .collect()
  }

  #[test]
  fn test_resolve_package_entries() {
    test(
      r#"
    {
      "exports": {
        "source": "./foo.tsx",
        "import": "./import.mjs",
        "require": "./require.cjs"
      },
      "devDependencies": {
        "foo": "*"
      }
    }"#,
      vec![
        Entry {
          url: SourceUrl::parse(test_url("file:///root/foo.tsx").as_str()).unwrap(),
          target: Arc::new(Target {
            output_format: crate::OutputFormat::Esmodule,
            flags: EnvironmentFlags::IS_LIBRARY | EnvironmentFlags::MODULE_TYPE_EXTENSION,
            include_node_modules: crate::IncludeNodeModules::Array(vec!["foo".into()]),
            dist_dir: PathId::new(test_path("/root").as_path()),
            source_map: Some(Default::default()),
            ..Default::default()
          }),
          dist_entry: Some(PathId::new(test_path("/root/import.mjs").as_path())),
          content: None,
          asset: None,
          loc: None,
        },
        Entry {
          url: SourceUrl::parse(test_url("file:///root/foo.tsx").as_str()).unwrap(),
          target: Arc::new(Target {
            output_format: crate::OutputFormat::Commonjs,
            flags: EnvironmentFlags::IS_LIBRARY | EnvironmentFlags::MODULE_TYPE_EXTENSION,
            include_node_modules: crate::IncludeNodeModules::Array(vec!["foo".into()]),
            dist_dir: PathId::new(test_path("/root").as_path()),
            source_map: Some(Default::default()),
            ..Default::default()
          }),
          dist_entry: Some(PathId::new(test_path("/root/require.cjs").as_path())),
          content: None,
          asset: None,
          loc: None,
        },
      ],
    );

    test(
      r#"
    {
      "exports": {
        "source": "./foo.tsx",
        "node": "./node.js",
        "browser": "./browser.js"
      }
    }"#,
      vec![
        Entry {
          url: SourceUrl::parse(test_url("file:///root/foo.tsx").as_str()).unwrap(),
          target: Arc::new(Target {
            environment: Environment::Node,
            output_format: crate::OutputFormat::Commonjs,
            include_node_modules: crate::IncludeNodeModules::Bool(false),
            flags: EnvironmentFlags::IS_LIBRARY,
            dist_dir: PathId::new(test_path("/root").as_path()),
            source_map: Some(Default::default()),
            ..Default::default()
          }),
          dist_entry: Some(PathId::new(test_path("/root/node.js").as_path())),
          content: None,
          asset: None,
          loc: None,
        },
        Entry {
          url: SourceUrl::parse(test_url("file:///root/foo.tsx").as_str()).unwrap(),
          target: Arc::new(Target {
            environment: Environment::Browser,
            output_format: crate::OutputFormat::Commonjs,
            flags: EnvironmentFlags::IS_LIBRARY,
            include_node_modules: crate::IncludeNodeModules::Bool(false),
            dist_dir: PathId::new(test_path("/root").as_path()),
            source_map: Some(Default::default()),
            ..Default::default()
          }),
          dist_entry: Some(PathId::new(test_path("/root/browser.js").as_path())),
          content: None,
          asset: None,
          loc: None,
        },
      ],
    );

    test(
      r#"
    {
      "exports": {
        "node": {
          "source": "./node.tsx",
          "import": "./node.mjs",
          "require": "./node.cjs"
        },
        "browser": {
          "source": "./browser.tsx",
          "import": "./browser.mjs",
          "require": "./browser.cjs"
        }
      }
    }"#,
      vec![
        Entry {
          url: SourceUrl::parse(test_url("file:///root/node.tsx").as_str()).unwrap(),
          target: Arc::new(Target {
            environment: Environment::Node,
            output_format: crate::OutputFormat::Esmodule,
            include_node_modules: crate::IncludeNodeModules::Bool(false),
            flags: EnvironmentFlags::IS_LIBRARY | EnvironmentFlags::MODULE_TYPE_EXTENSION,
            dist_dir: PathId::new(test_path("/root").as_path()),
            source_map: Some(Default::default()),
            ..Default::default()
          }),
          dist_entry: Some(PathId::new(test_path("/root/node.mjs").as_path())),
          content: None,
          asset: None,
          loc: None,
        },
        Entry {
          url: SourceUrl::parse(test_url("file:///root/node.tsx").as_str()).unwrap(),
          target: Arc::new(Target {
            environment: Environment::Node,
            output_format: crate::OutputFormat::Commonjs,
            include_node_modules: crate::IncludeNodeModules::Bool(false),
            flags: EnvironmentFlags::IS_LIBRARY | EnvironmentFlags::MODULE_TYPE_EXTENSION,
            dist_dir: PathId::new(test_path("/root").as_path()),
            source_map: Some(Default::default()),
            ..Default::default()
          }),
          dist_entry: Some(PathId::new(test_path("/root/node.cjs").as_path())),
          content: None,
          asset: None,
          loc: None,
        },
        Entry {
          url: SourceUrl::parse(test_url("file:///root/browser.tsx").as_str()).unwrap(),
          target: Arc::new(Target {
            output_format: crate::OutputFormat::Esmodule,
            flags: EnvironmentFlags::IS_LIBRARY | EnvironmentFlags::MODULE_TYPE_EXTENSION,
            include_node_modules: crate::IncludeNodeModules::Bool(false),
            dist_dir: PathId::new(test_path("/root").as_path()),
            source_map: Some(Default::default()),
            ..Default::default()
          }),
          dist_entry: Some(PathId::new(test_path("/root/browser.mjs").as_path())),
          content: None,
          asset: None,
          loc: None,
        },
        Entry {
          url: SourceUrl::parse(test_url("file:///root/browser.tsx").as_str()).unwrap(),
          target: Arc::new(Target {
            output_format: crate::OutputFormat::Commonjs,
            flags: EnvironmentFlags::IS_LIBRARY | EnvironmentFlags::MODULE_TYPE_EXTENSION,
            include_node_modules: crate::IncludeNodeModules::Bool(false),
            dist_dir: PathId::new(test_path("/root").as_path()),
            source_map: Some(Default::default()),
            ..Default::default()
          }),
          dist_entry: Some(PathId::new(test_path("/root/browser.cjs").as_path())),
          content: None,
          asset: None,
          loc: None,
        },
      ],
    );

    test(
      r#"
    {
      "exports": {
        "source": "./entry.tsx",
        "node": {
          "import": "./node.mjs",
          "require": "./node.cjs"
        },
        "browser": {
          "import": "./browser.mjs",
          "require": "./browser.cjs"
        }
      }
    }"#,
      vec![
        Entry {
          url: SourceUrl::parse(test_url("file:///root/entry.tsx").as_str()).unwrap(),
          target: Arc::new(Target {
            environment: Environment::Node,
            output_format: crate::OutputFormat::Esmodule,
            flags: EnvironmentFlags::IS_LIBRARY | EnvironmentFlags::MODULE_TYPE_EXTENSION,
            include_node_modules: crate::IncludeNodeModules::Bool(false),
            dist_dir: PathId::new(test_path("/root").as_path()),
            source_map: Some(Default::default()),
            ..Default::default()
          }),
          dist_entry: Some(PathId::new(test_path("/root/node.mjs").as_path())),
          content: None,
          asset: None,
          loc: None,
        },
        Entry {
          url: SourceUrl::parse(test_url("file:///root/entry.tsx").as_str()).unwrap(),
          target: Arc::new(Target {
            environment: Environment::Node,
            output_format: crate::OutputFormat::Commonjs,
            flags: EnvironmentFlags::IS_LIBRARY | EnvironmentFlags::MODULE_TYPE_EXTENSION,
            include_node_modules: crate::IncludeNodeModules::Bool(false),
            dist_dir: PathId::new(test_path("/root").as_path()),
            source_map: Some(Default::default()),
            ..Default::default()
          }),
          dist_entry: Some(PathId::new(test_path("/root/node.cjs").as_path())),
          content: None,
          asset: None,
          loc: None,
        },
        Entry {
          url: SourceUrl::parse(test_url("file:///root/entry.tsx").as_str()).unwrap(),
          target: Arc::new(Target {
            output_format: crate::OutputFormat::Esmodule,
            flags: EnvironmentFlags::IS_LIBRARY | EnvironmentFlags::MODULE_TYPE_EXTENSION,
            include_node_modules: crate::IncludeNodeModules::Bool(false),
            dist_dir: PathId::new(test_path("/root").as_path()),
            source_map: Some(Default::default()),
            ..Default::default()
          }),
          dist_entry: Some(PathId::new(test_path("/root/browser.mjs").as_path())),
          content: None,
          asset: None,
          loc: None,
        },
        Entry {
          url: SourceUrl::parse(test_url("file:///root/entry.tsx").as_str()).unwrap(),
          target: Arc::new(Target {
            output_format: crate::OutputFormat::Commonjs,
            flags: EnvironmentFlags::IS_LIBRARY | EnvironmentFlags::MODULE_TYPE_EXTENSION,
            include_node_modules: crate::IncludeNodeModules::Bool(false),
            dist_dir: PathId::new(test_path("/root").as_path()),
            source_map: Some(Default::default()),
            ..Default::default()
          }),
          dist_entry: Some(PathId::new(test_path("/root/browser.cjs").as_path())),
          content: None,
          asset: None,
          loc: None,
        },
      ],
    );

    test(
      r#"
    {
      "exports": {
        "source": "./foo.tsx",
        "default": "./dist.js"
      },
      "engines": {
        "node": ">= 20"
      }
    }"#,
      vec![Entry {
        url: SourceUrl::parse(test_url("file:///root/foo.tsx").as_str()).unwrap(),
        target: Arc::new(Target {
          environment: Environment::Node,
          output_format: crate::OutputFormat::Commonjs,
          include_node_modules: crate::IncludeNodeModules::Bool(false),
          flags: EnvironmentFlags::IS_LIBRARY,
          engines: crate::Engines {
            node: Some(Version::new(NonZero::new(20).unwrap(), 0)),
            ..Default::default()
          },
          dist_dir: PathId::new(test_path("/root").as_path()),
          source_map: Some(Default::default()),
          ..Default::default()
        }),
        dist_entry: Some(PathId::new(test_path("/root/dist.js").as_path())),
        content: None,
        asset: None,
        loc: None,
      }],
    );

    test(
      r#"
    {
      "exports": {
        "source": "./foo.tsx",
        "default": "./dist.js"
      },
      "engines": {
        "browsers": "Chrome 100"
      }
    }"#,
      vec![Entry {
        url: SourceUrl::parse(test_url("file:///root/foo.tsx").as_str()).unwrap(),
        target: Arc::new(Target {
          environment: Environment::Browser,
          output_format: crate::OutputFormat::Commonjs,
          flags: EnvironmentFlags::IS_LIBRARY,
          include_node_modules: crate::IncludeNodeModules::Bool(false),
          engines: crate::Engines {
            browsers: crate::Browsers {
              chrome: Some(Version::new(NonZero::new(100).unwrap(), 0)),
              ..Default::default()
            },
            ..Default::default()
          },
          dist_dir: PathId::new(test_path("/root").as_path()),
          source_map: Some(Default::default()),
          ..Default::default()
        }),
        dist_entry: Some(PathId::new(test_path("/root/dist.js").as_path())),
        content: None,
        asset: None,
        loc: None,
      }],
    );

    test(
      r#"
    {
      "source": "./foo.tsx",
      "main": "./dist.js",
      "module": "./module.js",
      "browserslist": "Chrome 100"
    }"#,
      vec![
        Entry {
          url: SourceUrl::parse(test_url("file:///root/foo.tsx").as_str()).unwrap(),
          target: Arc::new(Target {
            environment: Environment::Browser,
            output_format: crate::OutputFormat::Commonjs,
            flags: EnvironmentFlags::IS_LIBRARY,
            include_node_modules: crate::IncludeNodeModules::Bool(false),
            engines: crate::Engines {
              browsers: crate::Browsers {
                chrome: Some(Version::new(NonZero::new(100).unwrap(), 0)),
                ..Default::default()
              },
              ..Default::default()
            },
            dist_dir: PathId::new(test_path("/root").as_path()),
            source_map: Some(Default::default()),
            ..Default::default()
          }),
          dist_entry: Some(PathId::new(test_path("/root/dist.js").as_path())),
          content: None,
          asset: None,
          loc: None,
        },
        Entry {
          url: SourceUrl::parse(test_url("file:///root/foo.tsx").as_str()).unwrap(),
          target: Arc::new(Target {
            environment: Environment::Browser,
            output_format: crate::OutputFormat::Esmodule,
            flags: EnvironmentFlags::IS_LIBRARY,
            include_node_modules: crate::IncludeNodeModules::Bool(false),
            engines: crate::Engines {
              browsers: crate::Browsers {
                chrome: Some(Version::new(NonZero::new(100).unwrap(), 0)),
                ..Default::default()
              },
              ..Default::default()
            },
            dist_dir: PathId::new(test_path("/root").as_path()),
            source_map: Some(Default::default()),
            ..Default::default()
          }),
          dist_entry: Some(PathId::new(test_path("/root/module.js").as_path())),
          content: None,
          asset: None,
          loc: None,
        },
      ],
    );

    test(
      r#"
    {
      "exports": {
        "./foo": {
          "source": "./foo.tsx",
          "default": "./foo.mjs"
        },
        "./bar": {
          "source": "./bar.tsx",
          "default": "./bar.mjs"
        }
      }
    }"#,
      vec![
        Entry {
          url: SourceUrl::parse(test_url("file:///root/foo.tsx").as_str()).unwrap(),
          target: Arc::new(Target {
            environment: Environment::Browser,
            output_format: crate::OutputFormat::Esmodule,
            flags: EnvironmentFlags::IS_LIBRARY | EnvironmentFlags::MODULE_TYPE_EXTENSION,
            include_node_modules: crate::IncludeNodeModules::Bool(false),
            dist_dir: PathId::new(test_path("/root").as_path()),
            source_map: Some(Default::default()),
            ..Default::default()
          }),
          dist_entry: Some(PathId::new(test_path("/root/foo.mjs").as_path())),
          content: None,
          asset: None,
          loc: None,
        },
        Entry {
          url: SourceUrl::parse(test_url("file:///root/bar.tsx").as_str()).unwrap(),
          target: Arc::new(Target {
            environment: Environment::Browser,
            output_format: crate::OutputFormat::Esmodule,
            flags: EnvironmentFlags::IS_LIBRARY | EnvironmentFlags::MODULE_TYPE_EXTENSION,
            include_node_modules: crate::IncludeNodeModules::Bool(false),
            dist_dir: PathId::new(test_path("/root").as_path()),
            source_map: Some(Default::default()),
            ..Default::default()
          }),
          dist_entry: Some(PathId::new(test_path("/root/bar.mjs").as_path())),
          content: None,
          asset: None,
          loc: None,
        },
      ],
    );

    test(
      r#"
    {
      "exports": {
        "source": "./src/*.tsx",
        "default": "./dist/*.mjs"
      }
    }"#,
      vec![
        Entry {
          url: SourceUrl::parse(test_url("file:///root/src/bar.tsx").as_str()).unwrap(),
          target: Arc::new(Target {
            environment: Environment::Browser,
            output_format: crate::OutputFormat::Esmodule,
            flags: EnvironmentFlags::IS_LIBRARY | EnvironmentFlags::MODULE_TYPE_EXTENSION,
            include_node_modules: crate::IncludeNodeModules::Bool(false),
            dist_dir: PathId::new(test_path("/root/dist").as_path()),
            source_map: Some(Default::default()),
            ..Default::default()
          }),
          dist_entry: Some(PathId::new(test_path("/root/dist/bar.mjs").as_path())),
          content: None,
          asset: None,
          loc: None,
        },
        Entry {
          url: SourceUrl::parse(test_url("file:///root/src/foo.tsx").as_str()).unwrap(),
          target: Arc::new(Target {
            environment: Environment::Browser,
            output_format: crate::OutputFormat::Esmodule,
            flags: EnvironmentFlags::IS_LIBRARY | EnvironmentFlags::MODULE_TYPE_EXTENSION,
            include_node_modules: crate::IncludeNodeModules::Bool(false),
            dist_dir: PathId::new(test_path("/root/dist").as_path()),
            source_map: Some(Default::default()),
            ..Default::default()
          }),
          dist_entry: Some(PathId::new(test_path("/root/dist/foo.mjs").as_path())),
          content: None,
          asset: None,
          loc: None,
        },
      ],
    );

    test(
      r#"
    {
      "exports": {
        "source": "./src/index.tsx",
        "custom": "./dist/index.js"
      },
      "targets": {
        "custom": {
          "outputFormat": "esmodule",
          "engines": {
            "browsers": "Chrome >= 79"
          }
        }
      }
    }"#,
      vec![Entry {
        url: SourceUrl::parse(test_url("file:///root/src/index.tsx").as_str()).unwrap(),
        target: Arc::new(Target {
          environment: Environment::Browser,
          output_format: crate::OutputFormat::Esmodule,
          flags: EnvironmentFlags::IS_LIBRARY,
          include_node_modules: crate::IncludeNodeModules::Bool(false),
          engines: crate::Engines {
            browsers: crate::Browsers {
              chrome: Some(Version::new(NonZero::new(79).unwrap(), 0)),
              ..Default::default()
            },
            ..Default::default()
          },
          dist_dir: PathId::new(test_path("/root/dist").as_path()),
          source_map: Some(Default::default()),
          ..Default::default()
        }),
        dist_entry: Some(PathId::new(test_path("/root/dist/index.js").as_path())),
        content: None,
        asset: None,
        loc: None,
      }],
    );

    test(
      r#"
    {
      "exports": {
        "source": "./src/index.tsx",
        "custom1": {
          "custom2": "./dist/index.js"
        }
      },
      "targets": {
        "custom1": {
          "outputFormat": "esmodule"
        },
        "custom2": {
          "engines": {
            "browsers": ["Chrome >= 79"]
          }
        }
      }
    }"#,
      vec![Entry {
        url: SourceUrl::parse(test_url("file:///root/src/index.tsx").as_str()).unwrap(),
        target: Arc::new(Target {
          environment: Environment::Browser,
          output_format: crate::OutputFormat::Esmodule,
          flags: EnvironmentFlags::IS_LIBRARY,
          include_node_modules: crate::IncludeNodeModules::Bool(false),
          engines: crate::Engines {
            browsers: crate::Browsers {
              chrome: Some(Version::new(NonZero::new(79).unwrap(), 0)),
              ..Default::default()
            },
            ..Default::default()
          },
          dist_dir: PathId::new(test_path("/root/dist").as_path()),
          source_map: Some(Default::default()),
          ..Default::default()
        }),
        dist_entry: Some(PathId::new(test_path("/root/dist/index.js").as_path())),
        content: None,
        asset: None,
        loc: None,
      }],
    );

    test(
      r#"
    {
      "exports": {
        "source": "./style/index.ts",
        "import": "./style/dist/index.mjs"
      }
    }"#,
      vec![Entry {
        url: SourceUrl::parse(test_url("file:///root/style/index.ts").as_str()).unwrap(),
        target: Arc::new(Target {
          environment: Environment::Browser,
          output_format: crate::OutputFormat::Esmodule,
          flags: EnvironmentFlags::IS_LIBRARY | EnvironmentFlags::MODULE_TYPE_EXTENSION,
          include_node_modules: crate::IncludeNodeModules::Bool(false),
          dist_dir: PathId::new(test_path("/root/style/dist").as_path()),
          source_map: Some(Default::default()),
          ..Default::default()
        }),
        dist_entry: Some(PathId::new(
          test_path("/root/style/dist/index.mjs").as_path(),
        )),
        content: None,
        asset: None,
        loc: None,
      }],
    );

    test(
      r#"
    {
      "exports": {
        "source": "./style/index.ts",
        "import": "./style/dist/index.mjs"
      },
      "targets": {
        "import": false
      }
    }"#,
      vec![],
    );
  }

  #[test]
  fn test_resolve_package_entries_source_outside_package_dir() {
    // A `"source"` field that resolves outside the package directory (e.g. `"../foo.tsx"`)
    // must produce a diagnostic instead of panicking in `dist_dir_entry`'s `strip_prefix`.
    let fs = MemoryFileSystem::new();
    fs.create_dir(PathId::new(&test_path("/root"))).unwrap();
    fs.write(
      PathId::new(test_path("/root/package.json").as_path()),
      &br#"
    {
      "source": "../outside.tsx",
      "main": "./dist.js"
    }"#
        .to_vec(),
    )
    .unwrap();
    fs.write(
      PathId::new(test_path("/outside.tsx").as_path()),
      &Vec::new(),
    )
    .unwrap();
    let fs = Arc::new(fs);
    let result = resolve_entries(
      &vec![test_path("/root").to_string_lossy().into_owned()],
      &crate::BuildOptions {
        input_fs: fs.clone(),
        output_fs: fs,
        env: HashMap::new(),
        log_level: crate::LogLevel::Error,
        mode: crate::BuildMode::Development,
        optimize: None,
        content_hash: None,
        config: None,
        cwd: PathId::new(&std::env::current_dir().unwrap()),
        source_map: Some(Default::default()),
        dist_dir: None,
        public_url: Default::default(),
        hmr: None,
        reporters: Vec::new(),
      },
    );
    assert!(result.is_err());
  }

  #[test]
  fn test_node_file_entry_output_format_follows_package_type() {
    let output_format = |pkg: &str, entry: &str| {
      let fs = MemoryFileSystem::new();
      fs.create_dir(PathId::new(&test_path("/root"))).unwrap();
      fs.write(
        PathId::new(test_path("/root/package.json").as_path()),
        &pkg.as_bytes().to_vec(),
      )
      .unwrap();
      fs.write(
        PathId::new(&test_path("/root").as_path().join(entry)),
        &Vec::new(),
      )
      .unwrap();
      let fs = Arc::new(fs);
      let (entries, _) = resolve_entries(
        &vec![
          test_path(&format!("/root/{entry}"))
            .to_string_lossy()
            .into_owned(),
        ],
        &crate::BuildOptions {
          input_fs: fs.clone(),
          output_fs: fs,
          env: HashMap::new(),
          log_level: crate::LogLevel::Error,
          mode: crate::BuildMode::Development,
          optimize: None,
          content_hash: None,
          config: None,
          cwd: PathId::new(test_path("/root").as_path()),
          source_map: None,
          dist_dir: None,
          public_url: Default::default(),
          hmr: None,
          reporters: Vec::new(),
        },
      )
      .unwrap();
      assert_eq!(entries.len(), 1);
      entries[0].target.output_format
    };

    let node = r#"{"engines":{"node":">=22"}}"#;
    let node_module = r#"{"type":"module","engines":{"node":">=22"}}"#;
    assert_eq!(
      output_format(node_module, "index.js"),
      crate::OutputFormat::Esmodule
    );
    assert_eq!(
      output_format(node_module, "index.cjs"),
      crate::OutputFormat::Commonjs
    );
    assert_eq!(
      output_format(node, "index.js"),
      crate::OutputFormat::Commonjs
    );
    assert_eq!(
      output_format(
        r#"{"type":"module","targets":{"default":{"context":"react-server"}}}"#,
        "index.js"
      ),
      crate::OutputFormat::Esmodule
    );
    // Browser scripts are loaded by pages, which decide how to load them.
    assert_eq!(
      output_format(r#"{"type":"module"}"#, "index.js"),
      crate::OutputFormat::Global
    );
  }

  #[test]
  fn test_default_target_context_for_file_entry() {
    let fs = MemoryFileSystem::new();
    fs.create_dir(PathId::new(&test_path("/root"))).unwrap();
    fs.write(
      PathId::new(test_path("/root/package.json").as_path()),
      &br#"{"targets":{"default":{"context":"react-server"}}}"#.to_vec(),
    )
    .unwrap();
    fs.write(
      PathId::new(test_path("/root/index.jsx").as_path()),
      &Vec::new(),
    )
    .unwrap();
    let fs = Arc::new(fs);
    let (entries, _) = resolve_entries(
      &vec![test_path("/root/index.jsx").to_string_lossy().into_owned()],
      &crate::BuildOptions {
        input_fs: fs.clone(),
        output_fs: fs,
        env: HashMap::new(),
        log_level: crate::LogLevel::Error,
        mode: crate::BuildMode::Development,
        optimize: None,
        content_hash: None,
        config: None,
        cwd: PathId::new(test_path("/root").as_path()),
        source_map: None,
        dist_dir: None,
        public_url: Default::default(),
        hmr: None,
        reporters: Vec::new(),
      },
    )
    .unwrap();

    assert_eq!(entries.len(), 1);
    // Shorthand for Node with the condition.
    assert_eq!(entries[0].target.environment, Environment::Node);
    assert!(entries[0].target.is_react_server());
    assert_eq!(
      entries[0].target.output_format,
      crate::OutputFormat::Commonjs
    );
    assert!(
      !entries[0]
        .target
        .flags
        .contains(EnvironmentFlags::IS_LIBRARY)
    );
  }

  /// Resolves `/root/{entry}` with the given package.json, returning each entry's target.
  fn file_entry_targets(pkg: &str, entry: &str, dist_dir: Option<&str>) -> Vec<Arc<Target>> {
    let fs = MemoryFileSystem::new();
    fs.create_dir(PathId::new(&test_path("/root"))).unwrap();
    fs.write(
      PathId::new(test_path("/root/package.json").as_path()),
      &pkg.as_bytes().to_vec(),
    )
    .unwrap();
    fs.write(
      PathId::new(&test_path("/root").as_path().join(entry)),
      &Vec::new(),
    )
    .unwrap();
    let fs = Arc::new(fs);
    let (entries, _) = resolve_entries(
      &vec![
        test_path(&format!("/root/{entry}"))
          .to_string_lossy()
          .into_owned(),
      ],
      &crate::BuildOptions {
        input_fs: fs.clone(),
        output_fs: fs,
        env: HashMap::new(),
        log_level: crate::LogLevel::Error,
        mode: crate::BuildMode::Production,
        optimize: None,
        content_hash: None,
        config: None,
        cwd: PathId::new(test_path("/root").as_path()),
        source_map: None,
        dist_dir: dist_dir.map(|dir| PathId::new(test_path(dir).as_path())),
        public_url: Default::default(),
        hmr: None,
        reporters: Vec::new(),
      },
    )
    .unwrap();
    entries.into_iter().map(|entry| entry.target).collect()
  }

  #[test]
  fn test_file_entry_target_dist_dir() {
    let dist_dirs = |pkg: &str, dist_dir: Option<&str>| -> Vec<PathId> {
      file_entry_targets(pkg, "index.html", dist_dir)
        .iter()
        .map(|target| target.dist_dir)
        .collect()
    };
    let dir = |dir: &str| PathId::new(test_path(dir).as_path());

    assert_eq!(dist_dirs(r#"{}"#, None), vec![dir("/root/dist")]);
    assert_eq!(dist_dirs(r#"{}"#, Some("/out")), vec![dir("/out")]);
    assert_eq!(
      dist_dirs(r#"{"targets":{"default":{}}}"#, Some("/out")),
      vec![dir("/out")]
    );

    // Multiple targets build into a subdirectory each, unless they declare a `distDir`, which is
    // relative to the package and takes precedence over `--dist-dir`.
    let pkg = r#"{"targets":{"modern":{},"legacy":{"distDir":"./build/legacy"}}}"#;
    assert_eq!(
      dist_dirs(pkg, None),
      vec![dir("/root/dist/modern"), dir("/root/build/legacy")]
    );
    assert_eq!(
      dist_dirs(pkg, Some("/out")),
      vec![dir("/out/modern"), dir("/root/build/legacy")]
    );

    // Targets set to `false` are skipped.
    assert_eq!(
      dist_dirs(r#"{"targets":{"types":false,"app":{}}}"#, None),
      vec![dir("/root/dist")]
    );
    assert_eq!(
      dist_dirs(r#"{"targets":{"types":false}}"#, None),
      vec![dir("/root/dist")]
    );
  }

  #[test]
  fn test_file_entry_target_engines() {
    let targets = file_entry_targets(
      r#"{
        "browserslist": "Chrome 100",
        "targets": {
          "modern": {},
          "legacy": {"engines": {"browsers": "Chrome 60"}}
        }
      }"#,
      "index.html",
      None,
    );
    let chrome = |target: &Target| target.engines.browsers.chrome.clone();
    assert_eq!(targets.len(), 2);
    assert_eq!(
      chrome(&targets[0]),
      Some(Version::new(NonZero::new(100).unwrap(), 0))
    );
    assert_eq!(
      chrome(&targets[1]),
      Some(Version::new(NonZero::new(60).unwrap(), 0))
    );

    // A custom language can compile to JavaScript. Infer the environment from engines
    // even when the entry's extension is unknown.
    let targets = file_entry_targets(
      r#"{"targets": {"server": {"engines": {"node": ">= 20"}}}}"#,
      "index.custom",
      None,
    );
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].environment, Environment::Node);
    assert_eq!(
      targets[0].engines.node,
      Some(Version::new(NonZero::new(20).unwrap(), 0))
    );
  }

  /// Resolves the `/root` package with the given package.json.
  fn package_entries(pkg: &str, dist_dir: Option<&str>) -> Result<Vec<Entry>, crate::Diagnostic> {
    let fs = MemoryFileSystem::new();
    fs.create_dir(PathId::new(&test_path("/root"))).unwrap();
    fs.create_dir(PathId::new(&test_path("/root/src"))).unwrap();
    fs.write(
      PathId::new(test_path("/root/package.json").as_path()),
      &pkg.as_bytes().to_vec(),
    )
    .unwrap();
    fs.write(
      PathId::new(test_path("/root/src/foo.js").as_path()),
      &Vec::new(),
    )
    .unwrap();
    fs.write(
      PathId::new(test_path("/root/src/bar.html").as_path()),
      &Vec::new(),
    )
    .unwrap();
    let fs = Arc::new(fs);
    resolve_entries(
      &vec![test_path("/root").to_string_lossy().into_owned()],
      &crate::BuildOptions {
        input_fs: fs.clone(),
        output_fs: fs,
        env: HashMap::new(),
        log_level: crate::LogLevel::Error,
        mode: crate::BuildMode::Development,
        optimize: None,
        content_hash: None,
        config: None,
        cwd: PathId::new(test_path("/root").as_path()),
        source_map: None,
        dist_dir: dist_dir.map(|dir| PathId::new(test_path(dir).as_path())),
        public_url: Default::default(),
        hmr: None,
        reporters: Vec::new(),
      },
    )
    .map(|(entries, _)| entries)
  }

  #[test]
  fn test_package_source_app_entries() {
    let entries = package_entries(
      r#"{"source": ["src/foo.js", "src/bar.html"], "browserslist": "Chrome 100"}"#,
      None,
    )
    .unwrap();
    let urls: Vec<_> = entries.iter().map(|e| e.url.to_string()).collect();
    assert_eq!(
      urls,
      vec![
        test_url("file:///root/src/foo.js").as_str(),
        test_url("file:///root/src/bar.html").as_str()
      ]
    );
    for entry in &entries {
      assert_eq!(
        entry.target.dist_dir,
        PathId::new(test_path("/root/dist").as_path())
      );
      assert_eq!(
        entry.target.engines.browsers.chrome,
        Some(Version::new(NonZero::new(100).unwrap(), 0))
      );
      assert!(!entry.target.flags.contains(EnvironmentFlags::IS_LIBRARY));
    }

    // `--dist-dir` and targets apply as for CLI entries.
    let entries = package_entries(
      r#"{"source": "src/foo.js", "engines": {"node": ">= 20"}, "targets": {"a": {}, "b": {}}}"#,
      Some("/out"),
    )
    .unwrap();
    let targets: Vec<_> = entries
      .iter()
      .map(|e| (e.target.dist_dir, e.target.environment))
      .collect();
    assert_eq!(
      targets,
      vec![
        (
          PathId::new(test_path("/out/a").as_path()),
          Environment::Node
        ),
        (
          PathId::new(test_path("/out/b").as_path()),
          Environment::Node
        )
      ]
    );

    // Library outputs need a single source.
    assert!(
      package_entries(
        r#"{"source": ["src/foo.js"], "main": "dist/main.js"}"#,
        None
      )
      .is_ok()
    );
    assert!(
      package_entries(
        r#"{"source": ["src/foo.js", "src/bar.html"], "main": "dist/main.js"}"#,
        None
      )
      .is_err()
    );
  }

  #[test]
  fn test_types_outputs_are_skipped() {
    let entries = package_entries(
      r#"{
        "source": "src/foo.js",
        "main": "dist/main.js",
        "types": "dist/main.d.ts",
        "exports": {
          "source": "./src/foo.js",
          "types": "./dist/index.d.ts",
          "import": {
            "types": "./dist/index.d.mts",
            "default": "./dist/index.mjs"
          }
        }
      }"#,
      None,
    )
    .unwrap();
    let dist_entries: Vec<_> = entries
      .iter()
      .map(|e| e.dist_entry.unwrap().to_path_buf())
      .collect();
    assert_eq!(
      dist_entries,
      vec![
        test_path("/root/dist/index.mjs").as_path().to_path_buf(),
        test_path("/root/dist/main.js").as_path().to_path_buf()
      ]
    );
  }

  #[test]
  fn test_target_optimize() {
    let optimized = |pkg: &str, mode: crate::BuildMode, optimize: Option<bool>| -> Vec<bool> {
      let fs = MemoryFileSystem::new();
      fs.create_dir(PathId::new(&test_path("/root"))).unwrap();
      fs.write(
        PathId::new(test_path("/root/package.json").as_path()),
        &pkg.as_bytes().to_vec(),
      )
      .unwrap();
      fs.write(
        PathId::new(test_path("/root/foo.js").as_path()),
        &Vec::new(),
      )
      .unwrap();
      let fs = Arc::new(fs);
      let input = if pkg.contains("exports") {
        "/root"
      } else {
        "/root/foo.js"
      };
      let (entries, _) = resolve_entries(
        &vec![test_path(input).to_string_lossy().into_owned()],
        &crate::BuildOptions {
          input_fs: fs.clone(),
          output_fs: fs,
          env: HashMap::new(),
          log_level: crate::LogLevel::Error,
          mode,
          optimize,
          content_hash: None,
          config: None,
          cwd: PathId::new(test_path("/root").as_path()),
          source_map: None,
          dist_dir: None,
          public_url: Default::default(),
          hmr: None,
          reporters: Vec::new(),
        },
      )
      .unwrap();
      entries
        .iter()
        .map(|e| e.target.flags.contains(EnvironmentFlags::SHOULD_OPTIMIZE))
        .collect()
    };
    use crate::BuildMode::{Development, Production};

    // Apps are optimized in production unless `optimize` is false.
    let app = r#"{"targets": {"a": {}, "b": {"optimize": false}, "c": {"optimize": true}}}"#;
    assert_eq!(optimized(app, Production, None), vec![true, false, true]);
    assert_eq!(optimized(app, Development, None), vec![false, false, false]);
    assert_eq!(
      optimized(app, Production, Some(false)),
      vec![false, false, false]
    );

    // Libraries are only optimized when `optimize` is true or for the `production` condition.
    let library = r#"{
      "exports": {
        "source": "./foo.js",
        "import": "./dist/foo.mjs",
        "require": "./dist/foo.cjs",
        "production": "./dist/foo.production.js",
        "development": "./dist/foo.development.js"
      },
      "targets": {"import": {"optimize": true}, "development": {"optimize": false}}
    }"#;
    assert_eq!(
      optimized(library, Production, None),
      vec![true, false, true, false]
    );
    assert_eq!(
      optimized(library, Development, None),
      vec![false, false, false, false]
    );
    assert_eq!(
      optimized(library, Development, Some(true)),
      vec![true, false, true, false]
    );
  }

  fn memory_options(fs: Arc<MemoryFileSystem>, cwd: &str) -> crate::BuildOptions {
    crate::BuildOptions {
      input_fs: fs.clone(),
      output_fs: fs,
      env: HashMap::new(),
      log_level: crate::LogLevel::Error,
      mode: crate::BuildMode::Development,
      optimize: None,
      content_hash: None,
      config: None,
      cwd: PathId::new(&test_path(cwd)),
      source_map: None,
      dist_dir: None,
      public_url: Default::default(),
      hmr: None,
      reporters: Vec::new(),
    }
  }

  /// Resolves the project directory to a generated entry, as a framework would when the project
  /// has none of its own, and leaves everything else to the next resolver.
  struct GeneratedEntryResolver;

  impl super::EntryResolver for GeneratedEntryResolver {
    fn resolve(
      &self,
      path: PathId,
      options: &ParcelOptions,
    ) -> Result<Option<Vec<Entry>>, crate::DiagnosticList> {
      if path != options.cwd {
        return Ok(None);
      }
      let target = Arc::new(Target {
        dist_dir: options.project_root.child("dist"),
        ..Default::default()
      });
      let url = SourceUrl::from_path(&options.project_root.child("entry.js"));
      Ok(Some(vec![Entry::file(url, target).with_content(Arc::new(
        crate::BufferContent::new_string("export default 'generated';".into()),
      ))]))
    }
  }

  fn memory_project() -> Arc<MemoryFileSystem> {
    let fs = MemoryFileSystem::new();
    fs.create_dir_all(PathId::new(&test_path("/root/src")))
      .unwrap();
    fs.write(PathId::new(&test_path("/root/yarn.lock")), b"")
      .unwrap();
    fs.write(PathId::new(&test_path("/root/src/a.js")), b"")
      .unwrap();
    Arc::new(fs)
  }

  #[test]
  fn find_project_root_recognizes_bun_lockfiles() {
    for lockfile in ["bun.lock", "bun.lockb"] {
      let fs = MemoryFileSystem::new();
      fs.create_dir_all(PathId::new(&test_path("/root/app/src")))
        .unwrap();
      fs.write(PathId::new(&test_path("/root/package-lock.json")), b"")
        .unwrap();
      fs.write(
        PathId::new(&test_path(&format!("/root/app/{lockfile}"))),
        b"",
      )
      .unwrap();
      fs.write(PathId::new(&test_path("/root/app/src/a.js")), b"")
        .unwrap();

      let entries = vec![PathId::new(&test_path("/root/app/src/a.js"))];
      let root = super::find_project_root(
        &fs,
        &entries,
        PathId::new(&test_path("/root/app")),
      );
      assert_eq!(root, PathId::new(&test_path("/root/app")));
    }
  }

  #[test]
  fn entry_resolvers_resolve_in_order() {
    let fs = memory_project();
    let options = memory_options(fs.clone(), "/root");
    let specifiers = vec![".".to_owned(), "src/a.js".to_owned()];
    let entries = super::expand_entries(&specifiers, &options).unwrap();
    let project_root = super::find_project_root(&*options.input_fs, &entries, options.cwd);
    let options = parcel_options(&options, project_root);
    let resolvers: Vec<Arc<dyn super::EntryResolver>> = vec![
      Arc::new(GeneratedEntryResolver),
      Arc::new(super::DefaultEntryResolver::default()),
    ];
    let entries = super::resolve_entries(&entries, &resolvers, &options).unwrap();

    assert_eq!(entries.len(), 2);
    assert_eq!(
      entries[0].url.to_string(),
      test_url("file:///root/entry.js")
    );
    assert!(!entries[0].is_file());
    assert_eq!(
      entries[1].url.to_string(),
      test_url("file:///root/src/a.js")
    );
    assert!(entries[1].is_file());

    // A generated entry's asset is its content, though there's no file.
    let fs: Arc<dyn FileSystem> = fs;
    let request = entries[0].request(&fs).unwrap();
    assert_eq!(
      String::from_utf8(request.content.read().unwrap().to_vec()).unwrap(),
      "export default 'generated';"
    );
  }

  #[test]
  fn unresolved_entries_fail() {
    let options = memory_options(memory_project(), "/root");
    let entries = super::expand_entries(&["src/a.js".to_owned()], &options).unwrap();
    let options = parcel_options(&options, PathId::new(&test_path("/root")));
    let resolvers: Vec<Arc<dyn super::EntryResolver>> = vec![Arc::new(GeneratedEntryResolver)];
    let error = super::resolve_entries(&entries, &resolvers, &options).unwrap_err();
    assert_eq!(
      error.0[0].message,
      format!(
        "No entry resolver resolved the entry \"{}\"",
        test_path("/root/src/a.js").display()
      )
    );
  }

  fn target_project() -> ParcelOptions {
    let fs = MemoryFileSystem::new();
    fs.create_dir_all(PathId::new(&test_path("/root/src")))
      .unwrap();
    fs.write(
      PathId::new(&test_path("/root/package.json")),
      br#"{"type": "module", "engines": {"node": ">= 18"}}"#,
    )
    .unwrap();
    let mut options = parcel_options(
      &memory_options(Arc::new(fs), "/root"),
      PathId::new(&test_path("/root")),
    );
    options.default_target_options.public_url = "/assets".into();
    options
  }

  #[test]
  fn targets_inherit_defaults() {
    let options = target_project();
    let path = PathId::new(&test_path("/root/src/server.js"));
    let target = super::resolve_target(
      path,
      super::TargetOptions {
        environment: Environment::Node,
        ..Default::default()
      },
      &options,
    )
    .unwrap();
    // From the package: ESM since it's `type: module`, and its node engine.
    assert_eq!(target.output_format, crate::OutputFormat::Esmodule);
    assert_eq!(
      target.engines.node,
      Some(Version::new(NonZero::new(18).unwrap(), 0))
    );
    // From the build's options.
    assert_eq!(target.dist_dir, PathId::new(&test_path("/root/dist")));
    assert_eq!(target.public_url, "/assets");
    assert!(!target.flags.contains(EnvironmentFlags::SHOULD_OPTIMIZE));

    // A browser target has no browsers without a browserslist, but keeps node's engines for code
    // it switches to.
    let target = super::resolve_target(
      path,
      super::TargetOptions {
        environment: Environment::Browser,
        ..Default::default()
      },
      &options,
    )
    .unwrap();
    assert_eq!(
      target.engines.clone().for_context(Environment::Browser),
      crate::Engines::default()
    );
    assert_eq!(
      target.engines.node,
      Some(Version::new(NonZero::new(18).unwrap(), 0))
    );
  }

  #[test]
  fn target_options_override_defaults() {
    let mut options = target_project();
    options.default_target_options.dist_dir = Some(PathId::new(&test_path("/out")));
    let path = PathId::new(&test_path("/root/src/server.js"));

    let target = super::resolve_target(path, super::TargetOptions::default(), &options).unwrap();
    assert_eq!(target.dist_dir, PathId::new(&test_path("/out")));

    let target = super::resolve_target(
      path,
      super::TargetOptions {
        environment: Environment::Node,
        output_format: Some(crate::OutputFormat::Commonjs),
        engines: Some(crate::Engines::default()),
        dist_dir: Some(PathId::new(&test_path("/root/dist/server"))),
        public_url: Some("/".into()),
        should_optimize: Some(true),
        is_library: true,
        ..Default::default()
      },
      &options,
    )
    .unwrap();
    assert_eq!(target.output_format, crate::OutputFormat::Commonjs);
    // Some(Engines::default()) is empty, not the package's.
    assert_eq!(target.engines, crate::Engines::default());
    assert_eq!(
      target.dist_dir,
      PathId::new(&test_path("/root/dist/server"))
    );
    assert_eq!(target.public_url, "/");
    assert!(target.flags.contains(EnvironmentFlags::SHOULD_OPTIMIZE));
    assert!(target.flags.contains(EnvironmentFlags::IS_LIBRARY));
  }

  #[test]
  fn target_output_format_follows_extension() {
    let options = target_project();
    let target = super::resolve_target(
      PathId::new(&test_path("/root/src/server.cjs")),
      super::TargetOptions {
        environment: Environment::Node,
        ..Default::default()
      },
      &options,
    )
    .unwrap();
    assert_eq!(target.output_format, crate::OutputFormat::Commonjs);
    assert!(
      target
        .flags
        .contains(EnvironmentFlags::MODULE_TYPE_EXTENSION)
    );
  }

  #[test]
  fn package_targets_set_defines_and_public_url() {
    let defines = |target: &Target| -> Vec<(String, String)> {
      let defines = target.defines.iter();
      defines.map(|(k, v)| (k.clone(), v.clone())).collect()
    };
    let define = |name: &str, value: &str| (name.to_owned(), value.to_owned());

    // An app's target.
    let targets = file_entry_targets(
      r#"{"targets": {"server": {
        "context": "node",
        "publicUrl": "/assets/",
        "defines": {"__SERVER__": "true", "process.env.API": "\"/api\""},
        "environments": {
          "browser": {"defines": {"__SERVER__": "false"}},
          "bun": {}
        }
      }}}"#,
      "index.js",
      None,
    );
    let [server] = &targets[..] else {
      panic!("expected one target, got {targets:?}");
    };
    assert_eq!(server.public_url, "/assets/");
    let expected = [
      define("__SERVER__", "true"),
      define("process.env.API", "\"/api\""),
    ];
    assert_eq!(defines(server), expected);
    // Other environments have the target's own, unless they set theirs.
    let browser = server.with_environment(Environment::Browser);
    assert_eq!(browser.public_url, "/assets/");
    assert_eq!(defines(&browser), [define("__SERVER__", "false")]);
    let bun = server.with_environment(Environment::Bun);
    assert_eq!(defines(&bun), expected);

    // Library targets, from fields and nested export conditions.
    let entries = package_entries(
      r#"{
        "source": "./src/foo.js",
        "main": "./dist/main.js",
        "exports": {
          "source": "./src/foo.js",
          "node": {"import": "./dist/node.mjs", "require": "./dist/node.cjs"}
        },
        "targets": {
          "main": {"publicUrl": "/main/", "defines": {"TARGET": "'main'"}},
          "node": {"publicUrl": "/node/", "defines": {"TARGET": "'node'"}},
          "require": {"defines": {"TARGET": "'require'"}}
        }
      }"#,
      None,
    )
    .unwrap();
    let mut targets: Vec<_> = entries
      .iter()
      .map(|entry| (&*entry.target.public_url, defines(&entry.target)))
      .collect();
    targets.sort();
    assert_eq!(
      targets,
      [
        ("/main/", vec![define("TARGET", "'main'")]),
        ("/node/", vec![define("TARGET", "'node'")]),
        ("/node/", vec![define("TARGET", "'require'")]),
      ]
    );
  }

  #[test]
  fn package_target_defines_must_be_source_code() {
    for (defines, message) in [
      (
        r#"{"__DEV__": true}"#,
        r#""__DEV__" in a package.json target's "defines" must be a string, but got true"#,
      ),
      (
        r#"["__DEV__"]"#,
        r#"A package.json target's "defines" must be an object of expressions, keyed by name"#,
      ),
    ] {
      for target in [
        format!(r#"{{"defines": {defines}}}"#),
        format!(r#"{{"environments": {{"web-worker": {{"defines": {defines}}}}}}}"#),
      ] {
        let library = format!(
          r#"{{"source": "./src/foo.js", "main": "./dist/foo.js", "targets": {{"main": {target}}}}}"#
        );
        let app = format!(r#"{{"source": "./src/foo.js", "targets": {{"app": {target}}}}}"#);
        for pkg in [library, app] {
          let error = package_entries(&pkg, None).expect_err(&pkg);
          assert_eq!(error.message, message, "{pkg}");
        }
      }
    }
  }

  #[test]
  fn package_targets_configure_other_environments() {
    let entries = |pkg: &str| {
      let fs = MemoryFileSystem::new();
      fs.create_dir(PathId::new(&test_path("/root"))).unwrap();
      fs.write(
        PathId::new(&test_path("/root/package.json")),
        pkg.as_bytes(),
      )
      .unwrap();
      fs.write(PathId::new(&test_path("/root/server.js")), b"")
        .unwrap();
      resolve_entries(
        &vec![test_path("/root/server.js").to_string_lossy().into_owned()],
        &memory_options(Arc::new(fs), "/root"),
      )
      .map(|(entries, _)| entries)
    };

    let resolved = entries(
      r#"{"targets": {"server": {
        "context": "node",
        "outputFormat": "commonjs",
        "distDir": "./dist/server",
        "environments": {
          "browser": {"distDir": "./dist/browser", "publicUrl": "/static/"},
          "bun": {}
        }
      }}}"#,
    )
    .unwrap();
    let [server] = &resolved[..] else {
      panic!("expected one entry, got {resolved:?}");
    };
    let server = &server.target;
    assert_eq!(
      server.dist_dir,
      PathId::new(&test_path("/root/dist/server"))
    );
    let client = server.with_environment(Environment::Browser);
    assert_eq!(
      client.dist_dir,
      PathId::new(&test_path("/root/dist/browser"))
    );
    assert_eq!(client.public_url, "/static/");
    // What an environment leaves out is that of the target derived from the parent target.
    assert_eq!(client.output_format, crate::OutputFormat::Esmodule);
    let bun = server.with_environment(Environment::Bun);
    assert_eq!(bun.dist_dir, server.dist_dir);
    assert_eq!(bun.output_format, crate::OutputFormat::Commonjs);
    assert_eq!(client.with_environment(Environment::Node), *server);

    for pkg in [
      r#"{"targets": {"server": {"context": "node", "environments": [{"context": "browser"}]}}}"#,
      r#"{"targets": {"server": {"context": "node", "environments": {"nowhere": {}}}}}"#,
      r#"{"targets": {"server": {"context": "node", "environments": {"node": {}}}}}"#,
      // A React server on Node is configured by the entry's own conditions.
      r#"{"targets": {"server": {"context": "node", "environments": {"react-server": {}}}}}"#,
      r#"{"targets": {"server": {"context": "node", "environments": {"browser": true}}}}"#,
      // Only browser windows' code can run on the server too.
      r#"{"targets": {"server": {"context": "node", "isomorphic": true}}}"#,
      r#"{"targets": {"server": {"context": "node", "environments": {"web-worker": {"isomorphic": true}}}}}"#,
      r#"{"targets": {"server": {"context": "node", "environments": {"browser": {"isomorphic": "yes"}}}}}"#,
    ] {
      assert!(entries(pkg).is_err(), "{pkg} should be rejected");
    }
  }

  #[test]
  fn rsc_option_configures_react_servers() {
    let resolve = |pkg: &str, entry: &str, rsc: bool| {
      let fs = MemoryFileSystem::new();
      fs.create_dir(PathId::new(&test_path("/root"))).unwrap();
      for (name, content) in [("package.json", pkg), ("index.js", "")] {
        fs.write(
          PathId::new(&test_path(&format!("/root/{name}"))),
          content.as_bytes(),
        )
        .unwrap();
      }
      let options = parcel_options(
        &memory_options(Arc::new(fs), "/root"),
        PathId::new(&test_path("/root")),
      );
      let resolver: super::DefaultEntryResolver =
        serde_json::from_value(serde_json::json!({ "rsc": rsc })).unwrap();
      let entries =
        super::EntryResolver::resolve(&resolver, PathId::new(&test_path(entry)), &options);
      let mut entries = entries.unwrap().unwrap();
      assert_eq!(entries.len(), 1);
      entries.remove(0).target
    };
    let app = |pkg: &str, rsc| resolve(pkg, "/root/index.js", rsc);

    for context in ["node", "bun", "deno", "workerd"] {
      let pkg = format!(
        r#"{{"targets": {{"server": {{
          "context": "{context}",
          "conditions": ["custom"],
          "environments": {{"browser": {{"publicUrl": "/static/"}}}}
        }}}}}}"#
      );
      let server = app(&pkg, true);
      assert!(server.is_react_server());
      assert_eq!(server.conditions.custom(), ["custom"]);
      let client = server.with_environment(Environment::Browser);
      assert!(client.is_react_client() && client.is_isomorphic());
      assert_eq!(client.public_url, "/static/");

      let server = app(&pkg, false);
      assert!(!server.is_react());
      assert!(
        !server
          .with_environment(Environment::Browser)
          .is_isomorphic()
      );
    }

    // Node is the default, and `react-server` is a shorthand for it.
    let server = app(r#"{"engines": {"node": "*"}}"#, true);
    assert!(server.is_react_server());
    let client = server.with_environment(Environment::Browser);
    assert!(client.is_isomorphic());
    assert_eq!(client.with_environment(Environment::Node), server);
    let configured = |context: &str, rsc| {
      app(
        &format!(r#"{{"targets": {{"server": {{"context": "{context}"}}}}}}"#),
        rsc,
      )
    };
    assert_eq!(configured("node", true), configured("react-server", true));
    assert_eq!(app("{}", true), server);

    // The condition alone doesn't make the browser environment isomorphic.
    let condition = configured("react-server", false);
    assert!(condition.is_react_server());
    assert!(
      !condition
        .with_environment(Environment::Browser)
        .is_isomorphic()
    );

    // A page's server environment is a React server, and pages without one don't get one.
    let page = app(
      r#"{"targets": {"page": {"context": "browser", "environments": {"node": {"conditions": ["custom"]}}}}}"#,
      true,
    );
    assert!(page.is_react_client());
    let server = page.react_server().unwrap();
    assert_eq!(server.conditions.custom(), ["custom"]);
    let page = app(r#"{"targets": {"page": {"context": "browser"}}}"#, true);
    assert!(!page.is_react() && !page.is_isomorphic());

    // Libraries are React servers only for the `react-server` condition.
    let library = |exports: &str| {
      let pkg =
        format!(r#"{{"exports": {{"source": "./index.js", {exports}: "./dist/index.js"}}}}"#);
      resolve(&pkg, "/root", true)
    };
    assert!(!library(r#""node""#).is_react());
    assert!(library(r#""react-server""#).is_react_server());
  }

  #[test]
  fn library_fields_configure_other_environments() {
    let entries = package_entries(
      r#"{
        "source": "./src/foo.js",
        "main": "./dist/main.js",
        "module": "./dist/module.js",
        "browser": "./dist/browser.js",
        "engines": {"node": ">= 18"},
        "targets": {
          "main": {"environments": {"browser": {"distDir": "./public", "publicUrl": "/static/"}}},
          "module": {"environments": {"bun": {"publicUrl": "/server/"}}},
          "browser": {"environments": {"web-worker": {"distDir": "./workers"}}}
        }
      }"#,
      None,
    )
    .unwrap();
    let [main, module, browser] = &entries[..] else {
      panic!("expected three library entries, got {entries:?}");
    };
    let client = main.target.with_environment(Environment::Browser);
    assert_eq!(client.dist_dir, PathId::new(&test_path("/root/public")));
    assert_eq!(client.public_url, "/static/");
    assert!(client.flags.contains(EnvironmentFlags::IS_LIBRARY));
    assert_eq!(
      client.include_node_modules,
      crate::IncludeNodeModules::Bool(false)
    );
    assert_eq!(client.with_environment(Environment::Node), main.target);

    // The module field forces ESM even when its output has a .js extension.
    let server = module.target.with_environment(Environment::Bun);
    assert_eq!(server.public_url, "/server/");
    assert_eq!(server.output_format, crate::OutputFormat::Esmodule);
    assert_eq!(server.dist_dir, module.target.dist_dir);
    let worker = browser.target.with_environment(Environment::WebWorker);
    assert_eq!(worker.dist_dir, PathId::new(&test_path("/root/workers")));
  }

  #[test]
  fn library_targets_validate_environments() {
    for pkg in [
      r#"{
        "source": "./src/foo.js", "main": "./dist/foo.js",
        "targets": {"main": {"context": "node", "environments": {"node": {}}}}
      }"#,
      r#"{
        "exports": {"source": "./src/foo.js", "import": "./dist/foo.mjs"},
        "targets": {"import": {"environments": {"web-worker": false}}}
      }"#,
    ] {
      assert!(
        package_entries(pkg, None).is_err(),
        "{pkg} should be rejected"
      );
    }
  }

  #[test]
  fn targets_set_conditions() {
    let fs = MemoryFileSystem::new();
    fs.create_dir_all(PathId::new(&test_path("/root/src")))
      .unwrap();
    // No `type`, so Node code is CommonJS by default.
    fs.write(PathId::new(&test_path("/root/package.json")), b"{}")
      .unwrap();
    let options = parcel_options(
      &memory_options(Arc::new(fs), "/root"),
      PathId::new(&test_path("/root")),
    );
    let path = PathId::new(&test_path("/root/src/server.js"));
    let resolve = |environment| {
      super::resolve_target(
        path,
        super::TargetOptions {
          environment,
          conditions: Some(crate::Conditions::from_names(["custom", "react-server"])),
          ..Default::default()
        },
        &options,
      )
    };

    let node = resolve(Environment::Node).unwrap();
    assert_eq!(node.output_format, crate::OutputFormat::Commonjs);
    assert_eq!(node.conditions.custom(), ["custom"]);
    assert!(
      node
        .conditions
        .contains(crate::ExportsCondition::REACT_SERVER)
    );
    assert_eq!(
      resolve(Environment::Bun).unwrap().output_format,
      crate::OutputFormat::Commonjs
    );

    // Deno and workerd run ES modules.
    assert_eq!(
      resolve(Environment::Deno).unwrap().output_format,
      crate::OutputFormat::Esmodule
    );
    let workerd = Arc::new(resolve(Environment::Workerd).unwrap());
    assert_eq!(workerd.output_format, crate::OutputFormat::Esmodule);
    // Other server environments have the same conditions; browser code doesn't.
    let node = workerd.with_environment(Environment::Node);
    assert_eq!(node.conditions, workerd.conditions);
    let browser = workerd.with_environment(Environment::Browser);
    assert!(browser.conditions.is_empty());
    assert_ne!(workerd, node);
  }

  #[test]
  fn package_targets_set_conditions() {
    let entries = |pkg: &str| {
      let fs = MemoryFileSystem::new();
      fs.create_dir(PathId::new(&test_path("/root"))).unwrap();
      fs.write(
        PathId::new(&test_path("/root/package.json")),
        pkg.as_bytes(),
      )
      .unwrap();
      fs.write(PathId::new(&test_path("/root/server.js")), b"")
        .unwrap();
      resolve_entries(
        &vec![test_path("/root/server.js").to_string_lossy().into_owned()],
        &memory_options(Arc::new(fs), "/root"),
      )
      .map(|(entries, _)| entries)
    };

    let resolved = entries(
      r#"{"targets": {"worker": {
        "context": "workerd",
        "conditions": ["custom"],
        "environments": {"browser": {"conditions": ["client"]}}
      }}}"#,
    )
    .unwrap();
    let [worker] = &resolved[..] else {
      panic!("expected one entry, got {resolved:?}");
    };
    assert_eq!(worker.target.environment, Environment::Workerd);
    assert_eq!(
      worker.target.conditions,
      crate::Conditions::from_names(["custom"])
    );
    assert_eq!(worker.target.output_format, crate::OutputFormat::Esmodule);
    let browser = worker.target.with_environment(Environment::Browser);
    assert_eq!(
      browser.conditions,
      crate::Conditions::from_names(["client"])
    );

    // Library targets, from fields and nested export conditions.
    let library = package_entries(
      r#"{
        "source": "./src/foo.js",
        "main": "./dist/main.js",
        "exports": {
          "source": "./src/foo.js",
          "node": {"import": "./dist/node.mjs", "require": "./dist/node.cjs"}
        },
        "targets": {
          "main": {"conditions": ["main"]},
          "node": {"conditions": ["node-build"]},
          "require": {"conditions": ["require-build"]}
        }
      }"#,
      None,
    )
    .unwrap();
    let mut conditions: Vec<_> = library
      .iter()
      .map(|entry| entry.target.conditions.custom().to_vec())
      .collect();
    conditions.sort();
    assert_eq!(conditions, [["main"], ["node-build"], ["require-build"]]);

    for pkg in [
      r#"{"targets": {"worker": {"context": "lambda"}}}"#,
      r#"{"targets": {"worker": {"context": "node", "conditions": "custom"}}}"#,
    ] {
      assert!(entries(pkg).is_err(), "{pkg} should be rejected");
    }
  }

  #[test]
  fn targets_configure_other_environments() {
    let fs = MemoryFileSystem::new();
    fs.create_dir_all(PathId::new(&test_path("/root/src")))
      .unwrap();
    let options = parcel_options(
      &memory_options(Arc::new(fs), "/root"),
      PathId::new(&test_path("/root")),
    );
    let path = PathId::new(&test_path("/root/src/server.js"));
    let server = |environments| {
      super::resolve_target(
        path,
        super::TargetOptions {
          environment: Environment::Node,
          output_format: Some(crate::OutputFormat::Commonjs),
          include_node_modules: Some(crate::IncludeNodeModules::Bool(false)),
          environments,
          ..Default::default()
        },
        &options,
      )
      .map(Arc::new)
    };
    let browser = |options: super::TargetOptions| super::TargetOptions {
      environment: Environment::Browser,
      ..options
    };

    let target = server(vec![browser(super::TargetOptions {
      public_url: Some("/static/".into()),
      should_optimize: Some(true),
      ..Default::default()
    })])
    .unwrap();
    let client = target.with_environment(Environment::Browser);
    assert_eq!(client.public_url, "/static/");
    assert!(client.flags.contains(EnvironmentFlags::SHOULD_OPTIMIZE));
    assert!(!target.flags.contains(EnvironmentFlags::SHOULD_OPTIMIZE));
    // What it leaves unset is derived from the entry's target, not filled in as for an entry.
    let derived = server(vec![])
      .unwrap()
      .with_environment(Environment::Browser);
    assert_eq!(client.output_format, derived.output_format);
    assert_eq!(client.include_node_modules, derived.include_node_modules);
    assert_eq!(client.dist_dir, target.dist_dir);
    // Switching back restores the entry's target.
    assert_eq!(client.with_environment(Environment::Node), target);

    let errors = [
      vec![super::TargetOptions {
        environment: Environment::Node,
        ..Default::default()
      }],
      vec![browser(Default::default()), browser(Default::default())],
      vec![browser(super::TargetOptions {
        is_library: true,
        ..Default::default()
      })],
      vec![browser(super::TargetOptions {
        environments: vec![Default::default()],
        ..Default::default()
      })],
    ];
    for environments in errors {
      assert!(server(environments).is_err());
    }
  }

  #[test]
  fn targets_keep_engines_for_switched_environments() {
    let fs = MemoryFileSystem::new();
    fs.create_dir_all(PathId::new(&test_path("/root/src")))
      .unwrap();
    fs.write(
      PathId::new(&test_path("/root/package.json")),
      br#"{"browserslist": "chrome 100", "engines": {"node": ">= 18", "electron": ">= 30"}}"#,
    )
    .unwrap();
    let options = parcel_options(
      &memory_options(Arc::new(fs), "/root"),
      PathId::new(&test_path("/root")),
    );
    let version = |major| Some(Version::new(NonZero::new(major).unwrap(), 0));
    let server = |engines| {
      Arc::new(
        super::resolve_target(
          PathId::new(&test_path("/root/src/server.js")),
          super::TargetOptions {
            environment: Environment::Node,
            engines,
            ..Default::default()
          },
          &options,
        )
        .unwrap(),
      )
    };

    // Every kind the package gives, so browser code imported from the server has its browsers.
    let target = server(None);
    assert_eq!(target.engines.node, version(18));
    assert_eq!(target.engines.electron, version(30));
    assert_eq!(target.engines.browsers.chrome, version(100));
    let client = target.with_environment(Environment::Browser);
    assert_eq!(client.engines, target.engines);
    assert_eq!(
      client.engines.clone().for_context(Environment::Browser),
      crate::Engines {
        browsers: target.engines.browsers.clone(),
        ..Default::default()
      }
    );

    // Only browsers' support for features is known: elsewhere it's assumed.
    let old_browsers = crate::Engines {
      browsers: crate::Browsers {
        ie: version(11),
        ..Default::default()
      },
      ..Default::default()
    };
    let target = server(Some(old_browsers));
    assert!(target.supports(crate::EnvironmentFeature::ArrowFunctions));
    assert!(
      !target
        .with_environment(Environment::Browser)
        .supports(crate::EnvironmentFeature::ArrowFunctions)
    );

    // Engines set explicitly replace the package's, for every environment.
    let target = server(Some(crate::Engines::default()));
    assert_eq!(
      target.with_environment(Environment::Browser).engines,
      crate::Engines::default()
    );
  }
}
