//! Linkers decide what an importer sees for a dependency once the bundle graph is complete.
//!
//! Transformers decide where modules live (their environment, and the dependencies between them)
//! from one file at a time. Some dependencies need more than that to be packaged: an import that
//! crosses from one environment into another may need to resolve to a generated module (e.g. a
//! reference to a client component, or a stub that calls a server function) built from facts only
//! the finished graph knows, like which of the target's exports are used, or which bundles load it.
//!
//! Linking runs after bundling and naming, and before packaging. It doesn't change the bundle
//! graph: each linked dependency gets a generated module, kept in a side table on the graph (see
//! `BundleGraph::links`), that packagers emit in place of the dependency's resolution. Generated
//! modules may only import assets already in the graph, so linking never creates bundles, and
//! bundling runs once.

use std::{
  collections::{HashMap, HashSet},
  hash::{Hash, Hasher},
  sync::Arc,
};

use rayon::prelude::*;

use crate::{
  Asset, AssetFlags, AssetIndex, AssetType, BundleBehavior, BundleGraph,
  BundleGraphDependencyResolution, CodeFrame, Dependency, DependencyResolution, Diagnostic,
  DiagnosticList, EnvironmentFlags, ImportType, ParcelOptions, SymbolName,
};

/// Decides what importers see for the dependencies it links, and what runs before bundles' entries.
/// Only application targets run linkers. Libraries leave linking to the consuming application.
///
/// Each method is called in parallel, so it must be a pure function of the graph.
pub trait Linker: Send + Sync {
  /// The module a dependency resolves to instead of its target. Called once for each dependency of
  /// each bundled asset that resolves to an asset. Linkers are tried in order, and the first to
  /// return a module links the dependency. The module provides everything the importer sees, so it
  /// must pass through any symbols the dependency requests that the linker leaves alone (see
  /// `AssetGraph::dependency_symbols`).
  fn link(
    &self,
    dependency: &LinkDependency,
    bundle_graph: &BundleGraph,
    options: &ParcelOptions,
  ) -> Result<Option<GeneratedModule>, DiagnosticList>;

  /// A module that runs when the bundle starts, before its entries, e.g. to set up globals or
  /// register modules others load by id. Called once for each bundle. Every linker's module runs,
  /// in linker order.
  #[allow(unused_variables)]
  fn link_entry(
    &self,
    bundle_index: usize,
    bundle_graph: &BundleGraph,
    options: &ParcelOptions,
  ) -> Result<Option<GeneratedModule>, DiagnosticList> {
    Ok(None)
  }
}

/// Identifies a linked module (see `LinkTable::module`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LinkKey {
  /// The module the dependency `dependency` of `importer` is linked to.
  Dependency {
    importer: AssetIndex,
    dependency: u32,
  },
  /// The `index`th module that runs before the entries of the bundle with id `bundle`.
  Entry { bundle: u64, index: u32 },
}

/// A dependency to link, and what it resolved to.
pub struct LinkDependency<'a> {
  pub importer_index: AssetIndex,
  pub importer: &'a Asset,
  pub dependency_index: usize,
  pub dependency: &'a Dependency,
  pub target_index: AssetIndex,
  pub target: &'a Asset,
  /// The bundle the dependency loads, if it resolved to one rather than to an asset in the
  /// importer's bundle.
  pub bundle_index: Option<u32>,
}

/// A dependency whose resolver generates the module for it (see `Resolver::generate`).
pub struct GenerateDependency<'a> {
  pub importer_index: AssetIndex,
  pub importer: &'a Asset,
  pub dependency_index: usize,
  pub dependency: &'a Dependency,
}

/// A module generated from the bundle graph, by a linker or a resolver (see `Resolver::generate`),
/// that importers see in place of a dependency's resolution.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct GeneratedModule {
  /// The module's id in packaged output. It must be unique, and stable between builds, e.g.
  /// derived from the importer's asset id and the dependency's index.
  pub id: String,
  /// The module's code, in CommonJS form, which refers to assets and bundles through its parts. It
  /// may define exports on `exports` or `module.exports` itself.
  pub code: GeneratedCode,
  /// Expressions for the module's exports, evaluated after `code`, which packagers define. The
  /// namespace is the whole exports object. An expression that only imports a symbol is a live
  /// re-export of it. If the importer loads the dependency lazily, it gets a promise for these.
  pub exports: Vec<(SymbolName, GeneratedCode)>,
  /// Bundles holding modules the code requires synchronously, which the importer's bundle doesn't
  /// otherwise load before it runs, in the order to load them. It loads these too.
  pub requires_bundles: Vec<usize>,
}

/// Where a generated module runs.
#[derive(Clone, Copy, Debug)]
pub enum GeneratedFor {
  /// It's what a dependency of the asset resolves to.
  Importer(AssetIndex),
  /// It runs before the entries of the bundle at this index.
  Bundle(usize),
}

impl GeneratedModule {
  /// A module with `code` and `exports`, which loads what they require (see
  /// [`Self::load_required`]). For plugins, which only produce code.
  pub fn from_code(
    id: String,
    code: GeneratedCode,
    exports: Vec<(SymbolName, GeneratedCode)>,
    generated_for: GeneratedFor,
    bundle_graph: &BundleGraph,
  ) -> Self {
    let mut module = GeneratedModule {
      id,
      code,
      exports,
      ..Default::default()
    };
    module.load_required(generated_for, bundle_graph);
    module
  }

  /// Adds the bundles holding the assets the code requires to [`Self::requires_bundles`], with
  /// those they need loaded first, so they're loaded before the module runs, wherever they are in
  /// the graph. Assets that are in every bundle the module runs in need nothing.
  fn load_required(&mut self, generated_for: GeneratedFor, bundle_graph: &BundleGraph) {
    let mut loaded = HashSet::new();
    let mut requires_bundles = std::mem::take(&mut self.requires_bundles);
    for asset in self.sync_required_assets() {
      let bundles = bundle_graph.bundles_containing(asset);
      let Some(&bundle) = bundles.first() else {
        continue;
      };
      let bundle = bundle as usize;
      if loaded.contains(&bundle) || generated_for.runs_only_in(bundles, bundle_graph) {
        continue;
      }
      // Bundles don't load the bundles they reference themselves. The bundle comes first here, so
      // load them in reverse.
      let environment = bundle_graph.bundles[bundle].target.environment;
      let bundles: Vec<usize> = bundle_graph.referenced_bundles(bundle).collect();
      for index in bundles.into_iter().rev() {
        let referenced = &bundle_graph.bundles[index];
        if referenced.ty == AssetType::Js
          && referenced.bundle_behavior != BundleBehavior::Inline
          && referenced.target.environment.runs_in(environment)
          && loaded.insert(index)
        {
          requires_bundles.push(index);
        }
      }
    }
    self.requires_bundles = requires_bundles;
  }

  /// The parts of the module's code and exports, and those of the code they quote, in order.
  fn parts(&self) -> impl Iterator<Item = &CodePart> + '_ {
    let exports = self.exports.iter().map(|(_, code)| code);
    std::iter::once(&self.code)
      .chain(exports)
      .flat_map(|code| code.parts_deep())
  }

  /// Bundles whose names the module embeds.
  pub fn bundle_refs(&self) -> impl Iterator<Item = usize> + '_ {
    self
      .parts()
      .flat_map(|part| match part {
        CodePart::BundleName(bundle) | CodePart::BundleUrl(bundle) => std::slice::from_ref(bundle),
        CodePart::ImportMap { bundles, .. } => bundles,
        _ => &[][..],
      })
      .copied()
  }

  /// Assets the module evaluates.
  pub fn required_assets(&self) -> impl Iterator<Item = AssetIndex> + '_ {
    self.parts().filter_map(|part| match part {
      CodePart::ImportSymbol { asset, .. }
      | CodePart::Require(asset)
      | CodePart::EvaluateAsync(asset) => Some(*asset),
      _ => None,
    })
  }

  /// Whether the module evaluates async assets itself, so needs the async module evaluator.
  pub fn evaluates_async(&self) -> bool {
    self
      .parts()
      .any(|part| matches!(part, CodePart::EvaluateAsync(_)))
  }

  /// Assets the module requires with `CodePart::ImportSymbol` or `CodePart::Require`. Async ones must
  /// be entered before the module runs.
  pub fn sync_required_assets(&self) -> impl Iterator<Item = AssetIndex> + '_ {
    self.parts().filter_map(|part| match part {
      CodePart::ImportSymbol { asset, .. } | CodePart::Require(asset) => Some(*asset),
      _ => None,
    })
  }

  /// Assets the module refers to by id: those it requires, and those whose ids it embeds.
  pub fn referenced_assets(&self) -> impl Iterator<Item = AssetIndex> + '_ {
    self.parts().filter_map(|part| match part {
      CodePart::ImportSymbol { asset, .. }
      | CodePart::Require(asset)
      | CodePart::EvaluateAsync(asset)
      | CodePart::AssetId(asset) => Some(*asset),
      _ => None,
    })
  }
}

impl GeneratedFor {
  /// Whether every bundle the module runs in is one of `bundles`, which are in order.
  fn runs_only_in(self, bundles: &[u32], bundle_graph: &BundleGraph) -> bool {
    let contains = |index: &u32| bundles.binary_search(index).is_ok();
    match self {
      GeneratedFor::Importer(importer) => bundle_graph
        .bundles_containing(importer)
        .iter()
        .all(contains),
      GeneratedFor::Bundle(index) => contains(&(index as u32)),
    }
  }
}

/// A generated module's code. Content hashed bundles' final names aren't known until packaging,
/// after linking, so code that embeds names refers to the bundles, and packagers write their names
/// in when they emit it. Packaging the importer's bundle waits for those names (see
/// `Content::bundle_dependencies` and `GeneratedCode::bundle_refs`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct GeneratedCode(Vec<CodePart>);

/// A part of a generated module's code.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CodePart {
  Text(String),
  /// A string literal of the bundle's final name, relative to its dist dir (see `Bundle::name`).
  BundleName(usize),
  /// A string literal of the bundle's final URL (see `Bundle::absolute_url`).
  BundleUrl(usize),
  /// An object literal mapping the stable keys of the bundles whose final names differ from them
  /// (i.e. content hashed ones) to their final names, sorted by key. With `omit_empty_after`,
  /// nothing is written if there are none, and otherwise that text is written before the object.
  ImportMap {
    /// Shared, since every export of a module may refer to the same bundles.
    bundles: Arc<[usize]>,
    omit_empty_after: Option<String>,
  },
  /// An expression for an export of the asset, or its exports object for the namespace. The asset is
  /// evaluated before the module's code, like an import, and the export is read each time the
  /// expression is evaluated.
  ImportSymbol {
    asset: AssetIndex,
    name: SymbolName,
  },
  /// An expression requiring the asset by id, evaluating to its exports. The asset must already be
  /// loaded when it runs (see `GeneratedModule::requires_bundles`). If it's async, the packager
  /// evaluates it before the module's code runs.
  Require(AssetIndex),
  /// An expression evaluating the async asset through the async module evaluator, resolving to its
  /// exports. Its bundle must already be loaded when it runs.
  EvaluateAsync(AssetIndex),
  /// A string literal of the code.
  Quoted(GeneratedCode),
  /// A string literal of the asset's id, e.g. for code that registers it to be loaded by id later.
  /// The asset keeps its id in packaged output, wherever it is.
  AssetId(AssetIndex),
}

impl GeneratedCode {
  pub fn push_str(&mut self, text: &str) {
    match self.0.last_mut() {
      Some(CodePart::Text(last)) => last.push_str(text),
      _ => self.0.push(CodePart::Text(text.to_owned())),
    }
  }

  pub fn push(&mut self, part: CodePart) {
    match part {
      CodePart::Text(text) => self.push_str(&text),
      part => self.0.push(part),
    }
  }

  pub fn extend(&mut self, code: &GeneratedCode) {
    for part in &code.0 {
      self.push(part.clone());
    }
  }

  pub fn parts(&self) -> &[CodePart] {
    &self.0
  }

  pub fn is_empty(&self) -> bool {
    self.0.is_empty()
  }

  /// The code's parts, and those of the code it quotes, in order.
  fn parts_deep(&self) -> Box<dyn Iterator<Item = &CodePart> + '_> {
    Box::new(self.0.iter().flat_map(|part| match part {
      CodePart::Quoted(code) => code.parts_deep(),
      part => Box::new(std::iter::once(part)),
    }))
  }
}

impl From<String> for GeneratedCode {
  fn from(text: String) -> Self {
    let mut code = GeneratedCode::default();
    code.push_str(&text);
    code
  }
}

impl std::fmt::Write for GeneratedCode {
  fn write_str(&mut self, text: &str) -> std::fmt::Result {
    self.push_str(text);
    Ok(())
  }
}

/// The generated modules linked dependencies resolve to.
#[derive(Debug, Default)]
pub struct LinkTable {
  /// By importer, then by dependency index.
  links: HashMap<AssetIndex, Links>,
  /// The modules that run before each bundle's entries, by bundle id.
  entries: HashMap<u64, Box<[Arc<GeneratedModule>]>>,
}

/// The modules an asset's dependencies are linked to, by dependency index.
#[derive(Debug)]
struct Links {
  modules: Box<[(u32, Arc<GeneratedModule>)]>,
  /// A hash of `modules`, computed once as they're linked, in parallel.
  hash: u64,
}

impl Links {
  fn new(modules: Vec<(u32, Arc<GeneratedModule>)>) -> Self {
    let mut hasher = xxhash_rust::xxh3::Xxh3::new();
    modules.hash(&mut hasher);
    Links {
      hash: hasher.finish(),
      modules: modules.into_boxed_slice(),
    }
  }
}

impl LinkTable {
  /// The module `key` identifies, if any.
  pub fn module(&self, key: LinkKey) -> Option<&Arc<GeneratedModule>> {
    match key {
      LinkKey::Dependency {
        importer,
        dependency,
      } => self.get(importer, dependency as usize),
      LinkKey::Entry { bundle, index } => self.entries.get(&bundle)?.get(index as usize),
    }
  }

  /// The modules that run before the entries of the bundle with id `bundle`, in order.
  pub fn for_bundle(&self, bundle: u64) -> &[Arc<GeneratedModule>] {
    self.entries.get(&bundle).map_or(&[], |modules| modules)
  }

  /// The module the dependency `dependency_index` of `importer` is linked to, if any.
  pub fn get(
    &self,
    importer: AssetIndex,
    dependency_index: usize,
  ) -> Option<&Arc<GeneratedModule>> {
    self
      .links
      .get(&importer)?
      .modules
      .iter()
      .find(|(index, _)| *index as usize == dependency_index)
      .map(|(_, module)| module)
  }

  /// The modules the dependencies of `importer` are linked to, in dependency order.
  pub fn for_asset(&self, importer: AssetIndex) -> &[(u32, Arc<GeneratedModule>)] {
    self
      .links
      .get(&importer)
      .map_or(&[], |links| &links.modules)
  }

  /// Every linked module, in no particular order.
  pub fn modules(&self) -> impl Iterator<Item = &Arc<GeneratedModule>> {
    self
      .links
      .values()
      .flat_map(|links| links.modules.iter().map(|(_, module)| module))
      .chain(self.entries.values().flatten())
  }

  pub fn is_empty(&self) -> bool {
    self.links.is_empty() && self.entries.is_empty()
  }

  /// A hash of the modules that run before the entries of the bundle with id `bundle`, and those
  /// the dependencies of its `assets` are linked to. The bundle's packaged output changes when
  /// this does, even if its assets didn't.
  pub fn hash_bundle(&self, bundle: u64, assets: &[AssetIndex]) -> u64 {
    let mut hasher = xxhash_rust::xxh3::Xxh3::new();
    self.for_bundle(bundle).hash(&mut hasher);
    for links in assets.iter().filter_map(|asset| self.links.get(asset)) {
      links.hash.hash(&mut hasher);
    }
    hasher.finish()
  }
}

/// Links the dependencies and entries of application bundles with `linkers`.
pub(crate) fn link(
  bundle_graph: &BundleGraph,
  linkers: &[Arc<dyn Linker>],
  options: &ParcelOptions,
) -> Result<LinkTable, DiagnosticList> {
  let results: Vec<Result<Option<(AssetIndex, Links)>, DiagnosticList>> =
    (0..bundle_graph.asset_graph.assets.len())
      .into_par_iter()
      .map(|index| {
        let importer_index = AssetIndex(index as u32);
        if bundle_graph
          .first_bundle_containing(importer_index)
          .is_none()
        {
          return Ok(None);
        }
        let importer = bundle_graph.asset_graph.asset(importer_index);
        let is_library = importer.target.flags.contains(EnvironmentFlags::IS_LIBRARY);
        let mut links = Vec::new();
        for (dependency_index, dependency) in importer.dependencies.iter().enumerate() {
          // It evaluates to nothing, or to the files that load it, which the packager lists, so
          // there's nothing to link.
          if matches!(
            dependency.import_type,
            ImportType::None | ImportType::Assets
          ) {
            continue;
          }
          // Libraries emit a file per module, with no runtime to register generated modules.
          // Ordinary imports keep their targets, but a generator has no target to fall back to.
          if is_library {
            if matches!(dependency.resolution, DependencyResolution::Generate(_)) {
              return Err(generated_in_library(dependency).into());
            }
            continue;
          }
          if let DependencyResolution::Generate(generator) = &dependency.resolution {
            let dependency = GenerateDependency {
              importer_index,
              importer,
              dependency_index,
              dependency,
            };
            let Some(module) = generator.generate(&dependency, bundle_graph, options)? else {
              return Err(not_generated(&dependency).into());
            };
            links.push((dependency_index as u32, Arc::new(module)));
            continue;
          }
          let resolution = bundle_graph.dependency_resolution(importer_index, dependency_index);
          let (target_index, bundle_index) = match resolution {
            // Code that can't run in the importer's environment is in bundles of its own
            // environment, even when imported synchronously.
            BundleGraphDependencyResolution::Asset(target)
              if dependency.crosses_environments(
                importer.target.environment,
                Some(&bundle_graph.asset_graph.asset(target).target),
              ) =>
            {
              (
                target,
                bundle_graph
                  .first_bundle_containing(target)
                  .map(|index| index as u32),
              )
            }
            BundleGraphDependencyResolution::Asset(target) => (target, None),
            BundleGraphDependencyResolution::Bundle {
              bundle_index,
              asset_index,
            } => (asset_index, Some(bundle_index)),
            _ => continue,
          };
          let dependency = LinkDependency {
            importer_index,
            importer,
            dependency_index,
            dependency,
            target_index,
            target: bundle_graph.asset_graph.asset(target_index),
            bundle_index,
          };
          let mut linked = None;
          for linker in linkers {
            linked = linker.link(&dependency, bundle_graph, options)?;
            if linked.is_some() {
              break;
            }
          }
          if let Some(module) = linked {
            links.push((dependency_index as u32, Arc::new(module)));
          } else if needs_linker(&dependency) {
            return Err(not_linked(&dependency).into());
          }
        }
        Ok((!links.is_empty()).then(|| (importer_index, Links::new(links))))
      })
      .collect();

  let entry_results: Vec<Result<Option<(u64, Box<[Arc<GeneratedModule>]>)>, DiagnosticList>> = (0
    ..bundle_graph.bundles.len())
    .into_par_iter()
    .map(|bundle_index| {
      let bundle = &bundle_graph.bundles[bundle_index];
      if bundle.target.flags.contains(EnvironmentFlags::IS_LIBRARY) {
        return Ok(None);
      }
      let mut modules = Vec::new();
      for linker in linkers {
        if let Some(module) = linker.link_entry(bundle_index, bundle_graph, options)? {
          modules.push(Arc::new(module));
        }
      }
      Ok((!modules.is_empty()).then(|| (bundle.id, modules.into_boxed_slice())))
    })
    .collect();

  let mut table = LinkTable::default();
  let mut errors = Vec::new();
  for result in results {
    match result {
      Ok(Some((importer, links))) => {
        table.links.insert(importer, links);
      }
      Ok(None) => {}
      Err(error) => errors.extend(error.0),
    }
  }
  for result in entry_results {
    match result {
      Ok(Some((bundle, modules))) => {
        table.entries.insert(bundle, modules);
      }
      Ok(None) => {}
      Err(error) => errors.extend(error.0),
    }
  }
  if errors.is_empty() {
    errors.extend(unbundled_requires(&table, bundle_graph));
  }
  if !errors.is_empty() {
    return Err(DiagnosticList(errors));
  }
  Ok(table)
}

/// Errors for generated modules that require assets no bundle has, which would fail when they run.
fn unbundled_requires(table: &LinkTable, bundle_graph: &BundleGraph) -> Vec<Diagnostic> {
  let mut assets: Vec<AssetIndex> = table
    .modules()
    .flat_map(|module| module.required_assets())
    .filter(|&asset| bundle_graph.bundles_containing(asset).is_empty())
    .collect();
  assets.sort_unstable();
  assets.dedup();
  assets
    .into_iter()
    .map(|asset| {
      let asset = bundle_graph.asset_graph.asset(asset);
      let reason = if asset.flags.contains(AssetFlags::SPLIT) {
        "The module was split by its exports."
      } else {
        "Nothing uses the module itself, only modules it re-exports."
      };
      Diagnostic {
        hints: vec![format!(
          "{reason} Import the symbols the dependency requests from the assets they resolve to instead."
        )],
        ..Diagnostic::from_message(format!(
          "A plugin generated a module that requires '{}', which isn't in any bundle",
          asset.loc.url
        ))
      }
    })
    .collect()
}

/// Whether nothing but a linker can give the importer what the dependency evaluates to: code built
/// for an environment that can't run in the importer's. Libraries leave the import, with its `env`
/// attribute, for whatever builds the app.
fn needs_linker(dependency: &LinkDependency) -> bool {
  let importer = &dependency.importer.target;
  dependency.dependency.import_type == ImportType::JavaScript
    && dependency.importer.ty == AssetType::Js
    && dependency
      .dependency
      .crosses_environments(importer.environment, Some(&dependency.target.target))
}

/// The error for a dependency that needs a linker (see `needs_linker`) and that none linked.
fn not_linked(dependency: &LinkDependency) -> Diagnostic {
  Diagnostic {
    code_frames: dependency
      .dependency
      .loc
      .iter()
      .map(|loc| CodeFrame::from_loc(loc, None))
      .collect(),
    hints: vec![
      "Import it with `type: 'assets'` for the files that load it in a page, or `type: 'url'` for its URL. If a framework handles this import, check that its linker is in .parcelrc.".into(),
    ],
    ..Diagnostic::from_message(format!(
      "'{}' is built for the {} environment, so {}, which runs in the {} environment, can't import it",
      dependency.dependency.specifier,
      dependency.dependency.target.environment,
      dependency.importer.loc.url,
      dependency.importer.target.environment,
    ))
  }
}

fn generated_in_library(dependency: &Dependency) -> Diagnostic {
  Diagnostic {
    code_frames: dependency
      .loc
      .iter()
      .map(|loc| CodeFrame::from_loc(loc, None))
      .collect(),
    hints: vec![
      "Resolve the import to a file, or mark it as external to leave it to the consuming application.".into(),
    ],
    ..Diagnostic::from_message(format!(
      "Cannot generate a module for '{}' in a library target",
      dependency.specifier
    ))
  }
}

/// The error for a dependency whose resolver didn't generate a module for it.
fn not_generated(dependency: &GenerateDependency) -> Diagnostic {
  Diagnostic {
    code_frames: dependency
      .dependency
      .loc
      .iter()
      .map(|loc| CodeFrame::from_loc(loc, None))
      .collect(),
    hints: vec![
      "A resolver resolved it with `generate`. Return a module for it from that resolver's `generate` method.".into(),
    ],
    ..Diagnostic::from_message(format!(
      "The resolver of '{}', imported from {}, didn't generate a module for it",
      dependency.dependency.specifier, dependency.importer.loc.url
    ))
  }
}
