use std::{
  borrow::Cow,
  hash::{DefaultHasher, Hash, Hasher},
  sync::Arc,
};

use crate::{
  AssetNodeIndex, AssetTags, AssetType, BundleBehavior, Content, Environment, ModuleGenerator,
  SourceUrl, SymbolName, Target,
};
use crate::{SourceLocation, impl_bitflags_serde};
use bitflags::bitflags;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone)]
pub struct Dependency {
  pub specifier: Box<str>,
  /// How the specifier is interpreted during resolution.
  pub specifier_type: SpecifierType,
  /// When the dependency is loaded.
  pub priority: Priority,
  /// Which bundle the resolved asset is placed into.
  pub bundle_behavior: BundleBehavior,
  /// How the resolved asset is evaluated (i.e. the value it exports).
  pub import_type: ImportType,
  pub flags: DependencyFlags,
  /// Non-zero for a lazy import requested together with the importing asset's
  /// other imports of the same group, as in `Promise.all([import('a'), import('b')])`:
  /// one loading event. Targets only ever reached this way, from the same
  /// groups, become one loading root. Zero for every other dependency.
  pub concurrent_group: u32,
  pub target: Arc<Target>,
  pub loc: Option<SourceLocation>,
  pub placeholder: Option<Box<str>>,
  pub resolve_from: Option<SourceUrl>,
  pub range: Option<Box<str>>,
  /// Package `exports` conditions to resolve with, besides the target's.
  pub conditions: Conditions,
  pub resolution: DependencyResolution,
}

impl Dependency {
  /// Whether the importer can load what the dependency resolves to: code that it evaluates
  /// ([`ImportType::None`] evaluates to nothing, and [`ImportType::Assets`] to the files that load
  /// it), in an environment that runs in the importer's (see [`Target::runs_in`]). Otherwise the
  /// target is built as a root of its own that something else starts, e.g. browser code a server
  /// renders a script tag for.
  ///
  /// `resolved` is the target of the asset it resolves to, if it's known, which can differ from the
  /// one the dependency asks for (see [`Self::crosses_environments`]).
  pub fn is_loaded_by(&self, importer: Environment, resolved: Option<&Target>) -> bool {
    !matches!(self.import_type, ImportType::None | ImportType::Assets)
      && !self.crosses_environments(importer, resolved)
  }

  /// Whether the dependency asks for code in an environment that can't run in the importer's, and
  /// resolves to some. What it resolves to matters too: a stylesheet or JSON file is moved to the
  /// environment of the page that uses it, whichever the dependency asks for. E.g. a module
  /// `"use client"` moves to the client depends on what macros emitted before for the server.
  pub fn crosses_environments(&self, importer: Environment, resolved: Option<&Target>) -> bool {
    !self.target.runs_in(importer) && resolved.is_none_or(|target| !target.runs_in(importer))
  }

  /// Whether this is a static `import`/`export ... from` of a JS module, which the importer
  /// evaluates before its own body runs.
  pub fn is_static_import(&self) -> bool {
    self.specifier_type == SpecifierType::Esm
      && self.priority == Priority::Sync
      && self.import_type == ImportType::JavaScript
      && self.bundle_behavior == BundleBehavior::None
  }

  /// Whether the query of a URL specifier is part of the URL rather than of the asset, e.g.
  /// `?tab=api` in `<a href="page.html?tab=api">`. A query usually selects how an asset is
  /// transformed, but a bundle that needs a stable name is named after its file alone, so
  /// references with different queries can't each have their own bundle. Resolution drops the
  /// query instead, and references to the bundle append it like the fragment.
  pub fn url_keeps_query(&self) -> bool {
    self.specifier_type == SpecifierType::Url
      && self.flags.contains(DependencyFlags::NEEDS_STABLE_NAME)
  }

  /// What references to the resolved bundle append to its URL: the fragment of a URL specifier
  /// including its `#`, e.g. `#icon` in `sprite.svg#icon`, which resolution drops, preceded by
  /// the query when [`Self::url_keeps_query`].
  pub fn url_suffix(&self) -> Option<&str> {
    if self.specifier_type != SpecifierType::Url {
      return None;
    }
    url_suffix(&self.specifier, self.url_keeps_query())
  }

  /// The element id a URL specifier's fragment names, e.g. `icon` in `sprite.svg#icon`. None
  /// without a fragment, or for one that isn't an id, like an SVG view specification
  /// (`#svgView(viewBox(0,0,10,10))`).
  pub fn fragment_id(&self) -> Option<Cow<'_, str>> {
    if self.specifier_type != SpecifierType::Url {
      return None;
    }
    let fragment = url_suffix(&self.specifier, false)?.strip_prefix('#')?;
    if fragment.is_empty() || fragment.contains('(') {
      return None;
    }
    percent_encoding::percent_decode_str(fragment)
      .decode_utf8()
      .ok()
  }

  /// The symbols an importer requests from the SVG document this URL dependency references, used
  /// as `reference` describes.
  pub fn url_reference_symbols(&self, reference: UrlReference) -> Vec<SymbolName> {
    let id = self
      .fragment_id()
      .map(|id| SymbolName::Name(id.as_ref().into()));
    match (reference, id) {
      (UrlReference::Element, Some(id)) => vec![id],
      (UrlReference::Document, Some(id)) => vec![SymbolName::Document, id],
      (_, None) => vec![SymbolName::Document],
    }
  }

  pub fn set_placeholder(&mut self) -> &str {
    let mut hasher = DefaultHasher::new();
    self.specifier.hash(&mut hasher);
    self.specifier_type.hash(&mut hasher);
    self.flags.hash(&mut hasher);
    self.priority.hash(&mut hasher);
    self.target.output_format.hash(&mut hasher);
    self.target.source_type.hash(&mut hasher);
    self.bundle_behavior.hash(&mut hasher);
    self.import_type.hash(&mut hasher);
    self.placeholder = Some(format!("{:x}", hasher.finish()).into_boxed_str());
    self.placeholder.as_ref().unwrap()
  }
}

/// How an importer uses the document a URL dependency references. SVG documents export their
/// element ids and the rendered document ([`SymbolName::Document`]) as symbols, so importers
/// request what they use and the SVG packager removes the rest. An importer that may use anything,
/// e.g. `new URL()` in JS, imports the namespace to keep the whole document. One that imports
/// nothing, e.g. `<link rel="preload">`, leaves the symbols to the files that use the document.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UrlReference {
  /// The document is rendered or navigated to, e.g. by `<img src>`. A fragment names a view of
  /// it, such as a `<view>` element or one styled by `:target`.
  Document,
  /// Only the element the fragment names is used, e.g. by `<use href="sprite.svg#icon">` or
  /// `fill="url(paint.svg#gradient)"`. Without a fragment, that is the root element.
  Element,
}

/// The suffix of a URL specifier that references to its bundle append: the fragment, preceded by
/// the query if `keep_query`. See [`Dependency::url_suffix`].
pub fn url_suffix(specifier: &str, keep_query: bool) -> Option<&str> {
  let fragment = specifier.find('#');
  // A `?` inside the fragment doesn't start a query.
  let query = specifier[..fragment.unwrap_or(specifier.len())].find('?');
  let start = if keep_query {
    query.or(fragment)
  } else {
    fragment
  };
  start.map(|index| &specifier[index..])
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpecifierType {
  #[default]
  Esm,
  Commonjs,
  Url,
  Custom,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
  #[default]
  Sync,
  Parallel,
  Lazy,
}

bitflags! {
  #[derive(Debug, Clone, Copy, Hash)]
  pub struct DependencyFlags: u16 {
    const ENTRY    = 1 << 0;
    const OPTIONAL = 1 << 1;
    const NEEDS_STABLE_NAME = 1 << 2;
    const IS_WEBWORKER = 1 << 3;
    const SIDE_EFFECTS = 1 << 4;
    const MACRO = 1 << 5;
    const REACT_LAZY = 1 << 6;
    /// Resolve this dependency from node_modules even when the target normally externalizes it.
    /// This only applies to the current dependency edge. The resolved asset retains the original
    /// target so its dependencies continue to follow the target's normal externalization policy.
    const FORCE_BUNDLE = 1 << 7;
    /// The importer refers to the file itself, as `new URL('./file.txt', import.meta.url)`, so on a
    /// server it gets a `file:` URL rather than the public one.
    const FILE_URL = 1 << 8;
  }
}

impl_bitflags_serde!(DependencyFlags);

/// Describes how a dependency is evaluated. This can be changed via import attributes.
///
/// NOTE: This does NOT change how a module is _transformed_, only what the import evaluates to.
/// For example, importing a JS file with {type: 'text'} evaluates to a string of the compiled
/// bundle contents, not the original source code. If you want the original source code, you can
/// configure a named pipeline in `.parcelrc` to remove all transformers.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, Hash)]
pub enum ImportType {
  /// Evaluate the imported module as JavaScript, resolving to its exports.
  /// This is also used in the case of JSON or other serialization formats.
  JavaScript,
  /// Resolve to a CSSStyleSheet object.
  /// https://html.spec.whatwg.org/multipage/webappapis.html#creating-a-css-module-script
  StyleSheet,
  /// Resolve to a URL string.
  /// If the dependency has BundleBehavior::Inline, this resolves to a data URL, otherwise a bundle URL.
  Url,
  /// Resolve to a string of a bundle's content.
  /// https://github.com/tc39/proposal-import-text
  Text,
  /// Resolve to a Uint8Array of a bundle's content.
  /// https://github.com/tc39/proposal-import-bytes
  Bytes,
  /// Evaluate to nothing: the imported module is built, as a bundle of its own in its
  /// environment, but the importer never loads it, and no linker is asked about it. For
  /// dependencies a plugin adds to include code in the build that something else loads, e.g. a
  /// browser module's server functions, which only the server calls.
  None,
  /// Resolve to the files that load the imported module in a page, for a server to render tags for,
  /// e.g. `import assets from './client' with {type: 'assets', env: 'browser'}`: an object with
  /// `scripts`, the module's bundle, `preloads`, the other files it loads, and `styles`, its
  /// stylesheets in cascade order, each a list of objects with the file's `url`. The importer never
  /// loads the module. Code in another environment is already built as a root of its own; in the
  /// importer's environment, the dependency is isolated, so the module gets a bundle group of its
  /// own, whose files are all a page needs to load it.
  Assets,
}

bitflags::bitflags! {
  /// A package.json "exports" field.
  #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
  pub struct ExportsCondition: u32 {
    /// The "import" condition. True when the package was referenced using the ESM `import` syntax.
    const IMPORT = 1 << 0;
    /// The "require" condition. True when the package was referenced using the CommonJS `require` function.
    const REQUIRE = 1 << 1;
    /// The "module" condition. True when the package was referenced from either the ESM `import` syntax or the CommonJS `require` function/
    const MODULE = 1 << 2;
    /// The "node" condition. True when the module will run in a Node environment.
    const NODE = 1 << 3;
    /// The "browser" condition. True when the module will run in a browser environment.
    const BROWSER = 1 << 4;
    /// The "worker" condition. True when the module will run in a web worker or service worker environment.
    const WORKER = 1 << 5;
    /// The "worklet" condition. True when the module will run in a worklet environment.
    const WORKLET = 1 << 6;
    /// The "electron" condition. True when the module will run in an Electron environment.
    const ELECTRON = 1 << 7;
    /// The "development" condition. True when the module will run in a development environment.
    const DEVELOPMENT = 1 << 8;
    /// The "production" condition. True when the module will run in a production environment.
    const PRODUCTION = 1 << 9;
    /// The "types" condition. True when loading TypeScript types.
    const TYPES = 1 << 10;
    /// The "default" condition when no other conditions matched.
    const DEFAULT = 1 << 11;
    /// The "style" condition. True when the package was referenced from a stylesheet (e.g. CSS, Sass, Stylus, etc.).
    const STYLE = 1 << 12;
    /// The "sass" condition. True when the package was referenced from a Sass stylesheet.
    const SASS = 1 << 13;
    /// The "less" condition. True when the package was referenced from a Less stylesheet.
    const LESS = 1 << 14;
    /// The "stylus" condition. True when the package was referenced from a Stylus stylesheet.
    const STYLUS = 1 << 15;
    /// The "react-server" condition.
    const REACT_SERVER = 1 << 16;
    /// The "source" condition.
    const SOURCE = 1 << 17;
  }
}

impl_bitflags_serde!(ExportsCondition);

impl Default for ExportsCondition {
  fn default() -> Self {
    ExportsCondition::empty()
  }
}

/// Each condition with a flag, by its name in package.json `exports`.
const EXPORTS_CONDITION_NAMES: [(ExportsCondition, &str); 18] = [
  (ExportsCondition::IMPORT, "import"),
  (ExportsCondition::REQUIRE, "require"),
  (ExportsCondition::MODULE, "module"),
  (ExportsCondition::NODE, "node"),
  (ExportsCondition::BROWSER, "browser"),
  (ExportsCondition::WORKER, "worker"),
  (ExportsCondition::WORKLET, "worklet"),
  (ExportsCondition::ELECTRON, "electron"),
  (ExportsCondition::DEVELOPMENT, "development"),
  (ExportsCondition::PRODUCTION, "production"),
  (ExportsCondition::TYPES, "types"),
  (ExportsCondition::DEFAULT, "default"),
  (ExportsCondition::STYLE, "style"),
  (ExportsCondition::SASS, "sass"),
  (ExportsCondition::LESS, "less"),
  (ExportsCondition::STYLUS, "stylus"),
  (ExportsCondition::REACT_SERVER, "react-server"),
  (ExportsCondition::SOURCE, "source"),
];

impl ExportsCondition {
  /// The names of the conditions set, in the order of their flags.
  pub fn names(self) -> impl Iterator<Item = &'static str> {
    EXPORTS_CONDITION_NAMES
      .into_iter()
      .filter(move |(flag, _)| self.contains(*flag))
      .map(|(_, name)| name)
  }
}

impl TryFrom<&str> for ExportsCondition {
  type Error = ();
  fn try_from(value: &str) -> Result<Self, Self::Error> {
    EXPORTS_CONDITION_NAMES
      .iter()
      .find(|(_, name)| *name == value)
      .map(|(flag, _)| *flag)
      .ok_or(())
  }
}

/// Package `exports` (and `imports`) conditions: flags for those Parcel knows, and names for the
/// rest. Serialized as a list of names.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Conditions {
  pub flags: ExportsCondition,
  /// Conditions without a flag, sorted and without duplicates. Almost always empty, which costs no
  /// allocation.
  custom: Box<[String]>,
}

impl Conditions {
  pub fn new(flags: ExportsCondition) -> Self {
    Conditions {
      flags,
      custom: Box::new([]),
    }
  }

  /// Conditions by name: flags for the ones Parcel knows, and the others as custom conditions.
  pub fn from_names<S: AsRef<str>>(names: impl IntoIterator<Item = S>) -> Self {
    let mut conditions = Conditions::default();
    let mut custom = Vec::new();
    for name in names {
      let name = name.as_ref();
      match ExportsCondition::try_from(name) {
        Ok(flag) => conditions.flags |= flag,
        Err(()) => custom.push(name.to_string()),
      }
    }
    conditions.set_custom(custom);
    conditions
  }

  /// Adds the condition `name`.
  pub fn insert(&mut self, name: &str) {
    match ExportsCondition::try_from(name) {
      Ok(flag) => self.flags |= flag,
      Err(()) => {
        if let Err(index) = self
          .custom
          .binary_search_by(|custom| custom.as_str().cmp(name))
        {
          let mut custom = std::mem::take(&mut self.custom).into_vec();
          custom.insert(index, name.to_string());
          self.custom = custom.into_boxed_slice();
        }
      }
    }
  }

  /// These conditions and `other`'s.
  pub fn union(&self, other: &Conditions) -> Conditions {
    let custom = if other.custom.is_empty() {
      self.custom.clone()
    } else if self.custom.is_empty() {
      other.custom.clone()
    } else {
      let mut custom = Vec::with_capacity(self.custom.len() + other.custom.len());
      custom.extend(self.custom.iter().cloned());
      custom.extend(other.custom.iter().cloned());
      custom.sort_unstable();
      custom.dedup();
      custom.into_boxed_slice()
    };
    Conditions {
      flags: self.flags | other.flags,
      custom,
    }
  }

  pub fn is_empty(&self) -> bool {
    self.flags.is_empty() && self.custom.is_empty()
  }

  /// Whether every one of `flags` is set.
  pub fn contains(&self, flags: ExportsCondition) -> bool {
    self.flags.contains(flags)
  }

  /// Whether the condition `name` is set, with a flag or not.
  pub fn contains_name(&self, name: &str) -> bool {
    match ExportsCondition::try_from(name) {
      Ok(flag) => self.flags.contains(flag),
      Err(()) => self.custom.iter().any(|custom| custom == name),
    }
  }

  /// The conditions without a flag, sorted.
  pub fn custom(&self) -> &[String] {
    &self.custom
  }

  /// Every condition's name: those with flags in the order of their flags, then the others.
  pub fn names<'a>(&'a self) -> impl Iterator<Item = &'a str> + 'a {
    let flags = self.flags.names().map(|name| -> &'a str { name });
    flags.chain(self.custom.iter().map(String::as_str))
  }

  fn set_custom(&mut self, mut custom: Vec<String>) {
    custom.sort_unstable();
    custom.dedup();
    self.custom = custom.into_boxed_slice();
  }
}

impl From<ExportsCondition> for Conditions {
  fn from(flags: ExportsCondition) -> Self {
    Conditions::new(flags)
  }
}

impl Serialize for Conditions {
  fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(self.names())
  }
}

impl<'de> Deserialize<'de> for Conditions {
  fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
    Ok(Conditions::from_names(Vec::<String>::deserialize(
      deserializer,
    )?))
  }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum DependencyResolution {
  #[default]
  None,
  Deferred(Arc<AssetRequest>),
  External,
  Excluded,
  Asset(AssetNodeIndex),
  /// A module the resolver generates once the bundle graph is complete (see `Resolver::generate`),
  /// e.g. one listing the assets a framework found in it. It has no asset.
  Generate(ModuleGenerator),
}

#[derive(Debug, Clone)]
pub struct AssetRequest {
  pub loc: SourceLocation,
  pub ty: AssetType,
  pub pipeline: Option<hstr::Atom>,
  pub target: Arc<Target>,
  pub content: Arc<dyn Content>,
  /// Whether the asset has side effects, e.g. per the `sideEffects` field in package.json. Not
  /// part of the request's identity: it is a property of the file, not a separate asset, and is
  /// only carried here so the resolver can pass it on to the asset.
  pub side_effects: bool,
  /// Discriminator for multiple inline assets emitted at the same source location
  /// (e.g. inline scripts/styles on one HTML line, or multiple `addAsset` calls from
  /// one macro invocation). Part of the request's stable identity.
  pub unique_key: Option<Arc<str>>,
  /// Tags for the asset, set by the resolver that generated it. Like `side_effects`, carried to
  /// the asset rather than part of the request's identity.
  pub tags: AssetTags,
}

impl PartialEq for AssetRequest {
  fn eq(&self, other: &Self) -> bool {
    self.loc == other.loc
      && self.ty == other.ty
      && self.pipeline == other.pipeline
      && self.target == other.target
      && self.content.eq(&*other.content)
      && self.side_effects == other.side_effects
      && self.unique_key == other.unique_key
      && self.tags == other.tags
  }
}

impl Eq for AssetRequest {}

/// Stable identity of an asset request: everything except the content and side effects. Two
/// requests with the same key refer to the same logical asset (and asset graph node); a
/// difference between them means that asset needs re-transformation, not that a separate
/// asset exists.
///
/// Keep the full target until transformation. A plugin can compile any input to code that
/// switches environments. The resulting assets can still share an [`crate::AssetKey`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetRequestKey {
  pub loc: SourceLocation,
  pub ty: AssetType,
  pub pipeline: Option<hstr::Atom>,
  pub target: Arc<Target>,
  pub unique_key: Option<Arc<str>>,
}

impl std::hash::Hash for AssetRequestKey {
  fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
    // The target is left out: hashing one is far more expensive than the rest of the key, and
    // very few requests differ only by target, so it is left to the equality check.
    self.loc.hash(state);
    self.ty.hash(state);
    self.pipeline.hash(state);
    self.unique_key.hash(state);
  }
}

impl AssetRequest {
  pub fn stable_key(&self) -> AssetRequestKey {
    AssetRequestKey {
      loc: self.loc.clone(),
      ty: self.ty.clone(),
      pipeline: self.pipeline.clone(),
      target: self.target.clone(),
      unique_key: self.unique_key.clone(),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn url_suffix_keeps_the_query_only_when_asked() {
    assert_eq!(url_suffix("page.html", true), None);
    assert_eq!(url_suffix("page.html#a", false), Some("#a"));
    assert_eq!(url_suffix("page.html?tab=api#a", false), Some("#a"));
    assert_eq!(url_suffix("page.html?tab=api#a", true), Some("?tab=api#a"));
    assert_eq!(url_suffix("page.html?tab=api", false), None);
    assert_eq!(url_suffix("page.html?tab=api", true), Some("?tab=api"));
    // A `?` in the fragment isn't a query.
    assert_eq!(url_suffix("page.html#a?b", true), Some("#a?b"));
  }

  #[test]
  fn conditions_are_flags_and_sorted_custom_names() {
    let conditions = Conditions::from_names(["workerd", "node", "custom", "workerd", "import"]);
    assert_eq!(
      conditions.flags,
      ExportsCondition::NODE | ExportsCondition::IMPORT
    );
    assert_eq!(conditions.custom(), ["custom", "workerd"]);
    assert!(conditions.contains_name("node"));
    assert!(conditions.contains_name("workerd"));
    assert!(!conditions.contains_name("browser"));
    assert_eq!(
      conditions.names().collect::<Vec<_>>(),
      ["import", "node", "custom", "workerd"]
    );
    // The order names are given in doesn't matter.
    assert_eq!(
      conditions,
      Conditions::from_names(["import", "custom", "node", "workerd"])
    );

    let mut inserted = Conditions::from(ExportsCondition::IMPORT);
    for name in ["workerd", "node", "custom", "custom"] {
      inserted.insert(name);
    }
    assert_eq!(inserted, conditions);

    let union = Conditions::from_names(["browser", "b"]).union(&Conditions::from_names(["a", "b"]));
    assert_eq!(union, Conditions::from_names(["browser", "a", "b"]));
    assert!(Conditions::default().is_empty());

    let json = serde_json::to_string(&conditions).unwrap();
    assert_eq!(json, r#"["import","node","custom","workerd"]"#);
    assert_eq!(
      serde_json::from_str::<Conditions>(&json).unwrap(),
      conditions
    );
  }
}
