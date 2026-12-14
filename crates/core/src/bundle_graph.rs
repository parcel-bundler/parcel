use std::{
  cmp::Reverse,
  collections::{HashMap, HashSet},
  sync::OnceLock,
};

use fixedbitset::FixedBitSet;
use indexmap::{IndexMap, IndexSet};

use crate::{
  AssetFlags, AssetIndex, AssetTag, AssetType, BundleBehavior, BundleFlags, DependencyResolution,
  Entry, Environment, GeneratedModule, PathId, asset_graph::AssetGraph, bundle::Bundle,
  linker::LinkTable,
};

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct DependencyId {
  pub asset: AssetIndex,
  pub dependency: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BundleGraphDependencyResolution {
  None,
  Deferred,
  External,
  Excluded,
  /// A module the resolver generates (see `Resolver::generate`).
  Generated,
  Asset(AssetIndex),
  Internalized(AssetIndex),
  Bundle {
    bundle_index: u32,
    asset_index: AssetIndex,
  },
}

bitflags::bitflags! {
  /// The kinds of bundles that reference a bundle as a dependency target.
  #[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
  struct Referrers: u8 {
    /// HTML pages, which load its references and provide its manifest.
    const HTML = 1 << 0;
    /// SVG and XML documents, which load its references.
    const DOCUMENT = 1 << 1;
    /// Anything else.
    const OTHER = 1 << 2;
  }
}

bitflags::bitflags! {
  /// The environments that a bundle graph contains.
  #[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
  pub struct BundleEnvironments: u16 {
    const BROWSER = 1 << 0;
    const WEB_WORKER = 1 << 1;
    const SERVICE_WORKER = 1 << 2;
    const WORKLET = 1 << 3;
    const NODE = 1 << 4;
    const ELECTRON_MAIN = 1 << 5;
    const ELECTRON_RENDERER = 1 << 6;
    const REACT_CLIENT = 1 << 7;
    const REACT_SERVER = 1 << 8;
    const BUN = 1 << 9;
    const DENO = 1 << 10;
    const WORKERD = 1 << 11;
  }
}

impl From<Environment> for BundleEnvironments {
  fn from(value: Environment) -> Self {
    match value {
      Environment::Browser => BundleEnvironments::BROWSER,
      Environment::WebWorker => BundleEnvironments::WEB_WORKER,
      Environment::ServiceWorker => BundleEnvironments::SERVICE_WORKER,
      Environment::Worklet => BundleEnvironments::WORKLET,
      Environment::Node => BundleEnvironments::NODE,
      Environment::ElectronMain => BundleEnvironments::ELECTRON_MAIN,
      Environment::ElectronRenderer => BundleEnvironments::ELECTRON_RENDERER,
      Environment::ReactClient => BundleEnvironments::REACT_CLIENT,
      Environment::ReactServer => BundleEnvironments::REACT_SERVER,
      Environment::Bun => BundleEnvironments::BUN,
      Environment::Deno => BundleEnvironments::DENO,
      Environment::Workerd => BundleEnvironments::WORKERD,
    }
  }
}

impl BundleEnvironments {
  /// Environments whose bundles are served to browsers.
  pub const CLIENT: Self = Self::BROWSER
    .union(Self::WEB_WORKER)
    .union(Self::SERVICE_WORKER)
    .union(Self::WORKLET)
    .union(Self::REACT_CLIENT);

  /// Environments whose bundles run on a server. Electron is neither: its main process and
  /// renderers ship together in the app, and nothing is served publicly.
  pub const SERVER: Self = Self::NODE
    .union(Self::REACT_SERVER)
    .union(Self::BUN)
    .union(Self::DENO)
    .union(Self::WORKERD);

  pub fn has_client(&self) -> bool {
    self.intersects(Self::CLIENT)
  }

  pub fn has_server(&self) -> bool {
    self.intersects(Self::SERVER)
  }
}

/// The indices of the bundles containing each asset, stored in one list, as most assets are in only
/// one bundle.
#[derive(Debug)]
struct AssetBundles {
  /// Asset `a`'s bundles are `bundles[offsets[a]..offsets[a + 1]]`.
  offsets: Vec<u32>,
  bundles: Vec<u32>,
}

impl AssetBundles {
  fn new(bundles: &[Bundle], asset_count: usize) -> Self {
    let mut offsets = vec![0; asset_count + 1];
    for asset in bundles.iter().flat_map(|bundle| &bundle.assets) {
      offsets[asset.index() + 1] += 1;
    }
    for index in 0..asset_count {
      offsets[index + 1] += offsets[index];
    }
    // Where the next bundle of each asset goes.
    let mut next = offsets.clone();
    let mut indices = vec![0; offsets[asset_count] as usize];
    for (index, bundle) in bundles.iter().enumerate() {
      for asset in &bundle.assets {
        let next = &mut next[asset.index()];
        indices[*next as usize] = index as u32;
        *next += 1;
      }
    }
    AssetBundles {
      offsets,
      bundles: indices,
    }
  }

  fn get(&self, asset: AssetIndex) -> &[u32] {
    match self.offsets.get(asset.index()..asset.index() + 2) {
      Some(range) => &self.bundles[range[0] as usize..range[1] as usize],
      None => &[],
    }
  }
}

#[derive(Debug)]
pub struct BundleGraph<'a> {
  pub asset_graph: AssetGraph<'a>,
  pub bundles: Vec<Bundle>,
  dependency_resolutions: HashMap<DependencyId, BundleGraphDependencyResolution>,
  pub project_root: PathId,
  /// What kinds of bundles reference each bundle as a dependency target, by bundle id (see
  /// `is_page_hosted`), computed on first use once bundling is complete.
  referrers: OnceLock<HashMap<u64, Referrers>>,
  /// The bundles containing each asset (see `bundles_containing`), computed on first use.
  asset_bundles: OnceLock<AssetBundles>,
  /// Assets that evaluate asynchronously (see `is_async_asset`), computed on first use. `None`
  /// when no asset contains top-level await, which is almost always.
  async_assets: OnceLock<Option<FixedBitSet>>,
  /// The bundles each asset's dependencies resolve to, in dependency order (see
  /// `bundle_dependency_targets`), computed on first use. Indexed by asset index.
  asset_bundle_targets: OnceLock<Vec<Box<[u32]>>>,
  /// Bundle indices by bundle id, computed on first use.
  bundle_indices: OnceLock<HashMap<u64, u32>>,
  /// Each bundle's `context_closure`, computed on first use. Indexed by bundle index.
  context_closures: OnceLock<Vec<OnceLock<Box<[usize]>>>>,
  /// Each React server bundle's `client_bundles`, computed on first use. Indexed by bundle index.
  client_bundles: OnceLock<Vec<OnceLock<IndexSet<usize>>>>,
  bundle_environments: OnceLock<BundleEnvironments>,
  /// Assets that something outside the one bundle containing them may refer to by id (see
  /// `is_bundle_private`), computed on first use.
  externally_referenced: OnceLock<FixedBitSet>,
  /// The generated modules linked dependencies resolve to (see `linker`). Empty until linking,
  /// which happens after bundling and naming.
  links: LinkTable,
}

impl<'a> BundleGraph<'a> {
  pub fn new(
    asset_graph: AssetGraph<'a>,
    bundles: Vec<Bundle>,
    dependency_resolutions: HashMap<DependencyId, BundleGraphDependencyResolution>,
    project_root: PathId,
  ) -> Self {
    BundleGraph {
      asset_graph,
      bundles,
      dependency_resolutions,
      project_root,
      referrers: OnceLock::new(),
      asset_bundles: OnceLock::new(),
      async_assets: OnceLock::new(),
      asset_bundle_targets: OnceLock::new(),
      bundle_indices: OnceLock::new(),
      context_closures: OnceLock::new(),
      client_bundles: OnceLock::new(),
      bundle_environments: OnceLock::new(),
      externally_referenced: OnceLock::new(),
      links: LinkTable::default(),
    }
  }

  /// The generated modules linked dependencies resolve to.
  pub fn links(&self) -> &LinkTable {
    &self.links
  }

  /// Sets the link table, once linking is done.
  pub(crate) fn set_links(&mut self, links: LinkTable) {
    self.links = links;
    // Linked modules import assets by id, so which assets are bundle private may have changed, and
    // they load bundles of their own (see `context_closure`).
    self.externally_referenced = OnceLock::new();
    self.context_closures = OnceLock::new();
    // Importers of a linked module that requires async assets are async too.
    if self.has_async_assets() {
      self.async_assets = OnceLock::new();
    }
  }

  /// Whether nothing outside the one bundle that contains `asset` refers to it by id: no other
  /// bundle contains it or depends on it (directly, or through an import symbol resolved to it),
  /// no runtime runs it as an entry, no loader or internalized import requires it, and it doesn't
  /// evaluate asynchronously (the async module evaluator requires modules by id). Packagers may
  /// then refer to it by an index local to the bundle.
  pub fn is_bundle_private(&self, asset: AssetIndex) -> bool {
    !self
      .externally_referenced
      .get_or_init(|| self.compute_externally_referenced())
      .contains(asset.index())
  }

  fn compute_externally_referenced(&self) -> FixedBitSet {
    const NONE: u32 = u32::MAX;
    let len = self.asset_graph.assets.len();
    let mut referenced = FixedBitSet::with_capacity(len);
    // The bundle containing each asset, if exactly one does.
    let mut owners = vec![NONE; len];
    for (bundle_index, bundle) in self.bundles.iter().enumerate() {
      let bundle_index = bundle_index as u32;
      for asset in &bundle.assets {
        let owner = &mut owners[asset.index()];
        if *owner == NONE {
          *owner = bundle_index;
        } else if *owner != bundle_index {
          referenced.insert(asset.index());
        }
      }
      for entry in bundle.entry_assets.iter().chain(&bundle.main_entry_asset) {
        referenced.insert(entry.index());
      }
      // Modules that run before the bundle's entries refer to assets by id too.
      for module in self.links.for_bundle(bundle.id) {
        for asset in module.referenced_assets() {
          referenced.insert(asset.index());
        }
      }
    }

    for (bundle_index, bundle) in self.bundles.iter().enumerate() {
      let bundle_index = bundle_index as u32;
      let reference = |referenced: &mut FixedBitSet, target: AssetIndex| {
        if owners[target.index()] != bundle_index {
          referenced.insert(target.index());
        }
      };
      for &asset_index in &bundle.assets {
        let asset = self.asset_graph.asset(asset_index);
        for dependency_index in 0..asset.dependencies.len() {
          match self.dependency_resolution(asset_index, dependency_index) {
            BundleGraphDependencyResolution::Asset(target) => reference(&mut referenced, target),
            BundleGraphDependencyResolution::Bundle { asset_index, .. }
            | BundleGraphDependencyResolution::Internalized(asset_index) => {
              referenced.insert(asset_index.index())
            }
            _ => {}
          }
        }
        // Importers require the asset an imported symbol resolves to, skipping re-exports.
        for import in &asset.symbols.imports {
          if let Some(target) = import.resolved.asset_index() {
            reference(&mut referenced, target);
          }
        }
        // Generated modules import assets by id, from wherever the importer is.
        for (_, module) in self.links.for_asset(asset_index) {
          for asset in module.referenced_assets() {
            referenced.insert(asset.index());
          }
        }
      }
    }

    if let Some(async_assets) = self.async_assets() {
      referenced.union_with(async_assets);
    }
    referenced
  }

  /// The asset's id in packaged output (see `AssetIds`).
  pub fn asset_id(&self, asset: AssetIndex) -> &str {
    self.asset_graph.asset_ids.get(asset)
  }

  /// The media query gating every asset in a CSS bundle, if any. Any media
  /// entry common to all assets' accumulated style conditions soundly gates
  /// loading the whole bundle, because each asset also wraps its own rules in
  /// its full condition; the gate is a fetch-priority hint, never the source
  /// of correctness.
  pub fn common_style_media(&self, bundle: &Bundle) -> Option<String> {
    let mut common: Option<Vec<&str>> = None;
    for asset_index in &bundle.assets {
      let asset = self.asset_graph.asset(*asset_index);
      let media = match &asset.target.style_condition {
        Some(condition) if !condition.media.is_empty() => &condition.media,
        // An unconditional asset means nothing gates the whole bundle.
        _ => return None,
      };
      common = Some(match common {
        None => media.iter().map(|m| &**m).collect(),
        Some(prev) => prev
          .into_iter()
          .filter(|m| media.iter().any(|entry| &**entry == *m))
          .collect(),
      });
      if common.as_ref().is_some_and(|c| c.is_empty()) {
        return None;
      }
    }
    let common = common?;
    // Emit a single common entry as the gate. Joining entries with `and` is
    // not generally valid media-query syntax (a media type must come first,
    // and entries may themselves be comma-separated lists), and the attribute
    // gates application, not just fetch priority, so an invalid gate would
    // disable the stylesheet entirely. Any single common entry is a sound
    // gate on its own: every asset's condition already requires it.
    common.first().map(|gate| gate.to_string())
  }

  pub fn dependency_resolution(
    &self,
    asset_index: AssetIndex,
    dependency_index: usize,
  ) -> BundleGraphDependencyResolution {
    if let Some(res) = self.dependency_resolutions.get(&DependencyId {
      asset: asset_index,
      dependency: dependency_index,
    }) {
      return res.clone();
    }

    let dep = &self.asset_graph.asset(asset_index).dependencies[dependency_index];
    match &dep.resolution {
      DependencyResolution::None => BundleGraphDependencyResolution::None,
      DependencyResolution::Deferred(_) => BundleGraphDependencyResolution::Deferred,
      DependencyResolution::External => BundleGraphDependencyResolution::External,
      DependencyResolution::Excluded => BundleGraphDependencyResolution::Excluded,
      DependencyResolution::Generate(_) => BundleGraphDependencyResolution::Generated,
      DependencyResolution::Asset(asset_node_index) => {
        match self.asset_graph.asset_nodes[asset_node_index.index()].asset {
          Some(asset_index) => BundleGraphDependencyResolution::Asset(asset_index),
          None => BundleGraphDependencyResolution::Deferred,
        }
      }
    }
  }

  /// Iterates over `(referencing asset, resolved bundle index)` pairs for dependencies that
  /// resolve to a bundle (inline bundles and URL references).
  pub fn bundle_dependencies(&self) -> impl Iterator<Item = (AssetIndex, usize)> + '_ {
    self.dependency_resolutions.iter().filter_map(|(id, res)| {
      if let BundleGraphDependencyResolution::Bundle { bundle_index, .. } = res {
        Some((id.asset, *bundle_index as usize))
      } else {
        None
      }
    })
  }

  /// Bundles that dependencies of `bundle`'s assets resolve to (URL, lazy, isolated and inline
  /// references), in dependency order. May contain duplicates.
  pub fn bundle_dependency_targets<'b>(
    &'b self,
    bundle: &'b Bundle,
  ) -> impl Iterator<Item = usize> + 'b {
    // Only the bundler's resolutions point at bundles, so index them once rather than looking up
    // every dependency of every asset.
    let targets = self.asset_bundle_targets.get_or_init(|| {
      let mut targets: Vec<Vec<(usize, u32)>> = vec![Vec::new(); self.asset_graph.assets.len()];
      for (id, resolution) in &self.dependency_resolutions {
        if let BundleGraphDependencyResolution::Bundle { bundle_index, .. } = resolution {
          targets[id.asset.index()].push((id.dependency, *bundle_index));
        }
      }
      targets
        .into_iter()
        .map(|mut asset_targets| {
          asset_targets.sort_unstable();
          asset_targets
            .into_iter()
            .map(|(_, bundle)| bundle)
            .collect()
        })
        .collect()
    });
    bundle
      .assets
      .iter()
      .flat_map(move |asset_index| targets[asset_index.index()].iter())
      .map(|&bundle_index| bundle_index as usize)
  }

  /// The inline bundles that dependencies of `bundle`'s assets resolve to (see
  /// `bundle_dependency_targets`).
  pub fn inline_bundle_dependency_targets<'b>(
    &'b self,
    bundle: &'b Bundle,
  ) -> impl Iterator<Item = usize> + 'b {
    self
      .bundle_dependency_targets(bundle)
      .filter(|&index| self.bundles[index].bundle_behavior == BundleBehavior::Inline)
  }

  /// Bundles that code in `root`'s execution context may load or resolve by stable key (see
  /// `Bundle::is_context_root`): everything reachable through bundle references, Parcel's loader
  /// and the bundles generated modules load, without entering other contexts. Workers, URL imports and other roots are included,
  /// but not their contents. The runtime resolves these through a manifest.
  pub fn context_closure(&self, root: &Bundle) -> &[usize] {
    let indices = self.bundle_indices.get_or_init(|| {
      self
        .bundles
        .iter()
        .enumerate()
        .map(|(index, bundle)| (bundle.id, index as u32))
        .collect()
    });
    let closures = self
      .context_closures
      .get_or_init(|| (0..self.bundles.len()).map(|_| OnceLock::new()).collect());
    closures[indices[&root.id] as usize].get_or_init(|| self.compute_context_closure(root).into())
  }

  fn compute_context_closure(&self, root: &Bundle) -> Vec<usize> {
    let mut closure = Vec::new();
    let mut visited = vec![false; self.bundles.len()];
    // Each bundle to visit, and whether a generated module loads it into this context (see
    // `linked_bundles`), even if it's a root of its own.
    let mut stack: Vec<(usize, bool)> = self
      .bundle_dependency_targets(root)
      .chain(root.referenced_bundles.iter().copied())
      .map(|index| (index, false))
      .chain(self.linked_bundles(root).map(|index| (index, true)))
      .collect();
    while let Some((index, linked)) = stack.pop() {
      if std::mem::replace(&mut visited[index], true) || self.bundles[index].id == root.id {
        continue;
      }
      let bundle = &self.bundles[index];
      // Inline content runs in this context, but has no name of its own. Server rendering runs
      // client code in the same process as the server, sharing its runtime. A root a generated
      // module requires from runs here too, with everything it loads.
      let enters = bundle.bundle_behavior == BundleBehavior::Inline
        || (bundle.ty == AssetType::Js
          && (!bundle.is_context_root() || linked)
          && (bundle.target.environment == root.target.environment
            || (root.target.environment == Environment::ReactServer
              && bundle.target.environment == Environment::ReactClient)));
      if bundle.bundle_behavior != BundleBehavior::Inline {
        closure.push(index);
      }
      if enters {
        stack.extend(
          self
            .bundle_dependency_targets(bundle)
            .chain(bundle.referenced_bundles.iter().copied())
            .map(|index| (index, false)),
        );
        stack.extend(self.linked_bundles(bundle).map(|index| (index, true)));
      }
    }
    closure.sort_unstable();
    closure
  }

  /// The generated modules in `bundle`: those that run before its entries, and those its assets'
  /// dependencies are linked to.
  pub(crate) fn linked_modules<'b>(
    &'b self,
    bundle: &'b Bundle,
  ) -> impl Iterator<Item = &'b GeneratedModule> + 'b {
    let entries = self.links.for_bundle(bundle.id).iter();
    let dependencies = bundle.assets.iter().flat_map(|asset| {
      let modules = self.links.for_asset(*asset).iter();
      modules.map(|(_, module)| module)
    });
    entries.chain(dependencies).map(|module| &**module)
  }

  /// The bundles that generated modules in `bundle` load before they run (see
  /// `GeneratedModule::requires_bundles`).
  fn linked_bundles<'b>(&'b self, bundle: &'b Bundle) -> impl Iterator<Item = usize> + 'b {
    self
      .linked_modules(bundle)
      .flat_map(|module| module.requires_bundles.iter().copied())
  }

  /// Whether `root` is only ever loaded by HTML pages Parcel builds, which then provide its
  /// context's manifest and load its static closure. Entries may be loaded by anything.
  pub fn is_page_hosted(&self, root: &Bundle) -> bool {
    let referrers = self.referrers(root);
    !root.flags.contains(BundleFlags::ENTRY) && referrers == Referrers::HTML
  }

  /// Whether everything that loads `bundle` also loads the bundles it references
  /// (`referenced_bundles`, transitively): pages load the closure of each script and stylesheet,
  /// and Parcel's loaders load the closure of each bundle. Entries may be loaded by anything, and
  /// bundles reached by other dependencies (a CSS `@import`, a URL, inline content) are loaded
  /// without their references.
  pub fn is_loaded_with_references(&self, bundle: &Bundle) -> bool {
    !bundle.flags.contains(BundleFlags::ENTRY) && !self.referrers(bundle).contains(Referrers::OTHER)
  }

  fn referrers(&self, bundle: &Bundle) -> Referrers {
    let referrers = self.referrers.get_or_init(|| {
      let mut referrers: HashMap<u64, Referrers> = HashMap::new();
      for (index, referrer) in self.bundles.iter().enumerate() {
        for target in self.bundle_dependency_targets(referrer) {
          if target == index {
            continue;
          }
          let entry = referrers.entry(self.bundles[target].id).or_default();
          match referrer.ty {
            AssetType::Html | AssetType::Xhtml => *entry |= Referrers::HTML,
            AssetType::Svg | AssetType::Xml | AssetType::Rss | AssetType::Atom => {
              *entry |= Referrers::DOCUMENT
            }
            _ => *entry |= Referrers::OTHER,
          }
        }
      }
      referrers
    });
    referrers.get(&bundle.id).copied().unwrap_or_default()
  }

  /// Whether `asset` evaluates asynchronously: it contains top-level await, or statically imports
  /// an asset that does within its environment. Such assets are evaluated by the runtime's module
  /// evaluator rather than by `require`.
  pub fn is_async_asset(&self, asset: AssetIndex) -> bool {
    self
      .async_assets()
      .is_some_and(|assets| assets.contains(asset.index()))
  }

  /// Whether any asset evaluates asynchronously.
  pub fn has_async_assets(&self) -> bool {
    self.async_assets().is_some()
  }

  fn async_assets(&self) -> Option<&FixedBitSet> {
    self
      .async_assets
      .get_or_init(|| {
        let assets = &self.asset_graph.assets;
        let mut stack: Vec<usize> = assets
          .iter()
          .enumerate()
          .filter(|(_, asset)| asset.flags.contains(AssetFlags::HAS_TOP_LEVEL_AWAIT))
          .map(|(index, _)| index)
          .collect();
        if stack.is_empty() {
          return None;
        }

        // Importers of each asset through static imports that evaluate it. An import that crosses
        // environments (e.g. a client reference from the server) doesn't, and neither does one
        // resolved to another bundle's URL or content. React Server Components are the exception:
        // a server bundle group boundary's proxy module requires the original.
        let mut importers = vec![Vec::new(); assets.len()];
        for (index, asset) in assets.iter().enumerate() {
          for (dep_index, target) in self.asset_graph.resolved_dependencies_with_indices(asset) {
            let dep = &asset.dependencies[dep_index];
            if !dep.is_static_import()
              || assets[target.index()].target.environment != asset.target.environment
            {
              continue;
            }
            let evaluates = match self.dependency_resolution(AssetIndex(index as u32), dep_index) {
              BundleGraphDependencyResolution::Asset(_) => true,
              BundleGraphDependencyResolution::Bundle { .. } => matches!(
                asset.target.environment,
                Environment::ReactServer | Environment::ReactClient
              ),
              _ => false,
            };
            if evaluates {
              importers[target.index()].push(index);
            }
          }
          // Generated modules evaluate what they require, for the static imports they replace.
          for (dep_index, module) in self.links.for_asset(AssetIndex(index as u32)) {
            if asset.dependencies[*dep_index as usize].is_static_import() {
              for required in module.sync_required_assets() {
                importers[required.index()].push(index);
              }
            }
          }
        }

        let mut async_assets = FixedBitSet::with_capacity(assets.len());
        while let Some(index) = stack.pop() {
          if !async_assets.put(index) {
            stack.extend(&importers[index]);
          }
        }
        Some(async_assets)
      })
      .as_ref()
  }

  /// The assets with `tag` in the current bundles, once each in asset index order. The asset
  /// graph retains assets from earlier builds so they can be reused if imported again.
  pub fn assets_with_tag(&self, tag: AssetTag) -> impl Iterator<Item = AssetIndex> + '_ {
    self
      .asset_graph
      .assets
      .iter()
      .enumerate()
      .filter_map(move |(index, asset)| {
        let index = AssetIndex::from_index(index);
        (asset.tags.contains(&tag) && !self.bundles_containing(index).is_empty()).then_some(index)
      })
  }

  /// The index of `entry`'s bundle, if it was built. The bundle may not contain the entry's asset: if
  /// entries share code, theirs only run it from another bundle.
  pub fn entry_bundle(&self, entry: &Entry) -> Option<usize> {
    let asset = self.asset_graph.resolved_entry(entry)?;
    let is_built = |bundle: &Bundle| {
      bundle.flags.contains(BundleFlags::ENTRY) && bundle.main_entry_asset == Some(asset)
    };
    // A library may output the same file to several paths.
    (entry.dist_entry.is_some())
      .then(|| {
        (self.bundles.iter())
          .position(|bundle| is_built(bundle) && bundle.dist_path == entry.dist_entry)
      })
      .flatten()
      .or_else(|| self.bundles.iter().position(is_built))
  }

  /// The index of the first bundle containing `asset`, if any.
  pub fn first_bundle_containing(&self, asset: AssetIndex) -> Option<usize> {
    self
      .bundles_containing(asset)
      .first()
      .map(|&index| index as usize)
  }

  /// The indices of the bundles containing `asset`, in order.
  pub fn bundles_containing(&self, asset: AssetIndex) -> &[u32] {
    self
      .asset_bundles
      .get_or_init(|| AssetBundles::new(&self.bundles, self.asset_graph.assets.len()))
      .get(asset)
  }

  /// The transitive closure of `referenced_bundles`, starting with `bundle_index` itself, in
  /// pre-order. Siblings keep their reference order, which is cascade order for CSS.
  pub fn referenced_bundles(&self, bundle_index: usize) -> impl Iterator<Item = usize> + '_ {
    let mut stack = vec![bundle_index];
    let mut seen = HashSet::new();

    std::iter::from_fn(move || {
      while let Some(index) = stack.pop() {
        if seen.insert(index) {
          stack.extend(self.bundles[index].referenced_bundles.iter().rev().copied());
          return Some(index);
        }
      }

      None
    })
  }

  /// The React client bundles loaded along with a React server bundle, preferred first. Client
  /// references in it should use the copies of modules in these bundles.
  ///
  /// A shared server bundle may reference no client bundles of its own. Its references are the same
  /// for everything that loads it, so the client bundles most of those load come first.
  pub fn client_bundles(&self, bundle_index: usize) -> &IndexSet<usize> {
    self
      .client_bundles
      .get_or_init(|| (0..self.bundles.len()).map(|_| OnceLock::new()).collect())[bundle_index]
      .get_or_init(|| {
        let direct: IndexSet<usize> = self.referenced_client_bundles(bundle_index).collect();
        if !direct.is_empty() || self.bundles[bundle_index].main_entry_asset.is_some() {
          return direct;
        }
        let mut counts = IndexMap::<usize, usize>::new();
        for (index, bundle) in self.bundles.iter().enumerate() {
          if bundle.target.environment == Environment::ReactServer
            && bundle.referenced_bundles.contains(&bundle_index)
          {
            for client in self.referenced_client_bundles(index) {
              *counts.entry(client).or_default() += 1;
            }
          }
        }
        counts.sort_unstable_by_key(|&index, &count| (Reverse(count), self.bundles[index].id));
        counts.into_keys().collect()
      })
  }

  /// The React client JS bundles in the static closure of a bundle, including itself.
  pub fn referenced_client_bundles(&self, bundle_index: usize) -> impl Iterator<Item = usize> + '_ {
    self.referenced_bundles(bundle_index).filter(|&index| {
      let bundle = &self.bundles[index];
      bundle.ty == AssetType::Js
        && bundle.target.environment == Environment::ReactClient
        && bundle.bundle_behavior != BundleBehavior::Inline
    })
  }

  /// Bit flags summarizing the environments used in the bundle graph.
  pub fn environments(&self) -> BundleEnvironments {
    *self.bundle_environments.get_or_init(|| {
      self
        .bundles
        .iter()
        .fold(BundleEnvironments::empty(), |p, b| {
          p | b.target.environment.into()
        })
    })
  }
}
