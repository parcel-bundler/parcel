use std::{collections::BTreeMap, hash::Hash, num::NonZeroU16, str::FromStr, sync::Arc};

use crate::{
  Conditions, Defines, Diagnostic, ExportsCondition, PathId, SourceUrl, impl_bitflags_serde,
};
use bitflags::bitflags;
use browserslist::Distrib;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct Target {
  pub environment: Environment,
  /// Targets available for environment switches. Static resources and their dependencies
  /// are independent of the entry that requested them.
  pub entry_targets: Option<Arc<EntryTargets>>,
  pub output_format: OutputFormat,
  pub source_type: SourceType,
  pub flags: EnvironmentFlags,
  pub source_map: Option<TargetSourceMapOptions>,
  pub include_node_modules: IncludeNodeModules,
  pub engines: Engines,
  pub dist_dir: PathId,
  pub public_url: String,
  /// The expressions defined for the target's code.
  pub defines: Arc<Defines>,
  /// Conditions to resolve packages' `exports` with, besides those of the environment,
  /// e.g. `react-server`.
  pub conditions: Conditions,
  /// The accumulated style loading condition from the `@import` chain that
  /// loads a stylesheet. Each conditional variant of a stylesheet becomes a
  /// separate asset, transformed and bundled independently; the packager wraps
  /// a variant's rules in the corresponding nested at-rules.
  pub style_condition: Option<Arc<StyleCondition>>,
}

/// Conditions attached to `@import` rules, accumulated along the import chain.
/// Entries use the canonical (minified) serialization, so equal conditions
/// compare equal. Combination happens by nesting at-rules when packaging, so
/// no condition algebra is needed: nested `@media` and `@supports` are
/// conjunctions, and nested `@layer` blocks concatenate layer paths.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct StyleCondition {
  /// `layer(...)` values in nesting order, outermost first.
  pub layers: Vec<StyleLayer>,
  /// Media query lists combined with `and`, sorted and deduplicated.
  pub media: Vec<Box<str>>,
  /// Supports conditions combined with `and`, sorted and deduplicated.
  pub supports: Vec<Box<str>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum StyleLayer {
  /// A named layer path such as `theme.spacing`.
  Named(Box<str>),
  /// An anonymous layer. Every `layer` import site declares a distinct layer,
  /// so the key identifies the site and never compares equal across sites.
  Anonymous(Box<str>),
}

/// The configured target of one environment of an entry, which [`Target`]s are built from.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct TargetConfig {
  pub environment: Environment,
  pub output_format: OutputFormat,
  pub source_type: SourceType,
  pub flags: EnvironmentFlags,
  pub source_map: Option<TargetSourceMapOptions>,
  pub include_node_modules: IncludeNodeModules,
  pub engines: Engines,
  pub dist_dir: PathId,
  pub public_url: String,
  pub defines: Arc<Defines>,
  pub conditions: Conditions,
}

impl TargetConfig {
  /// The target of code in `environment` switched to from code with this target, when it isn't
  /// configured: see [`Target::with_environment`].
  pub fn derive(&self, environment: Environment) -> TargetConfig {
    let mut target = self.clone();
    target.environment = environment;
    target.source_type = SourceType::Module;
    // Only the environment it's set for runs on the server too, not e.g. the workers it starts.
    target.flags.remove(EnvironmentFlags::ISOMORPHIC);
    // The conditions are those of server code, or of browser code: code switched from one to the
    // other has none.
    if environment.is_browser() != self.environment.is_browser() {
      target.conditions = Conditions::default();
    }
    if environment.is_browser() {
      target.output_format = OutputFormat::Esmodule;
      if !self.environment.is_browser() && !self.flags.contains(EnvironmentFlags::IS_LIBRARY) {
        target.include_node_modules = IncludeNodeModules::Bool(true);
      }
    } else if target.output_format == OutputFormat::Global {
      target.output_format = OutputFormat::Esmodule;
    }
    target
  }

  /// See [`Target::is_react_server`].
  fn is_react_server(&self) -> bool {
    is_react_server(self.environment, &self.conditions)
  }

  /// Whether `target` is this configuration's target, apart from its group and style condition.
  fn matches(&self, target: &Target) -> bool {
    self.environment == target.environment
      && self.output_format == target.output_format
      && self.source_type == target.source_type
      && self.flags == target.flags
      && self.source_map == target.source_map
      && self.include_node_modules == target.include_node_modules
      && self.engines == target.engines
      && self.dist_dir == target.dist_dir
      && self.public_url == target.public_url
      && self.defines == target.defines
      && self.conditions == target.conditions
  }

  /// Hashes the same as [`Target::stable_hash`] does its target, without the group.
  fn stable_hash<H: std::hash::Hasher>(&self, project_root: &PathId, state: &mut H) {
    self.environment.hash(state);
    self.output_format.hash(state);
    self.source_type.hash(state);
    self.flags.hash(state);
    self.source_map.hash(state);
    self.include_node_modules.hash(state);
    // Only those for its own environment, which are all that change its output: the others are for
    // code switched to other environments, whose targets hash them.
    self
      .engines
      .clone()
      .for_context(self.environment)
      .hash(state);
    SourceUrl::from_directory_path(&self.dist_dir).stable_hash(project_root, state);
    self.public_url.hash(state);
    self.defines.stable_hash(state);
    stable_hash_conditions(&self.conditions, state);
  }
}

/// The targets an entry resolver configured for an entry: the entry's own first, then any for the
/// environments its code switches to. Targets for other environments derive from the entry's.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct EntryTargets {
  targets: smallvec::SmallVec<[TargetConfig; 1]>,
}

/// An entry with the default target.
impl Default for EntryTargets {
  fn default() -> Self {
    EntryTargets {
      targets: smallvec::smallvec![TargetConfig::default()],
    }
  }
}

impl EntryTargets {
  /// The targets of an entry with the target `entry`, and `others` for other environments. Only
  /// the first configuration for each environment is kept, and they're ordered by environment, so
  /// entries that configure the same targets in any order have equal ones. React servers render
  /// client code, so the browser target of an entry that has one is isomorphic.
  pub fn new(entry: TargetConfig, others: impl IntoIterator<Item = TargetConfig>) -> Arc<Self> {
    let mut targets: smallvec::SmallVec<[TargetConfig; 1]> = smallvec::smallvec![entry];
    for other in others {
      if !targets.iter().any(|t| t.environment == other.environment) {
        targets.push(other);
      }
    }
    targets[1..].sort_by_key(|t| t.environment);
    // TODO(rsc): Move to entry resolver?
    if targets.iter().any(|t| t.is_react_server()) {
      for target in &mut targets {
        if target.environment == Environment::Browser {
          target.flags.insert(EnvironmentFlags::ISOMORPHIC);
        }
      }
    }
    Arc::new(EntryTargets { targets })
  }

  /// The entry's own target's configuration.
  pub fn entry(&self) -> &TargetConfig {
    &self.targets[0]
  }

  /// The configuration for `environment`, if the entry resolver gave one.
  pub fn get(&self, environment: Environment) -> Option<&TargetConfig> {
    self.targets.iter().find(|t| t.environment == environment)
  }

  /// The configuration of the group's server environment, if it has one: the entry's own first.
  fn server(&self) -> Option<&TargetConfig> {
    self.targets.iter().find(|t| t.environment.is_server())
  }

  /// The configuration of the group's React server environment, if it has one.
  /// TODO(rsc): Remove
  fn react_server(&self) -> Option<&TargetConfig> {
    self.targets.iter().find(|t| t.is_react_server())
  }

  /// The entry's target.
  pub fn entry_target(self: &Arc<Self>) -> Target {
    self.build(self.entry())
  }

  /// The target of code in `environment`: the one configured for it, or else one derived from the
  /// entry's (see [`Target::with_environment`]).
  pub fn target(self: &Arc<Self>, environment: Environment) -> Target {
    match self.get(environment) {
      Some(config) => self.build(config),
      None => {
        let mut config = self.entry().derive(environment);
        if environment == Environment::Browser && self.react_server().is_some() {
          config.flags.insert(EnvironmentFlags::ISOMORPHIC);
        }
        self.build(&config)
      }
    }
  }

  fn build(self: &Arc<Self>, config: &TargetConfig) -> Target {
    Target {
      environment: config.environment,
      entry_targets: Some(self.clone()),
      output_format: config.output_format,
      source_type: config.source_type,
      flags: config.flags,
      source_map: config.source_map.clone(),
      include_node_modules: config.include_node_modules.clone(),
      engines: config.engines.clone(),
      dist_dir: config.dist_dir,
      public_url: config.public_url.clone(),
      defines: config.defines.clone(),
      conditions: config.conditions.clone(),
      style_condition: None,
    }
  }

  /// Whether the group is just `target`'s own configuration, so it adds nothing to the target.
  fn is_only(&self, target: &Target) -> bool {
    self.targets.len() == 1 && self.entry().matches(target)
  }

  fn stable_hash<H: std::hash::Hasher>(&self, project_root: &PathId, state: &mut H) {
    for target in &self.targets {
      target.stable_hash(project_root, state);
    }
  }
}

impl Target {
  /// A standalone target has no configured environments to switch to. Derive them
  /// from its own settings if a descendant explicitly requests one.
  pub(crate) fn as_entry_targets(&self) -> Arc<EntryTargets> {
    EntryTargets::new(
      TargetConfig {
        environment: self.environment,
        output_format: self.output_format,
        source_type: self.source_type,
        flags: self.flags,
        source_map: self.source_map.clone(),
        include_node_modules: self.include_node_modules.clone(),
        engines: self.engines.clone(),
        dist_dir: self.dist_dir,
        public_url: self.public_url.clone(),
        defines: self.defines.clone(),
        conditions: self.conditions.clone(),
      },
      [],
    )
  }

  /// The public URL, ending with a slash, to append paths in the dist dir to: `/` when it's empty.
  pub fn base_url(&self) -> String {
    let mut url = self.public_url.clone();
    if !url.ends_with('/') {
      url.push('/');
    }
    url
  }

  /// Whether the public URL is relative to the page, e.g. `./`, rather than empty (the root), a
  /// path, or an absolute URL.
  pub fn has_relative_public_url(&self) -> bool {
    !self.public_url.is_empty()
      && !self.public_url.starts_with('/')
      && url::Url::parse(&self.public_url).is_err()
  }

  pub fn should_scope_hoist(&self) -> bool {
    self.flags.contains(EnvironmentFlags::SHOULD_SCOPE_HOIST)
  }

  /// Documents and static resources use the entry's document environment, regardless of
  /// the importing script's environment or module format. Keep the entry's other targets
  /// so scripts in a document can switch environments.
  pub fn for_document(self: &Arc<Self>) -> Arc<Target> {
    let mut target = self.with_environment(self.environment.document_environment());
    if target.output_format == OutputFormat::Global
      && target.source_type == SourceType::Module
      && !target
        .flags
        .contains(EnvironmentFlags::MODULE_TYPE_EXTENSION)
    {
      return target;
    }

    let document = Arc::make_mut(&mut target);
    document.output_format = OutputFormat::Global;
    document.source_type = SourceType::Module;
    document
      .flags
      .remove(EnvironmentFlags::MODULE_TYPE_EXTENSION);
    target
  }

  /// Static resources use the document's settings without inheriting its entry group.
  /// Do this before collecting dependencies so the entire stylesheet, including its
  /// imports and URLs, can be shared by entries such as a library's main and module.
  pub fn for_static(self: &Arc<Self>) -> Arc<Target> {
    let mut target = self.for_document();
    if target.entry_targets.is_some() {
      let resource = Arc::make_mut(&mut target);
      resource.entry_targets = None;
      resource.flags.remove(EnvironmentFlags::ISOMORPHIC);
      resource.engines = resource.engines.clone().for_context(resource.environment);
      // Defines only replace expressions in code.
      resource.defines = Defines::empty();
    }
    target
  }

  /// Whether an entry's bundle exports the entry's exports, so code outside the build can import
  /// them: for libraries, and ES modules that don't run in browsers, such as a server whose platform
  /// imports its request handler (`export default {fetch}`). Browser bundles that no page Parcel
  /// built loads export their entry's exports too (see the JS packager).
  pub fn exports_entry(&self) -> bool {
    self.flags.contains(EnvironmentFlags::IS_LIBRARY)
      || (self.output_format == OutputFormat::Esmodule && !self.environment.is_browser())
  }

  /// The target of code in `environment`, imported from code with this target, e.g. with
  /// `import x from './x' with {env: 'browser'}` or a "use client" directive.
  ///
  /// It's the target the entry resolver configured for the environment, if any. Otherwise it's
  /// derived from the entry's target, so it's the same whichever environment the code switches
  /// from: everything is inherited except what code in the new environment can't use. Browsers
  /// load ES modules and can't resolve bare specifiers, so browser code is ESM with its
  /// node_modules bundled (except in libraries, whose consumers' bundlers resolve them). Server
  /// code is never a classic script.
  ///
  /// Workers have targets of their own (see the JS transformer), which this doesn't derive.
  pub fn with_environment(self: &Arc<Self>, environment: Environment) -> Arc<Target> {
    if self.environment == environment {
      return self.clone();
    }
    let targets = self
      .entry_targets
      .clone()
      .unwrap_or_else(|| self.as_entry_targets());
    Arc::new(targets.target(environment))
  }

  /// The target of code in the environment `name` names, e.g. in `with {env: 'react-client'}`.
  /// Besides environments' own names, `client` is the browser environment, and `server` is the
  /// entry's server environment, whichever runtime that is. `react-client` and `react-server` are
  /// the same for an entry with a React server.
  pub fn with_named_environment(self: &Arc<Self>, name: &str) -> Result<Arc<Target>, Diagnostic> {
    match name {
      "react-server" => self.react_server().ok_or_else(|| Diagnostic {
        hints: vec![
          "Add the \"react-server\" condition to the entry's target, e.g. `\"conditions\": \
           [\"react-server\"]` in package.json"
            .into(),
        ],
        ..Diagnostic::from_message("The entry has no React server environment".into())
      }),
      "server" => self.server().ok_or_else(|| Diagnostic {
        hints: vec![
          "Set the entry's target's \"context\" to a server environment in package.json, or add one \
           to its \"environments\""
            .into(),
        ],
        ..Diagnostic::from_message("The entry has no server environment".into())
      }),
      "client" | "react-client" => Ok(self.with_environment(Environment::Browser)),
      _ => Ok(self.with_environment(Environment::try_from(name)?)),
    }
  }

  /// The target of the entry's server code, if it has any.
  pub fn server(self: &Arc<Self>) -> Option<Arc<Target>> {
    if self.environment.is_server() {
      return Some(self.clone());
    }
    let config = self.entry_targets.as_ref()?.server()?;
    Some(self.with_environment(config.environment))
  }

  /// The target of the entry's React server code, if it has any.
  pub fn react_server(self: &Arc<Self>) -> Option<Arc<Target>> {
    if self.is_react_server() {
      return Some(self.clone());
    }
    let config = self.entry_targets.as_ref()?.react_server()?;
    Some(self.with_environment(config.environment))
  }

  /// Whether this is a target for React Server Components: server code, in any runtime, that
  /// resolves packages with the `react-server` condition.
  pub fn is_react_server(&self) -> bool {
    is_react_server(self.environment, &self.conditions)
  }

  /// Whether this is a target for browser code that the entry's server runs too, to render it: when
  /// the browser environment is configured as `isomorphic`, or the entry has a React server. Not for
  /// workers and worklets, nor static resources (see [`Self::for_static`]), which don't know their
  /// entry.
  pub fn is_isomorphic(&self) -> bool {
    self.flags.contains(EnvironmentFlags::ISOMORPHIC)
  }

  /// Whether this is a target for the client code of an app with a React server. It's always
  /// isomorphic.
  pub fn is_react_client(&self) -> bool {
    self.environment == Environment::Browser
      && self
        .entry_targets
        .as_ref()
        .is_some_and(|targets| targets.react_server().is_some())
  }

  /// Whether this is a target for either side of an app that uses React Server Components.
  pub fn is_react(&self) -> bool {
    self.is_react_server() || self.is_react_client()
  }

  /// Whether code built for this target can run in `host`'s runtime, so that code in `host` can
  /// load and run it directly: if its environment does (see [`Environment::runs_in`]), or it's
  /// browser code that servers run too (see [`Self::is_isomorphic`]).
  pub fn runs_in(&self, host: Environment) -> bool {
    self.environment.runs_in(host) || (Environment::Node.runs_in(host) && self.is_isomorphic())
  }

  /// Whether code with this target can use `feature`. Only browsers' support is known: elsewhere,
  /// every feature is assumed to be supported.
  pub fn supports(&self, feature: EnvironmentFeature) -> bool {
    !self.environment.is_browser() || self.engines.supports(feature)
  }

  pub fn stable_hash<H: std::hash::Hasher>(&self, project_root: &PathId, state: &mut H) {
    self.environment.hash(state);
    // Not when they're just this target's own, which these fields already hash, so that entries
    // that don't configure other environments keep their identity.
    match &self.entry_targets {
      Some(targets) if !targets.is_only(self) => targets.stable_hash(project_root, state),
      Some(_) => {}
      // Distinguish a static resource from a document with a single matching target.
      // The same SVG can be referenced from both CSS and HTML.
      None => state.write_u8(0),
    }
    self.output_format.hash(state);
    self.source_type.hash(state);
    self.flags.hash(state);
    self.source_map.hash(state);
    self.include_node_modules.hash(state);
    // Only those for its own environment, which are all that change its output: the others are for
    // code switched to other environments, whose targets hash them.
    self
      .engines
      .clone()
      .for_context(self.environment)
      .hash(state);
    SourceUrl::from_directory_path(&self.dist_dir).stable_hash(project_root, state);
    self.public_url.hash(state);
    self.defines.stable_hash(state);
    stable_hash_conditions(&self.conditions, state);
    // Only hashed when present so unconditioned targets keep their identity.
    if let Some(condition) = &self.style_condition {
      condition.hash(state);
    }
  }
}

#[derive(PartialEq, Eq, Clone, Debug, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetSourceMapOptions {
  pub source_root: Option<String>,
  pub inline: Option<bool>,
  pub inline_sources: Option<bool>,
}

/// Describes which modules in node_modules should be resolved.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum IncludeNodeModules {
  /// Whether or not to include all node_modules.
  Bool(bool),
  /// An array of node_modules to include.
  Array(Vec<String>),
  /// A mapping of node_modules and whether to include them.
  Map(BTreeMap<String, bool>),
}

impl Default for IncludeNodeModules {
  fn default() -> Self {
    IncludeNodeModules::Bool(true)
  }
}

#[derive(PartialEq, Eq, Clone, Debug, Hash, Default, Serialize, Deserialize)]
pub struct Engines {
  #[serde(default)]
  pub browsers: Browsers,
  pub electron: Option<Version>,
  pub node: Option<Version>,
  pub parcel: Option<Version>,
}

#[derive(PartialEq, Clone, Copy, PartialOrd, Ord, Eq, Hash)]
pub struct Version(NonZeroU16);

impl Version {
  pub fn new(major: NonZeroU16, minor: u16) -> Self {
    Version(NonZeroU16::new((major.get() & 0xff) << 8 | (minor & 0xff)).unwrap())
  }

  pub fn major(&self) -> u16 {
    self.0.get() >> 8
  }

  pub fn minor(&self) -> u16 {
    self.0.get() & 0xff
  }

  pub fn from_semver_range(range: &str) -> Result<Self, ()> {
    if let Some(version) = node_semver::Range::parse(range)
      .ok()
      .and_then(|r| r.min_version())
    {
      Ok(Version(
        NonZeroU16::new((version.major as u16) << 8 | (version.minor as u16)).ok_or(())?,
      ))
    } else {
      Err(())
    }
  }
}

impl FromStr for Version {
  type Err = ();

  fn from_str(version: &str) -> Result<Self, Self::Err> {
    let version = version.split('-').next();
    if version.is_none() {
      return Err(());
    }

    let mut version = version.unwrap().split('.');
    let major = version.next().and_then(|v| v.parse::<NonZeroU16>().ok());
    if let Some(major) = major {
      let minor = version
        .next()
        .and_then(|v| v.parse::<u16>().ok())
        .unwrap_or(0);
      // let patch = version.next().and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
      return Ok(Version::new(major, minor));
    }

    Err(())
  }
}

impl std::fmt::Display for Version {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, ">= {}", self.major())?;
    if self.minor() > 0 {
      write!(f, ".{}", self.minor())?;
    }
    Ok(())
  }
}

impl std::fmt::Debug for Version {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "{}", self.major())?;
    if self.minor() > 0 {
      write!(f, ".{}", self.minor())?;
    }
    Ok(())
  }
}

impl serde::Serialize for Version {
  fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
  where
    S: serde::Serializer,
  {
    format!("{}", self).serialize(serializer)
  }
}

impl<'de> serde::Deserialize<'de> for Version {
  fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
  where
    D: serde::Deserializer<'de>,
  {
    let v: String = serde::Deserialize::deserialize(deserializer)?;
    if let Ok(version) = Version::from_semver_range(v.as_str()) {
      Ok(version)
    } else {
      Err(serde::de::Error::custom("invalid semver range"))
    }
  }
}

#[derive(Default, PartialEq, Eq, Clone, Debug, Hash)]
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

impl std::fmt::Display for Browsers {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    let mut first = true;
    macro_rules! browser {
      ($b: ident) => {
        if let Some(v) = self.$b {
          if !first {
            write!(f, ", ")?;
          }
          #[allow(unused_assignments)]
          {
            first = false;
          }
          write!(f, "{} {}", stringify!($b), v)?;
        }
      };
    }

    browser!(android);
    browser!(chrome);
    browser!(edge);
    browser!(firefox);
    browser!(ie);
    browser!(ios_saf);
    browser!(opera);
    browser!(safari);
    browser!(samsung);
    Ok(())
  }
}

impl From<Vec<Distrib>> for Browsers {
  fn from(distribs: Vec<Distrib>) -> Self {
    let mut browsers = Browsers::default();
    for distrib in distribs {
      macro_rules! browser {
        ($browser: ident) => {{
          if let Ok(v) = distrib.version().parse() {
            if browsers.$browser.is_none() || v < browsers.$browser.unwrap() {
              browsers.$browser = Some(v);
            }
          }
        }};
      }

      match distrib.name() {
        "android" => browser!(android),
        "chrome" | "and_chr" => browser!(chrome),
        "edge" => browser!(edge),
        "firefox" | "and_ff" => browser!(firefox),
        "ie" => browser!(ie),
        "ios_saf" => browser!(ios_saf),
        "opera" | "op_mob" => browser!(opera),
        "safari" => browser!(safari),
        "samsung" => browser!(samsung),
        _ => {}
      }
    }

    browsers
  }
}

#[derive(Serialize, Deserialize)]
struct SerializedBrowsers {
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

impl serde::Serialize for Browsers {
  fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
  where
    S: serde::Serializer,
  {
    if serializer.is_human_readable() {
      format!("{}", self).serialize(serializer)
    } else {
      let s = SerializedBrowsers {
        android: self.android,
        chrome: self.chrome,
        edge: self.edge,
        firefox: self.firefox,
        ie: self.ie,
        ios_saf: self.ios_saf,
        opera: self.opera,
        safari: self.safari,
        samsung: self.samsung,
      };
      s.serialize(serializer)
    }
  }
}

impl<'de> serde::Deserialize<'de> for Browsers {
  fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
  where
    D: serde::Deserializer<'de>,
  {
    if deserializer.is_human_readable() {
      let value = serde_value::Value::deserialize(deserializer)?;
      let browsers = match value {
        serde_value::Value::String(s) => vec![s],
        value => Vec::<String>::deserialize(serde_value::ValueDeserializer::new(value))?,
      };
      let distribs = browserslist::resolve(browsers, &Default::default()).unwrap_or(Vec::new());
      Ok(distribs.into())
    } else {
      let s = SerializedBrowsers::deserialize(deserializer)?;
      Ok(Browsers {
        android: s.android,
        chrome: s.chrome,
        edge: s.edge,
        firefox: s.firefox,
        ie: s.ie,
        ios_saf: s.ios_saf,
        opera: s.opera,
        safari: s.safari,
        samsung: s.samsung,
      })
    }
  }
}

// List of browsers to exclude when the esmodule target is specified.
// Based on https://caniuse.com/#feat=es6-module
const ESMODULE_BROWSERS: &'static [&'static str] = &[
  "not ie <= 11",
  "not edge < 16",
  "not firefox < 60",
  "not chrome < 61",
  "not safari < 11",
  "not opera < 48",
  "not ios_saf < 11",
  "not op_mini all",
  "not android < 76",
  "not blackberry > 0",
  "not op_mob > 0",
  "not and_chr < 76",
  "not and_ff < 68",
  "not ie_mob > 0",
  "not and_uc > 0",
  "not samsung < 8.2",
  "not and_qq > 0",
  "not baidu > 0",
  "not kaios > 0",
];

pub enum EnvironmentFeature {
  Esmodules,
  DynamicImport,
  WorkerModule,
  ServiceWorkerModule,
  ImportMetaUrl,
  ArrowFunctions,
  GlobalThis,
}

impl EnvironmentFeature {
  pub fn engines(&self) -> Engines {
    match self {
      EnvironmentFeature::WorkerModule => Engines {
        browsers: Browsers {
          edge: Some(Version::new(NonZeroU16::new(80).unwrap(), 0)),
          chrome: Some(Version::new(NonZeroU16::new(80).unwrap(), 0)),
          opera: Some(Version::new(NonZeroU16::new(67).unwrap(), 0)),
          android: Some(Version::new(NonZeroU16::new(81).unwrap(), 0)),
          ..Default::default()
        },
        ..Default::default()
      },
      EnvironmentFeature::DynamicImport => Engines {
        browsers: Browsers {
          edge: Some(Version::new(NonZeroU16::new(76).unwrap(), 0)),
          firefox: Some(Version::new(NonZeroU16::new(67).unwrap(), 0)),
          chrome: Some(Version::new(NonZeroU16::new(63).unwrap(), 0)),
          safari: Some(Version::new(NonZeroU16::new(11).unwrap(), 1)),
          opera: Some(Version::new(NonZeroU16::new(50).unwrap(), 0)),
          ios_saf: Some(Version::new(NonZeroU16::new(11).unwrap(), 3)),
          android: Some(Version::new(NonZeroU16::new(63).unwrap(), 0)),
          samsung: Some(Version::new(NonZeroU16::new(8).unwrap(), 0)),
          ..Default::default()
        },
        ..Default::default()
      },
      EnvironmentFeature::Esmodules => Engines {
        browsers: Browsers {
          edge: Some(Version::new(NonZeroU16::new(16).unwrap(), 0)),
          firefox: Some(Version::new(NonZeroU16::new(60).unwrap(), 0)),
          chrome: Some(Version::new(NonZeroU16::new(61).unwrap(), 0)),
          safari: Some(Version::new(NonZeroU16::new(10).unwrap(), 1)),
          opera: Some(Version::new(NonZeroU16::new(48).unwrap(), 0)),
          ios_saf: Some(Version::new(NonZeroU16::new(10).unwrap(), 3)),
          android: Some(Version::new(NonZeroU16::new(76).unwrap(), 0)),
          samsung: Some(Version::new(NonZeroU16::new(8).unwrap(), 2)),
          ..Default::default()
        },
        ..Default::default()
      },
      EnvironmentFeature::ArrowFunctions => Engines {
        browsers: Browsers {
          edge: Some(Version::new(NonZeroU16::new(12).unwrap(), 0)),
          firefox: Some(Version::new(NonZeroU16::new(22).unwrap(), 0)),
          chrome: Some(Version::new(NonZeroU16::new(45).unwrap(), 0)),
          safari: Some(Version::new(NonZeroU16::new(10).unwrap(), 0)),
          opera: Some(Version::new(NonZeroU16::new(32).unwrap(), 0)),
          ios_saf: Some(Version::new(NonZeroU16::new(10).unwrap(), 0)),
          android: Some(Version::new(NonZeroU16::new(45).unwrap(), 0)),
          samsung: Some(Version::new(NonZeroU16::new(5).unwrap(), 0)),
          ..Default::default()
        },
        node: Some(Version::new(NonZeroU16::new(4).unwrap(), 0)),
        ..Default::default()
      },
      _ => todo!(),
    }
  }
}

impl Engines {
  pub fn from_browserslist<'a, I: IntoIterator<Item = &'a str>>(
    browserslist: I,
    output_format: OutputFormat,
  ) -> Engines {
    let browsers = if output_format == OutputFormat::Esmodule {
      // If the output format is esmodule, exclude browsers
      // that support them natively so that we transpile less.
      browserslist::resolve(
        browserslist
          .into_iter()
          .chain(ESMODULE_BROWSERS.iter().map(|s| *s)),
        &Default::default(),
      )
    } else {
      browserslist::resolve(browserslist, &Default::default())
    };

    Engines {
      browsers: browsers.map(|b| b.into()).unwrap_or_default(),
      electron: None,
      node: None,
      parcel: None,
    }
  }

  pub fn supports(&self, feature: EnvironmentFeature) -> bool {
    let min = feature.engines();
    macro_rules! check {
      ($p: ident$(. $x: ident)*) => {{
        if let Some(v) = self.$p$(.$x)* {
          match min.$p$(.$x)* {
            None => return false,
            Some(v2) if v < v2 => return false,
            _ => {}
          }
        }
      }};
    }

    check!(browsers.android);
    check!(browsers.chrome);
    check!(browsers.edge);
    check!(browsers.firefox);
    check!(browsers.ie);
    check!(browsers.ios_saf);
    check!(browsers.opera);
    check!(browsers.safari);
    check!(browsers.samsung);
    true
  }

  /// The engines that apply to code in `context`: browsers for browser environments, and the
  /// Electron or Node version otherwise, as a package.json's `engines` apply to its targets.
  pub fn for_context(self, context: Environment) -> Engines {
    if context.is_browser() {
      Engines {
        browsers: self.browsers,
        ..Default::default()
      }
    } else if context.is_electron() {
      Engines {
        electron: self.electron,
        ..Default::default()
      }
    } else if context.is_node() {
      Engines {
        node: self.node,
        ..Default::default()
      }
    } else {
      self
    }
  }
}

bitflags! {
  #[derive(Clone, Copy, Hash, Debug, PartialEq, Eq, Default)]
  pub struct EnvironmentFlags: u8 {
    /// Whether this is a library build.
    const IS_LIBRARY = 1 << 0;
    /// Whether to optimize the bundles.
    const SHOULD_OPTIMIZE = 1 << 1;
    /// Whether to scope hoist.
    const SHOULD_SCOPE_HOIST = 1 << 2;
    /// Whether to use the .mjs or .cjs extensions.
    const MODULE_TYPE_EXTENSION = 1 << 3;
    /// Whether browser code also runs on the entry's server, e.g. to render it to HTML (see
    /// [`Target::is_isomorphic`]).
    const ISOMORPHIC = 1 << 4;
  }
}

impl_bitflags_serde!(EnvironmentFlags);

#[derive(
  PartialEq, Eq, PartialOrd, Ord, Clone, Copy, Debug, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum Environment {
  #[default]
  Browser,
  WebWorker,
  ServiceWorker,
  Worklet,
  Node,
  ElectronMain,
  ElectronRenderer,
  Bun,
  Deno,
  /// Cloudflare Workers.
  Workerd,
}

impl Environment {
  /// Whether code in this environment runs on Node, or a runtime with Node's built-in modules (and
  /// globals such as `process`): Bun, Deno, and workerd (with `nodejs_compat`).
  pub fn is_node(&self) -> bool {
    use Environment::*;
    matches!(
      self,
      Node | ElectronMain | ElectronRenderer | Bun | Deno | Workerd
    )
  }

  /// Whether Node's built-in modules must be imported with the `node:` scheme (`node:fs`) rather
  /// than as bare specifiers (`fs`).
  pub fn requires_node_scheme(&self) -> bool {
    matches!(self, Environment::Deno | Environment::Workerd)
  }

  pub fn is_browser(&self) -> bool {
    use Environment::*;
    matches!(
      self,
      Browser | WebWorker | ServiceWorker | Worklet | ElectronRenderer
    )
  }

  pub fn is_worker(&self) -> bool {
    use Environment::*;
    matches!(self, WebWorker | ServiceWorker)
  }

  pub fn is_electron(&self) -> bool {
    use Environment::*;
    matches!(self, ElectronMain | ElectronRenderer)
  }

  pub fn is_server(&self) -> bool {
    use Environment::*;
    matches!(self, Node | Bun | Deno | Workerd)
  }

  pub fn is_worklet(&self) -> bool {
    matches!(self, Environment::Worklet)
  }

  /// Whether code built for this environment can run in `host`'s runtime, so that code in `host`
  /// can load and run it directly: server environments run in each other's (they're all Node),
  /// as do environments for browser windows. See also [`Target::runs_in`].
  /// Code in other environments runs elsewhere, e.g. browser code imported from a server with
  /// `with {env: 'browser'}`, or workers, and is only referred to.
  pub fn runs_in(self, host: Environment) -> bool {
    use Environment::*;
    let server = |environment| matches!(environment, Node | ElectronMain | Bun | Deno | Workerd);
    let window = |environment| matches!(environment, Browser | ElectronRenderer);
    self == host || (server(self) && server(host)) || (window(self) && window(host))
  }

  /// The environment that a document (e.g. an HTML page) and the scripts it loads run in when
  /// loaded from code in this environment. Pages always render in a browser window: an Electron
  /// renderer when opened by the main process. Workers and Node have no windows of their own.
  pub fn document_environment(self) -> Environment {
    use Environment::*;
    match self {
      ElectronMain | ElectronRenderer => ElectronRenderer,
      Browser | WebWorker | ServiceWorker | Worklet | Node | Bun | Deno | Workerd => Browser,
    }
  }
}

/// The name it's configured by, which `Environment::try_from` parses.
impl std::fmt::Display for Environment {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    use Environment::*;
    f.write_str(match self {
      Browser => "browser",
      WebWorker => "web-worker",
      ServiceWorker => "service-worker",
      Worklet => "worklet",
      Node => "node",
      ElectronMain => "electron-main",
      ElectronRenderer => "electron-renderer",
      Bun => "bun",
      Deno => "deno",
      Workerd => "workerd",
    })
  }
}

impl TryFrom<&str> for Environment {
  type Error = Diagnostic;
  fn try_from(value: &str) -> Result<Self, Self::Error> {
    use Environment::*;
    Ok(match value {
      "browser" => Browser,
      "web-worker" => WebWorker,
      "service-worker" => ServiceWorker,
      "worklet" => Worklet,
      "node" => Node,
      "electron-main" => ElectronMain,
      "electron-renderer" => ElectronRenderer,
      "bun" => Bun,
      "deno" => Deno,
      "workerd" => Workerd,
      _ => {
        return Err(Diagnostic::from_message(format!(
          "Unsupported environment {}",
          value
        )));
      }
    })
  }
}

/// Parses the environment a target is configured with, and adds the conditions its name implies to
/// the target's own. `react-server` is shorthand for Node with the `react-server` condition, and
/// `react-client` for browsers.
pub fn configured_environment(
  name: &str,
  conditions: Option<Conditions>,
) -> Result<(Environment, Option<Conditions>), Diagnostic> {
  Ok(match name {
    "react-server" => {
      let mut conditions = conditions.unwrap_or_default();
      conditions.flags |= ExportsCondition::REACT_SERVER;
      (Environment::Node, Some(conditions))
    }
    "react-client" => (Environment::Browser, conditions),
    _ => (Environment::try_from(name)?, conditions),
  })
}

fn is_react_server(environment: Environment, conditions: &Conditions) -> bool {
  environment.is_server() && conditions.contains(ExportsCondition::REACT_SERVER)
}

/// Hashes a target's conditions into a stable hash: nothing for none, so that targets that don't
/// set them keep the ids they had before targets could.
fn stable_hash_conditions<H: std::hash::Hasher>(conditions: &Conditions, state: &mut H) {
  if !conditions.is_empty() {
    conditions.flags.bits().hash(state);
    conditions.custom().hash(state);
  }
}

#[derive(PartialEq, Eq, Clone, Copy, Debug, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceType {
  #[default]
  Module,
  Script,
}

#[derive(PartialEq, Eq, Clone, Copy, Debug, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutputFormat {
  #[default]
  Global,
  Commonjs,
  Esmodule,
}

impl TryFrom<&str> for OutputFormat {
  type Error = Diagnostic;

  fn try_from(value: &str) -> Result<Self, Self::Error> {
    Ok(match value {
      "global" => OutputFormat::Global,
      "commonjs" => OutputFormat::Commonjs,
      "esmodule" => OutputFormat::Esmodule,
      _ => {
        return Err(Diagnostic::from_message(format!(
          "Unknown output format {}",
          value
        )));
      }
    })
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn version_display_has_decimal() {
    let v: Version = "11.3".parse().unwrap();
    assert_eq!(format!("{}", v), ">= 11.3");
    assert_eq!(v.major(), 11);
    assert_eq!(v.minor(), 3);
  }

  #[test]
  fn version_display_no_minor() {
    let v: Version = "11".parse().unwrap();
    assert_eq!(format!("{}", v), ">= 11");
  }

  #[test]
  fn version_serde_roundtrip() {
    let v: Version = "11.3".parse().unwrap();
    let s = serde_json::to_string(&v).unwrap();
    let back: Version = serde_json::from_str(&s).unwrap();
    assert_eq!(back.major(), 11);
    assert_eq!(back.minor(), 3);
  }

  /// An entry's target for `environment`, with `others` configured for other environments.
  fn entry_target(environment: Environment, others: Vec<TargetConfig>) -> Arc<Target> {
    let config = TargetConfig {
      environment,
      output_format: if environment.is_server() {
        OutputFormat::Commonjs
      } else {
        OutputFormat::Global
      },
      include_node_modules: IncludeNodeModules::Bool(false),
      ..Default::default()
    };
    Arc::new(EntryTargets::new(config, others).entry_target())
  }

  #[test]
  fn switching_environments_restores_the_entrys_target() {
    let server = entry_target(Environment::Node, vec![]);
    let client = server.with_environment(Environment::Browser);
    assert_eq!(client.output_format, OutputFormat::Esmodule);
    assert_eq!(client.include_node_modules, IncludeNodeModules::Bool(true));
    assert!(Arc::ptr_eq(
      client.entry_targets.as_ref().unwrap(),
      server.entry_targets.as_ref().unwrap()
    ));
    assert_eq!(client.with_environment(Environment::Node), server);
  }

  #[test]
  fn switched_targets_derive_from_the_entry() {
    let server = entry_target(Environment::Node, vec![]);
    let client = server.with_environment(Environment::Browser);
    // The same target whether switched to from the server or from client code.
    let deno = server.with_environment(Environment::Deno);
    assert_eq!(client.with_environment(Environment::Deno), deno);
    assert_eq!(deno.output_format, OutputFormat::Commonjs);
    assert_eq!(deno.include_node_modules, IncludeNodeModules::Bool(false));
  }

  /// An entry's target for a React server in `environment`.
  fn react_target(environment: Environment) -> Arc<Target> {
    let config = TargetConfig {
      environment,
      conditions: Conditions::from_names(["react-server"]),
      output_format: OutputFormat::Esmodule,
      ..Default::default()
    };
    Arc::new(EntryTargets::new(config, vec![]).entry_target())
  }

  #[test]
  fn react_targets_follow_the_entrys_conditions() {
    use Environment::*;
    for environment in [Node, Bun, Deno, Workerd] {
      let server = react_target(environment);
      assert!(server.is_react_server() && !server.is_react_client());
      let client = server.with_named_environment("react-client").unwrap();
      assert!(client.is_react_client() && !client.is_react_server());
      assert!(client.is_isomorphic() && !server.is_isomorphic());
      assert_eq!(client.environment, Browser);
      assert!(client.conditions.is_empty());
      // Servers render client code, but not the workers it starts.
      assert!(client.runs_in(environment) && client.runs_in(Node));
      assert!(!server.runs_in(Browser));
      let worker = client.with_environment(WebWorker);
      assert!(!worker.is_react() && !worker.runs_in(environment));
      // Client code switches back to the server's own runtime.
      let back = client.with_named_environment("react-server").unwrap();
      assert_eq!(back, server);
      assert_eq!(client.react_server(), Some(server));
    }

    // Other apps have no React environments, and servers don't run their browser code.
    let server = entry_target(Node, vec![]);
    let client = server.with_named_environment("react-client").unwrap();
    assert!(!server.is_react() && !client.is_react());
    assert!(!client.runs_in(Node));
    assert!(server.with_named_environment("react-server").is_err());

    // An entry can configure its React server as another environment.
    let config = TargetConfig {
      environment: Node,
      conditions: Conditions::from_names(["react-server"]),
      ..Default::default()
    };
    let client = entry_target(Browser, vec![config]);
    assert!(client.is_react_client());
    assert_eq!(client.react_server().unwrap().environment, Node);
  }

  #[test]
  fn isomorphic_browser_code_runs_on_the_server() {
    use Environment::*;
    let browser = TargetConfig {
      environment: Browser,
      flags: EnvironmentFlags::ISOMORPHIC,
      ..Default::default()
    };
    let server = entry_target(Deno, vec![browser]);
    let client = server.with_named_environment("client").unwrap();
    assert!(client.is_isomorphic() && !client.is_react());
    assert!(client.runs_in(Deno) && client.runs_in(Node));
    assert_eq!(client.with_named_environment("server").unwrap(), server);
    // What it starts or loads doesn't.
    assert!(!client.with_environment(WebWorker).is_isomorphic());
    assert!(!client.with_environment(ElectronRenderer).is_isomorphic());
    assert!(!client.for_static().is_isomorphic());

    // The browser environment isn't unless it's configured to be.
    let client = entry_target(Node, vec![])
      .with_named_environment("client")
      .unwrap();
    assert!(!client.is_isomorphic() && !client.runs_in(Node));
    let page = entry_target(Browser, vec![]);
    assert!(page.with_named_environment("server").is_err());
  }

  #[test]
  fn configured_targets_replace_derived_ones() {
    let browser = TargetConfig {
      environment: Environment::Browser,
      output_format: OutputFormat::Global,
      public_url: "/static/".into(),
      ..Default::default()
    };
    let server = entry_target(Environment::Node, vec![browser.clone()]);
    let client = server.with_environment(Environment::Browser);
    assert!(browser.matches(&client));
    assert_eq!(client.with_environment(Environment::Node), server);
  }

  #[test]
  fn documents_keep_the_entry_targets() {
    let server = react_target(Environment::Node);
    let html = server.for_document();
    assert!(html.is_react_client());
    assert_eq!(html.with_environment(Environment::Node), server);
  }

  #[test]
  fn static_assets_use_the_configured_document_dist_dir() {
    let static_dir = PathId::new(std::path::Path::new("/app/static"));
    let server = entry_target(
      Environment::Node,
      vec![TargetConfig {
        environment: Environment::Browser,
        dist_dir: static_dir,
        public_url: "/assets/".into(),
        ..Default::default()
      }],
    );
    // CSS imported from server code is written with the browser's files.
    let css = server.for_static();
    assert_eq!(css.environment, Environment::Browser);
    assert_eq!(css.dist_dir, static_dir);
    assert_eq!(css.public_url, "/assets/");
    assert!(css.entry_targets.is_none());
    assert_eq!(css.for_static(), css);
    assert_eq!(
      server.with_environment(Environment::Browser).for_static(),
      css
    );
    // Without a configured browser target, it stays in the entry's dist dir.
    let server = entry_target(Environment::Node, vec![]);
    let css = server.for_static();
    assert_eq!(css.dist_dir, server.dist_dir);
  }

  #[test]
  fn only_documents_keep_the_entry_group() {
    let root = PathId::new(std::path::Path::new("/"));
    let hash = |target: &Target| {
      let mut hasher = std::hash::DefaultHasher::new();
      target.stable_hash(&root, &mut hasher);
      std::hash::Hasher::finish(&hasher)
    };
    // The document settings agree after dropping the JS output format, but one entry
    // configures a browser target explicitly and the other derives it.
    let a = entry_target(Environment::Node, vec![]);
    let b = entry_target(
      Environment::Node,
      vec![TargetConfig {
        environment: Environment::Browser,
        defines: Defines::new([("DEBUG".into(), "true".into())]),
        ..Default::default()
      }],
    );
    assert_ne!(a.for_document(), b.for_document());
    assert_ne!(hash(&a.for_document()), hash(&b.for_document()));
    assert_eq!(a.for_static(), b.for_static());
    assert_eq!(hash(&a.for_static()), hash(&b.for_static()));

    // Even when the group consists only of the document itself, both kinds of SVG
    // must have distinct ids.
    let browser = entry_target(Environment::Browser, vec![]);
    assert_ne!(hash(&browser.for_document()), hash(&browser.for_static()));
  }

  #[test]
  fn stable_hash_ignores_entry_targets_of_only_the_target_itself() {
    let root = PathId::new(std::path::Path::new("/"));
    let hash = |target: &Target| {
      let mut hasher = std::hash::DefaultHasher::new();
      target.stable_hash(&root, &mut hasher);
      std::hash::Hasher::finish(&hasher)
    };
    let entry = entry_target(Environment::Node, vec![]);
    let mut hasher = std::hash::DefaultHasher::new();
    entry
      .entry_targets
      .as_ref()
      .unwrap()
      .entry()
      .stable_hash(&root, &mut hasher);
    assert_eq!(hash(&entry), std::hash::Hasher::finish(&hasher));
    let other = entry_target(
      Environment::Node,
      vec![TargetConfig {
        environment: Environment::Browser,
        ..Default::default()
      }],
    );
    assert_ne!(hash(&entry), hash(&other));
  }
}
