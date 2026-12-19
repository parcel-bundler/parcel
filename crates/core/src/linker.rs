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
  collections::HashMap,
  hash::{Hash, Hasher},
  sync::Arc,
};

use rayon::prelude::*;

use crate::{
  Asset, AssetIndex, BundleGraph, BundleGraphDependencyResolution, CodeFrame, Dependency,
  Diagnostic, DiagnosticList, ImportType, ParcelOptions,
};

/// Decides what importers see for the dependencies it links, and what runs before bundles' entries.
///
/// Each method is called in parallel, so it must be a pure function of the graph.
pub trait Linker: Send + Sync {
  /// The module a dependency resolves to instead of its target. Called once for each dependency of
  /// each bundled asset that resolves to an asset. Linkers are tried in order, and the first to
  /// return a module links the dependency.
  fn link(
    &self,
    dependency: &LinkDependency,
    bundle_graph: &BundleGraph,
    options: &ParcelOptions,
  ) -> Result<Option<LinkedModule>, DiagnosticList>;

  /// The module for a dependency a resolver resolved as linked (`DependencyResolution::Linked`),
  /// which has no target: the linker generates it from the bundle graph, e.g. a list of the
  /// assets a framework found in it. Called once for each such dependency of each bundled asset.
  /// Linkers are tried in order, and the first to return a module generates it. It's an error if
  /// none does.
  #[allow(unused_variables)]
  fn generate(
    &self,
    dependency: &GenerateDependency,
    bundle_graph: &BundleGraph,
    options: &ParcelOptions,
  ) -> Result<Option<LinkedModule>, DiagnosticList> {
    Ok(None)
  }

  /// The output of a generated entry (see `Entry::generated`), e.g. a deployment config listing the
  /// build's bundles, which it refers to by `LinkCode::BundleName` and `LinkCode::BundleUrl`, so
  /// their final names are written in when it's packaged. The entry's asset holds the input its
  /// entry resolver gave it. Called once for each generated entry. Linkers are tried in order,
  /// and the first to return output generates the entry. It's an error if none does.
  ///
  /// The output is written as is: parts that only make sense in JavaScript, like
  /// `LinkCode::Require`, are errors. Names and URLs are written as JSON string literals.
  #[allow(unused_variables)]
  fn generate_entry(
    &self,
    entry: &GenerateEntry,
    bundle_graph: &BundleGraph,
    options: &ParcelOptions,
  ) -> Result<Option<LinkedModule>, DiagnosticList> {
    Ok(None)
  }

  /// A module that runs when the bundle starts, before its entries, e.g. to set up globals or
  /// register modules others load by id. Called once for each bundle. Every linker's module runs,
  /// in linker order.
  #[allow(unused_variables)]
  fn link_entry(
    &self,
    bundle_index: usize,
    bundle_graph: &BundleGraph,
    options: &ParcelOptions,
  ) -> Result<Option<LinkedModule>, DiagnosticList> {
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

/// A dependency resolved as linked, for a linker to generate (see `Linker::generate`).
pub struct GenerateDependency<'a> {
  pub importer_index: AssetIndex,
  pub importer: &'a Asset,
  pub dependency_index: usize,
  pub dependency: &'a Dependency,
}

/// A generated entry, for a linker to generate the output of (see `Linker::generate_entry`).
pub struct GenerateEntry<'a> {
  pub asset_index: AssetIndex,
  /// The entry's asset, whose content is the input its entry resolver gave it.
  pub asset: &'a Asset,
  /// The bundle the output is written as.
  pub bundle_index: usize,
}

/// A generated module that importers see in place of a dependency's resolution.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct LinkedModule {
  /// The module's id in packaged output. It must be unique, and stable between builds, e.g.
  /// derived from the importer's asset id and the dependency's index.
  pub id: String,
  /// Assets the code imports, each bound to a local name before the code runs.
  pub imports: Vec<LinkImport>,
  /// The module's code, in CommonJS form: it defines its exports on `exports` or `module.exports`,
  /// and refers to the assets it imports by their local names, or requires them through
  /// `LinkCode::Require` and `LinkCode::EvaluateAsync`.
  pub code: LinkedCode,
  /// Bundles holding modules the code requires synchronously, which the importer's bundle doesn't
  /// otherwise load before it runs. It loads these too.
  pub requires_bundles: Vec<usize>,
  /// For a module that synchronously requires async modules (see `BundleGraph::is_async_asset`),
  /// code that makes them available, e.g. by loading their bundle. The packager runs it, then enters
  /// them through the async module evaluator, before the module's code runs.
  pub async_link: LinkedCode,
}

impl LinkedModule {
  /// A module whose code is `code`, which loads what it requires (see [`Self::load_required`]).
  /// For linkers that only produce code, such as plugins.
  pub fn from_code(id: String, code: LinkedCode, bundle_graph: &BundleGraph) -> Self {
    let mut module = LinkedModule {
      id,
      code,
      ..Default::default()
    };
    module.load_required(bundle_graph);
    module
  }

  /// Adds the bundles holding the assets the code requires to [`Self::requires_bundles`], so
  /// importers load them before the module runs, wherever they are in the graph. Bundles in
  /// CommonJS output can't be imported this way, and async assets must be entered by the module
  /// itself (see [`Self::async_link`]), so neither is loaded.
  pub fn load_required(&mut self, bundle_graph: &BundleGraph) {
    for part in self.code.parts_deep() {
      let LinkCode::Require(asset) = part else {
        continue;
      };
      if bundle_graph.is_async_asset(*asset) {
        continue;
      }
      let Some(bundle) = bundle_graph.first_bundle_containing(*asset) else {
        continue;
      };
      if bundle_graph.bundles[bundle].target.output_format != crate::OutputFormat::Commonjs
        && !self.requires_bundles.contains(&bundle)
      {
        self.requires_bundles.push(bundle);
      }
    }
  }

  /// Assets the module requires by id: its imports, and those its code requires.
  pub fn required_assets(&self) -> impl Iterator<Item = AssetIndex> + '_ {
    self
      .imports
      .iter()
      .map(|import| import.asset)
      .chain(self.code.required_assets())
      .chain(self.async_link.required_assets())
  }

  /// Assets the module requires synchronously: its imports, and those its code requires with
  /// `LinkCode::Require`. Async ones must be entered before the module runs (see `async_link`).
  pub fn sync_required_assets(&self) -> impl Iterator<Item = AssetIndex> + '_ {
    self
      .imports
      .iter()
      .map(|import| import.asset)
      .chain(self.code.parts_deep().filter_map(|part| match part {
        LinkCode::Require(asset) => Some(*asset),
        _ => None,
      }))
  }

  /// Bundles whose names the module's code embeds.
  pub fn bundle_refs(&self) -> impl Iterator<Item = usize> + '_ {
    self.code.bundle_refs().chain(self.async_link.bundle_refs())
  }

  /// Assets the module refers to by id: those it requires, and those whose ids its code embeds.
  pub fn referenced_assets(&self) -> impl Iterator<Item = AssetIndex> + '_ {
    self.required_assets().chain(
      self
        .code
        .parts_deep()
        .chain(self.async_link.parts_deep())
        .filter_map(|part| match part {
          LinkCode::AssetId(asset) => Some(*asset),
          _ => None,
        }),
    )
  }
}

/// A generated module's code. Content hashed bundles' final names aren't known until packaging,
/// after linking, so code that embeds names refers to the bundles, and packagers write their names
/// in when they emit it. Packaging the importer's bundle waits for those names (see
/// `Content::bundle_dependencies` and `LinkedModule::bundle_refs`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct LinkedCode(Vec<LinkCode>);

/// A part of a generated module's code.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum LinkCode {
  Text(String),
  /// A string literal of the bundle's final name, relative to its dist dir (see `Bundle::name`).
  BundleName(usize),
  /// A string literal of the bundle's final URL (see `Bundle::absolute_url`).
  BundleUrl(usize),
  /// An object literal mapping the stable keys of the bundles whose final names differ from them
  /// (i.e. content hashed ones) to their final names, sorted by key. With `omit_empty_after`,
  /// nothing is written if there are none, and otherwise that text is written before the object.
  ImportMap {
    bundles: Vec<usize>,
    omit_empty_after: Option<String>,
  },
  /// An expression requiring the asset by id, evaluating to its exports. The asset must already be
  /// loaded when it runs, and entered if it's async (see `LinkedModule::async_link`).
  Require(AssetIndex),
  /// An expression evaluating the async asset through the async module evaluator, resolving to its
  /// exports. Its bundle must already be loaded when it runs.
  EvaluateAsync(AssetIndex),
  /// A string literal of the code.
  Quoted(LinkedCode),
  /// A string literal of the asset's id, e.g. for code that registers it to be loaded by id later.
  /// The asset keeps its id in packaged output, wherever it is.
  AssetId(AssetIndex),
}

impl LinkedCode {
  pub fn push_str(&mut self, text: &str) {
    match self.0.last_mut() {
      Some(LinkCode::Text(last)) => last.push_str(text),
      _ => self.0.push(LinkCode::Text(text.to_owned())),
    }
  }

  pub fn push(&mut self, part: LinkCode) {
    match part {
      LinkCode::Text(text) => self.push_str(&text),
      part => self.0.push(part),
    }
  }

  pub fn extend(&mut self, code: &LinkedCode) {
    for part in &code.0 {
      self.push(part.clone());
    }
  }

  pub fn parts(&self) -> &[LinkCode] {
    &self.0
  }

  pub fn is_empty(&self) -> bool {
    self.0.is_empty()
  }

  /// The code's parts, and those of the code it quotes, in order.
  fn parts_deep(&self) -> Box<dyn Iterator<Item = &LinkCode> + '_> {
    Box::new(self.0.iter().flat_map(|part| match part {
      LinkCode::Quoted(code) => code.parts_deep(),
      part => Box::new(std::iter::once(part)),
    }))
  }

  /// Bundles whose names the code embeds.
  pub fn bundle_refs(&self) -> impl Iterator<Item = usize> + '_ {
    self
      .parts_deep()
      .flat_map(|part| match part {
        LinkCode::BundleName(bundle) | LinkCode::BundleUrl(bundle) => std::slice::from_ref(bundle),
        LinkCode::ImportMap { bundles, .. } => bundles,
        _ => &[][..],
      })
      .copied()
  }

  /// Assets the code requires by id.
  pub fn required_assets(&self) -> impl Iterator<Item = AssetIndex> + '_ {
    self.parts_deep().filter_map(|part| match part {
      LinkCode::Require(asset) | LinkCode::EvaluateAsync(asset) => Some(*asset),
      _ => None,
    })
  }

  /// Writes the code as text, e.g. a generated entry's output (see `Linker::generate_entry`), with
  /// bundles' final names and URLs, and assets' ids, as JSON string literals. Parts that only make
  /// sense in JavaScript are errors.
  pub fn write_text(
    &self,
    dest: &mut String,
    bundle_graph: &BundleGraph,
  ) -> Result<(), Diagnostic> {
    for part in &self.0 {
      match part {
        LinkCode::Text(text) => dest.push_str(text),
        LinkCode::BundleName(bundle) => dest.push_str(&serde_json::to_string(
          &bundle_graph.bundles[*bundle].name(),
        )?),
        LinkCode::BundleUrl(bundle) => dest.push_str(&serde_json::to_string(
          &bundle_graph.bundles[*bundle].absolute_url(),
        )?),
        LinkCode::AssetId(asset) => {
          dest.push_str(&serde_json::to_string(bundle_graph.asset_id(*asset))?)
        }
        LinkCode::Quoted(code) => {
          let mut quoted = String::new();
          code.write_text(&mut quoted, bundle_graph)?;
          dest.push_str(&serde_json::to_string(&quoted)?);
        }
        LinkCode::ImportMap {
          bundles,
          omit_empty_after,
        } => {
          let mut entries: Vec<(String, String)> = bundles
            .iter()
            .map(|&index| &bundle_graph.bundles[index])
            .map(|bundle| (bundle.stable_key(), bundle.name()))
            .filter(|(stable_key, name)| stable_key != name)
            .collect();
          if let Some(prefix) = omit_empty_after {
            if entries.is_empty() {
              continue;
            }
            dest.push_str(prefix);
          }
          entries.sort_unstable();
          entries.dedup();
          let map: serde_json::Map<String, serde_json::Value> = entries
            .into_iter()
            .map(|(stable_key, name)| (stable_key, name.into()))
            .collect();
          dest.push_str(&serde_json::to_string(&map)?);
        }
        LinkCode::Require(_) | LinkCode::EvaluateAsync(_) => {
          return Err(Diagnostic::from_message(
            "Generated entries can't require modules: only JavaScript bundles can".into(),
          ));
        }
      }
    }
    Ok(())
  }

  /// Whether the code evaluates async assets itself, so needs the async module evaluator.
  pub fn evaluates_async(&self) -> bool {
    self
      .parts_deep()
      .any(|part| matches!(part, LinkCode::EvaluateAsync(_)))
  }
}

impl From<String> for LinkedCode {
  fn from(text: String) -> Self {
    let mut code = LinkedCode::default();
    code.push_str(&text);
    code
  }
}

impl std::fmt::Write for LinkedCode {
  fn write_str(&mut self, text: &str) -> std::fmt::Result {
    self.push_str(text);
    Ok(())
  }
}

/// An asset a generated module imports.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LinkImport {
  /// The name the module's code refers to the asset's exports by.
  pub local: String,
  pub asset: AssetIndex,
}

/// The generated modules linked dependencies resolve to.
#[derive(Debug, Default)]
pub struct LinkTable {
  /// By importer, then by dependency index.
  links: HashMap<AssetIndex, Box<[(u32, Arc<LinkedModule>)]>>,
  /// The modules that run before each bundle's entries, by bundle id.
  entries: HashMap<u64, Box<[Arc<LinkedModule>]>>,
  /// The output of generated entries, by their asset.
  generated: HashMap<AssetIndex, Arc<LinkedModule>>,
}

impl LinkTable {
  /// The module `key` identifies, if any.
  pub fn module(&self, key: LinkKey) -> Option<&Arc<LinkedModule>> {
    match key {
      LinkKey::Dependency {
        importer,
        dependency,
      } => self.get(importer, dependency as usize),
      LinkKey::Entry { bundle, index } => self.entries.get(&bundle)?.get(index as usize),
    }
  }

  /// The modules that run before the entries of the bundle with id `bundle`, in order.
  pub fn for_bundle(&self, bundle: u64) -> &[Arc<LinkedModule>] {
    self.entries.get(&bundle).map_or(&[], |modules| modules)
  }

  /// The module the dependency `dependency_index` of `importer` is linked to, if any.
  pub fn get(&self, importer: AssetIndex, dependency_index: usize) -> Option<&Arc<LinkedModule>> {
    self
      .links
      .get(&importer)?
      .iter()
      .find(|(index, _)| *index as usize == dependency_index)
      .map(|(_, module)| module)
  }

  /// The output a linker generated for the generated entry whose asset is `asset`, if any.
  pub fn generated_entry(&self, asset: AssetIndex) -> Option<&Arc<LinkedModule>> {
    self.generated.get(&asset)
  }

  /// The modules the dependencies of `importer` are linked to, in dependency order.
  pub fn for_asset(&self, importer: AssetIndex) -> &[(u32, Arc<LinkedModule>)] {
    self.links.get(&importer).map_or(&[], |links| links)
  }

  /// Every linked module, in no particular order.
  pub fn modules(&self) -> impl Iterator<Item = &Arc<LinkedModule>> {
    self
      .links
      .values()
      .flat_map(|links| links.iter().map(|(_, module)| module))
      .chain(self.entries.values().flatten())
      .chain(self.generated.values())
  }

  pub fn is_empty(&self) -> bool {
    self.links.is_empty() && self.entries.is_empty() && self.generated.is_empty()
  }

  /// A hash of the modules that run before the entries of the bundle with id `bundle`, and those
  /// the dependencies of its `assets` are linked to. The bundle's packaged output changes when
  /// this does, even if its assets didn't.
  pub fn hash_bundle(&self, bundle: u64, assets: &[AssetIndex]) -> u64 {
    let mut hasher = xxhash_rust::xxh3::Xxh3::new();
    self.for_bundle(bundle).hash(&mut hasher);
    for asset in assets {
      self.generated_entry(*asset).hash(&mut hasher);
      for (dependency_index, module) in self.for_asset(*asset) {
        dependency_index.hash(&mut hasher);
        module.hash(&mut hasher);
      }
    }
    hasher.finish()
  }
}

/// Links the dependencies of every bundled asset with `linkers`.
pub(crate) fn link(
  bundle_graph: &BundleGraph,
  linkers: &[Arc<dyn Linker>],
  options: &ParcelOptions,
) -> Result<LinkTable, DiagnosticList> {
  let results: Vec<Result<Option<(AssetIndex, Box<[(u32, Arc<LinkedModule>)]>)>, DiagnosticList>> =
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
          let resolution = bundle_graph.dependency_resolution(importer_index, dependency_index);
          if resolution == BundleGraphDependencyResolution::Linked {
            let dependency = GenerateDependency {
              importer_index,
              importer,
              dependency_index,
              dependency,
            };
            let mut generated = None;
            for linker in linkers {
              generated = linker.generate(&dependency, bundle_graph, options)?;
              if generated.is_some() {
                break;
              }
            }
            let Some(module) = generated else {
              return Err(not_generated(&dependency).into());
            };
            links.push((dependency_index as u32, Arc::new(module)));
            continue;
          }
          let (target_index, bundle_index) = match resolution {
            // Code that can't run in the importer's environment is in bundles of its own
            // environment, even when imported synchronously.
            BundleGraphDependencyResolution::Asset(target)
              if !dependency
                .target
                .environment
                .runs_in(importer.target.environment) =>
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
          for linker in linkers {
            if let Some(module) = linker.link(&dependency, bundle_graph, options)? {
              links.push((dependency_index as u32, Arc::new(module)));
              break;
            }
          }
        }
        Ok((!links.is_empty()).then(|| (importer_index, links.into_boxed_slice())))
      })
      .collect();

  let entry_results: Vec<Result<Option<(u64, Box<[Arc<LinkedModule>]>)>, DiagnosticList>> = (0
    ..bundle_graph.bundles.len())
    .into_par_iter()
    .map(|bundle_index| {
      let mut modules = Vec::new();
      for linker in linkers {
        if let Some(module) = linker.link_entry(bundle_index, bundle_graph, options)? {
          modules.push(Arc::new(module));
        }
      }
      Ok((!modules.is_empty()).then(|| {
        (
          bundle_graph.bundles[bundle_index].id,
          modules.into_boxed_slice(),
        )
      }))
    })
    .collect();

  let generated_results: Vec<Result<(AssetIndex, Arc<LinkedModule>), DiagnosticList>> =
    generated_entries(bundle_graph)
      .collect::<Vec<_>>()
      .into_par_iter()
      .map(|(asset_index, bundle_index)| {
        let entry = GenerateEntry {
          asset_index,
          asset: bundle_graph.asset_graph.asset(asset_index),
          bundle_index,
        };
        for linker in linkers {
          if let Some(module) = linker.generate_entry(&entry, bundle_graph, options)? {
            return Ok((asset_index, Arc::new(module)));
          }
        }
        Err(entry_not_generated(&entry).into())
      })
      .collect();

  let mut table = LinkTable::default();
  let mut errors = Vec::new();
  for result in generated_results {
    match result {
      Ok((asset, module)) => {
        table.generated.insert(asset, module);
      }
      Err(error) => errors.extend(error.0),
    }
  }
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
  if !errors.is_empty() {
    return Err(DiagnosticList(errors));
  }
  Ok(table)
}

/// The assets of generated entries, and the bundles they're written as.
fn generated_entries<'a>(
  bundle_graph: &'a BundleGraph,
) -> impl Iterator<Item = (AssetIndex, usize)> + 'a {
  let asset_graph = &bundle_graph.asset_graph;
  asset_graph
    .entries
    .iter()
    .filter(|entry| entry.generated)
    .filter_map(|entry| asset_graph.resolved_entry(entry))
    .filter_map(|asset| Some((asset, bundle_graph.first_bundle_containing(asset)?)))
}

/// The error for a generated entry that no linker generated.
fn entry_not_generated(entry: &GenerateEntry) -> Diagnostic {
  Diagnostic {
    hints: vec![
      "Its entry resolver marked it as generated, for a linker to generate. Add that linker to .parcelrc, or check that it handles this entry.".into(),
    ],
    ..Diagnostic::from_message(format!(
      "No linker generated the entry {}",
      entry.asset.loc.url
    ))
  }
}

/// The error for a dependency resolved as linked that no linker generated.
fn not_generated(dependency: &GenerateDependency) -> Diagnostic {
  Diagnostic {
    code_frames: dependency
      .dependency
      .loc
      .iter()
      .map(|loc| CodeFrame::from_loc(loc, None))
      .collect(),
    hints: vec![
      "A resolver resolved it as linked, for a linker to generate. Add that linker to .parcelrc, or check that it handles this dependency.".into(),
    ],
    ..Diagnostic::from_message(format!(
      "No linker generated '{}', imported from {}",
      dependency.dependency.specifier, dependency.importer.loc.url
    ))
  }
}
