use std::{
  borrow::Cow,
  collections::{HashMap, HashSet},
  sync::Arc,
};

use fixedbitset::FixedBitSet;
use indexmap::IndexMap;
use rayon::prelude::*;
use rustc_hash::FxHashSet;
use serde::Serialize;

use crate::{
  Asset, AssetFlags, AssetIds, AssetKey, AssetRequest, AssetRequestKey, AssetType, BuildMode,
  BundleBehavior, CodeFrame, Dependency, DependencyFlags, DependencyResolution, Diagnostic,
  DiagnosticList, DiagnosticSeverity, Entry, Environment, ImportType, InvalidationMap, LogLevel,
  ParcelOptions, PathId, Priority, SpecifierType, SymbolName, SymbolResolution,
  config::ParcelConfig,
  request::{RequestResult, TransformQueue},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct AssetNodeIndex(pub u32);

impl AssetNodeIndex {
  #[inline]
  pub fn index(&self) -> usize {
    self.0 as usize
  }

  #[inline]
  pub fn from_index(index: usize) -> AssetNodeIndex {
    AssetNodeIndex(index as u32)
  }
}

impl std::fmt::Display for AssetNodeIndex {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    self.0.fmt(f)
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct AssetIndex(pub u32);

impl AssetIndex {
  #[inline]
  pub fn index(&self) -> usize {
    self.0 as usize
  }

  #[inline]
  pub fn from_index(index: usize) -> AssetIndex {
    AssetIndex(index as u32)
  }
}

impl std::fmt::Display for AssetIndex {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    self.0.fmt(f)
  }
}

#[derive(Debug, Clone)]
pub struct AssetNode {
  pub request: Arc<AssetRequest>,
  pub pending_symbols: Vec<SymbolName>,
  pub requested: bool,
  pub asset: Option<AssetIndex>,
  /// Whether the build loads the asset: it is an entry, has side effects or is loaded
  /// asynchronously, or symbols are resolved through it. An asset transformed for an earlier
  /// build may no longer be, e.g. when the only exports that used it aren't requested anymore.
  pub loaded: bool,
}

impl AssetNode {
  fn deferred(
    request: Arc<AssetRequest>,
    pending_symbols: Vec<SymbolName>,
    requested: bool,
  ) -> Self {
    AssetNode {
      request,
      pending_symbols,
      requested,
      asset: None,
      loaded: false,
    }
  }

  fn needs_transform(&self) -> bool {
    self.asset.is_none() && self.requested
  }

  fn defer(&mut self) {
    if self.asset.take().is_some() {
      self.pending_symbols.clear();
      self.requested = true;
    }
  }

  fn replace_request(&mut self, request: Arc<AssetRequest>) -> bool {
    if self.request.content.eq(&*request.content)
      && self.request.side_effects == request.side_effects
    {
      return false;
    }

    self.request = request;
    self.defer();
    true
  }

  fn mark_requested(&mut self) -> bool {
    if self.asset.is_none() && !self.requested {
      self.requested = true;
      true
    } else {
      false
    }
  }

  fn resolve(&mut self, asset: AssetIndex) -> Vec<SymbolName> {
    self.asset = Some(asset);
    std::mem::take(&mut self.pending_symbols)
  }

  fn is_current_request(&self, request: &Arc<AssetRequest>) -> bool {
    Arc::ptr_eq(&self.request, request)
  }

  /// Constructs a synthetic resolved node for an existing asset.
  pub fn from_asset(asset_index: AssetIndex, asset: &Asset) -> Self {
    AssetNode {
      request: Arc::new(AssetRequest {
        loc: asset.loc.clone(),
        ty: asset.ty.clone(),
        pipeline: asset.pipeline.clone(),
        target: asset.target.clone(),
        content: asset.content.clone(),
        side_effects: asset.flags.contains(AssetFlags::SIDE_EFFECTS),
        unique_key: asset.unique_key.clone(),
        tags: asset.tags.clone(),
      }),
      pending_symbols: Vec::new(),
      requested: true,
      asset: Some(asset_index),
      loaded: true,
    }
  }
}

#[derive(Debug, Clone)]
pub struct AssetGraph<'a> {
  pub asset_nodes: Cow<'a, [AssetNode]>,
  pub assets: Cow<'a, [Asset]>,
  pub entries: Cow<'a, [Entry]>,
  /// Each asset's id in packaged output, kept by `AssetGraphBuilder` so that ids stay the same
  /// across incremental builds.
  pub asset_ids: Cow<'a, AssetIds>,
}

#[derive(Debug, Clone)]
pub struct AssetGraphBuildResult<'a> {
  pub asset_graph: AssetGraph<'a>,
  /// Assets transformed during this build, and those whose imported symbols resolve differently
  /// than in the previous build. Either changes the asset's packaged code.
  pub changed_assets: Vec<AssetIndex>,
  /// Assets not in `changed_assets` whose requested symbols changed, e.g. because another asset
  /// started importing one of their exports. Only packagers that remove unused symbols read them.
  pub changed_requests: Vec<AssetIndex>,
}

/// Stateful builder for the asset graph, enabling incremental rebuilds.
///
/// The builder owns the persistent asset graph state across builds. After calling
/// `invalidate()` with the set of changed file paths, the next call to `build()`
/// re-transforms only the affected assets and their transitive dependents.
pub struct AssetGraphBuilder {
  /// The asset graph nodes, monotonically growing across builds.
  asset_nodes: Vec<AssetNode>,
  assets: Vec<Asset>,
  /// The id of each asset in `assets` as of the last successful build. Never changed once
  /// assigned (see `AssetIds`).
  asset_ids: AssetIds,
  assets_by_key: HashMap<AssetKey, AssetIndex>,
  /// Deduplication map: stable request identity (everything but content) → slot index
  /// in `asset_nodes`.
  nodes_by_request: HashMap<AssetRequestKey, AssetNodeIndex>,
  /// Reverse invalidation map: which assets to re-transform when a file changes.
  invalidation_map: InvalidationMap,
  /// Entry points. `entry.asset` is set after the first build.
  entries: Vec<Entry>,
  options: Arc<ParcelOptions>,
  queue: TransformQueue,
  /// The symbols requested from each asset at the end of the last successful build.
  requests: RequestSnapshot,
}

impl AssetGraphBuilder {
  /// The entries, resolved with their targets.
  pub fn entries(&self) -> &[Entry] {
    &self.entries
  }

  pub fn new(entries: Vec<Entry>, config: Arc<ParcelConfig>, options: Arc<ParcelOptions>) -> Self {
    AssetGraphBuilder {
      asset_nodes: Vec::new(),
      assets: Vec::new(),
      asset_ids: AssetIds::default(),
      assets_by_key: HashMap::new(),
      nodes_by_request: HashMap::new(),
      invalidation_map: InvalidationMap::default(),
      entries,
      queue: TransformQueue::new(config, options.clone()),
      options,
      requests: RequestSnapshot::default(),
    }
  }

  /// Marks assets as needing re-transformation based on changed/created file URLs.
  /// `changed` are modified or deleted files; `created` are newly created files.
  /// Call before `build()` to trigger an incremental rebuild.
  pub fn invalidate(
    &mut self,
    changed: &[PathId],
    created: &[PathId],
    deleted: &[PathId],
  ) -> FxHashSet<AssetNodeIndex> {
    let affected = self.invalidation_map.invalidate(changed, created, deleted);

    for node_index in &affected {
      self.reset_asset(*node_index);
    }

    affected
  }

  fn reset_asset(&mut self, node_index: AssetNodeIndex) {
    self.asset_nodes[node_index.index()].defer();
  }

  /// Builds (or incrementally rebuilds) the asset graph.
  ///
  /// On the first call, performs a full build starting from entries.
  /// On subsequent calls after `invalidate()`, re-transforms only the affected assets.
  ///
  /// Returns a borrowed `AssetGraph` view suitable for bundling.
  pub fn build(&mut self) -> Result<AssetGraph<'_>, DiagnosticList> {
    Ok(self.build_with_changes()?.asset_graph)
  }

  /// Builds the asset graph and reports every asset transformed during this build.
  pub fn build_with_changes(&mut self) -> Result<AssetGraphBuildResult<'_>, DiagnosticList> {
    let mut queue = &mut self.queue;
    let mut changed_assets = Vec::new();
    let mut errors: Vec<(AssetNodeIndex, DiagnosticList)> = Vec::new();

    // Ensure every entry has an asset node. Existing entries retain their node across builds.
    for entry in &mut self.entries {
      if entry.asset.is_none() {
        let req = Arc::new(entry.request(&self.options.input_fs)?);

        let node_index = AssetNodeIndex::from_index(self.asset_nodes.len());
        self.asset_nodes.push(AssetNode::deferred(
          req.clone(),
          if entry.target.exports_entry() {
            vec![SymbolName::Namespace]
          } else {
            Vec::new()
          },
          true,
        ));
        entry.asset = Some(node_index);
        self.nodes_by_request.insert(req.stable_key(), node_index);
      }
    }

    // Queue all requested nodes that have not been transformed yet, including new entries and
    // nodes deferred by invalidation.
    for (node_offset, node) in self.asset_nodes.iter().enumerate() {
      if node.needs_transform() {
        queue.transform(
          AssetNodeIndex::from_index(node_offset),
          node.request.clone(),
        );
      }
    }

    let mut reachable;
    let mut missing_symbols = Vec::new();
    // Importers whose symbols resolve to a different asset or name than in the previous build.
    // When the graph is derived more than once, a difference in any derivation is recorded,
    // which may over-report but never misses a change from the previous build.
    let mut resolutions_changed = FixedBitSet::new();
    loop {
      while let Some(request_result) = queue.receive() {
        match request_result {
          RequestResult::Transform(transform_result) => {
            // Discard results that were superseded while in flight: if the node's request
            // was replaced with new content after this transform was queued, a newer
            // transform for the same node is pending and this result is stale.
            if !self.asset_nodes[transform_result.index.index()]
              .is_current_request(&transform_result.req)
            {
              continue;
            }

            // Always record invalidations, even when the transform errored.
            self
              .invalidation_map
              .add(transform_result.index, transform_result.invalidations);

            // Errors are collected rather than returned eagerly: a failed transform only fails
            // the build if the node is still referenced once the graph has settled. This keeps
            // the queue drained and lets e.g. a file deleted together with its last importer's
            // edit rebuild cleanly.
            let asset = match transform_result.result {
              Ok(asset) => asset,
              Err(err) => {
                errors.push((transform_result.index, err));
                continue;
              }
            };

            let key = asset.key();
            let asset_index = if let Some(&asset_index) = self.assets_by_key.get(&key) {
              // The asset's id hashes the fields of its key, so it doesn't change.
              debug_assert_eq!(
                asset.id_u64(&self.options.project_root),
                self.assets[asset_index.index()].id_u64(&self.options.project_root)
              );
              self.assets[asset_index.index()] = asset;
              asset_index
            } else {
              let asset_index = AssetIndex::from_index(self.assets.len());
              self.assets.push(asset);
              self.assets_by_key.insert(key, asset_index);
              asset_index
            };

            changed_assets.push(asset_index);

            let asset = &mut self.assets[asset_index.index()];
            for dep in &mut asset.dependencies {
              let priority = dep.priority;
              // The resolved side effects of the asset, or the dependency's own (e.g. set by a plugin).
              let side_effects = dep.flags.contains(DependencyFlags::SIDE_EFFECTS);
              if let DependencyResolution::Deferred(req) = &dep.resolution {
                let req = req.clone();
                if let Some(&node_index) = self.nodes_by_request.get(&req.stable_key()) {
                  dep.resolution = DependencyResolution::Asset(node_index);

                  // Same logical asset. If the content changed (e.g. an inline/macro asset
                  // whose parent emitted a new snapshot) or its side effects did (e.g. the
                  // package.json `sideEffects` field changed, or this imports an entry, whose
                  // request has none resolved), re-transform the node with the new request; any
                  // in-flight transform of the old request is discarded when its result arrives.
                  // TODO: evaluate if we can avoid having multiple in-flight requests for the same asset in the first place.
                  let node = &mut self.asset_nodes[node_index.index()];
                  if node.replace_request(req.clone()) {
                    // An error from transforming the old request is stale, e.g. a glob asset
                    // whose old content still imported a now-deleted file.
                    errors.retain(|(index, _)| *index != node_index);
                    if node.needs_transform() {
                      queue.transform(node_index, req.clone());
                    }
                  }

                  // Side-effectful and lazy/parallel deps must be transformed: matching the
                  // requested-ness a brand-new node would get below. (An existing node can be
                  // unrequested e.g. after its transform failed while unreachable.)
                  if priority != Priority::Sync || side_effects {
                    let node = &mut self.asset_nodes[node_index.index()];
                    if node.mark_requested() {
                      queue.transform(node_index, node.request.clone());
                    }
                  }
                } else {
                  // Allocate a new asset slot.
                  let node_index = AssetNodeIndex::from_index(self.asset_nodes.len());
                  dep.resolution = DependencyResolution::Asset(node_index);
                  self.nodes_by_request.insert(req.stable_key(), node_index);

                  // If the dependency has side effects or is loaded via dynamic import, always transform it.
                  let requested = side_effects || priority != Priority::Sync;
                  self
                    .asset_nodes
                    .push(AssetNode::deferred(req.clone(), Vec::new(), requested));

                  if requested {
                    queue.transform(node_index, req);
                  }
                }
              }
            }

            let import_len = asset.symbols.imports.len();
            let node = &mut self.asset_nodes[transform_result.index.index()];
            let pending_symbols = node.resolve(asset_index);

            // Propagate the requested symbols for this asset to un-defer dependencies.
            for name in pending_symbols {
              request_symbol(
                &mut self.asset_nodes,
                &mut self.assets,
                transform_result.index,
                name,
                None,
                None,
                &mut HashSet::new(),
                &mut queue,
              );
            }

            // Propagate this asset's imported symbols. Those only unrequested exports use are
            // requested if the exports are (see `mark_export_requested`).
            for import_index in 0..import_len {
              let asset_index = self.asset_nodes[transform_result.index.index()]
                .asset
                .unwrap();
              let asset = &self.assets[asset_index.index()];
              let symbol = &asset.symbols.imports[import_index];
              if !asset.symbols.is_import_needed(symbol) {
                continue;
              }
              let dep = &asset.dependencies[symbol.dep_index as usize];
              if let DependencyResolution::Asset(resolved_node_index) = dep.resolution {
                let name = symbol.symbol.clone();
                let members = symbol.members.clone();
                let environment = asset.target.environment;
                request_symbol(
                  &mut self.asset_nodes,
                  &mut self.assets,
                  resolved_node_index,
                  name,
                  Some(environment),
                  members.as_deref(),
                  &mut HashSet::new(),
                  &mut queue,
                );
              }
            }
          }
        }
      }

      reachable = reachable_nodes(&self.asset_nodes, &self.assets, &self.entries);

      // Recompute symbol request state from scratch. Requests recorded during previous builds
      // may no longer exist — a symbol dropped from an unchanged module's import list, or an
      // importer that became unreachable — and stale `requested` flags would keep dead exports
      // alive. Resetting and re-deriving from the entries and every reachable asset's imports
      // makes the request state identical to what a fresh build would compute.
      //
      // This must happen AFTER the transform queue has drained, not at the start of the build,
      // so that the final flags are a pure function of the settled asset graph. During the
      // drain, `request_symbol` calls propagate from each transform result as it arrives; their
      // flag marks can be stale by the end of the build, because a result that was current when
      // processed may later be superseded within the same build (`replace_request` — e.g. an
      // inline or macro asset whose own invalidation queued it with last build's content before
      // its re-transformed parent supplied the new content). Whether the superseded result's
      // propagation ran at all depends on worker scheduling, so marks made during the drain are
      // nondeterministic; resetting here wipes them and re-derives deterministically. The drain-
      // time propagation still matters for its other side effect: queueing deferred transforms
      // while the queue is live. If we ever guarantee a node cannot be transformed twice in one
      // build (see the TODO on `replace_request` above), the reset could move to the start of
      // the build and the library entry re-request could merge into the entry loop.
      for asset in self.assets.iter_mut() {
        asset.symbols.reset_requested();
      }
      for node in self.asset_nodes.iter_mut() {
        node.loaded = false;
      }
      for entry in &self.entries {
        if let Some(node_index) = entry.asset {
          let node = &mut self.asset_nodes[node_index.index()];
          node.loaded = true;
          // Code outside the build uses the exports of entries.
          if let Some(asset_index) = node.asset {
            self.assets[asset_index.index()].symbols.exports_object_used = true;
          }
        }
      }

      // Entries whose bundles export their exports, e.g. libraries and servers, request their
      // entire namespace (originally requested via the entry node's pending symbols on the first
      // build): code outside the build uses them, and what they use, even through re-exports.
      for entry_index in 0..self.entries.len() {
        let entry = &self.entries[entry_index];
        if !entry.target.exports_entry() {
          continue;
        }
        let Some(node_index) = entry.asset else {
          continue;
        };
        request_symbol(
          &mut self.asset_nodes,
          &mut self.assets,
          node_index,
          SymbolName::Namespace,
          None,
          None,
          &mut HashSet::new(),
          &mut queue,
        );
      }

      // Finalize symbol resolutions for each imported symbol of the assets the build loads.
      // Because the request state was reset above, resolving here also re-marks the requested
      // flags for every import, and finds the names that the assets they're imported from don't
      // export. Assets are loaded as entries, through dependencies with side effects or that load
      // asynchronously, and by resolving symbols through them, so this repeats until no more are.
      // Assets transformed for an earlier build but not loaded by this one are skipped, since
      // their imports would request symbols a fresh build doesn't.
      missing_symbols.clear();
      // Imports only unrequested exports use. Requesting other imports may request those
      // exports, so they are checked again until nothing changes.
      let mut unneeded = Vec::new();
      let mut processed = FixedBitSet::with_capacity(self.asset_nodes.len());
      loop {
        let mut changed = false;
        for node_offset in 0..self.asset_nodes.len() {
          if !self.asset_nodes[node_offset].loaded || processed.put(node_offset) {
            continue;
          }
          changed = true;
          let Some(asset_index) = self.asset_nodes[node_offset].asset else {
            continue;
          };

          let asset = &self.assets[asset_index.index()];
          // CommonJS may use the whole exports object of what it requires.
          let is_esm = asset.flags.contains(AssetFlags::IS_ESM);
          for dep_index in 0..asset.dependencies.len() {
            let dep = &self.assets[asset_index.index()].dependencies[dep_index];
            let DependencyResolution::Asset(target) = dep.resolution else {
              continue;
            };
            if dep.flags.contains(DependencyFlags::SIDE_EFFECTS) || dep.priority != Priority::Sync {
              self.asset_nodes[target.index()].loaded = true;
            }
            if !is_esm || dep.specifier_type != SpecifierType::Esm {
              if let Some(asset) = self.asset_nodes[target.index()].asset {
                self.assets[asset.index()].symbols.exports_object_used = true;
              }
            }
          }

          for import_index in 0..self.assets[asset_index.index()].symbols.imports.len() {
            let symbols = &self.assets[asset_index.index()].symbols;
            if symbols.is_import_needed(&symbols.imports[import_index]) {
              finalize_import(
                &mut self.asset_nodes,
                &mut self.assets,
                queue,
                &mut missing_symbols,
                &mut resolutions_changed,
                asset_index,
                import_index,
              );
            } else {
              unneeded.push((asset_index, import_index));
            }
          }
        }

        unneeded.retain(|&(asset_index, import_index)| {
          let symbols = &self.assets[asset_index.index()].symbols;
          if !symbols.is_import_needed(&symbols.imports[import_index]) {
            return true;
          }
          changed = true;
          finalize_import(
            &mut self.asset_nodes,
            &mut self.assets,
            queue,
            &mut missing_symbols,
            &mut resolutions_changed,
            asset_index,
            import_index,
          );
          false
        });

        if !changed {
          break;
        }
      }
      for (asset_index, import_index) in unneeded {
        finalize_unneeded_import(
          &self.asset_nodes,
          &mut self.assets,
          &mut missing_symbols,
          &mut resolutions_changed,
          asset_index,
          import_index,
        );
      }

      // Re-deriving requests can queue transforms for assets that were never needed before
      // (e.g. a re-transformed module gained an `export *` of a side-effect-free module).
      // Process them and derive again until the graph is stable.
      if !queue.has_pending() {
        break;
      }
    }

    if !errors.is_empty() {
      // Report errors only for nodes still reachable from an entry. A node whose file was
      // deleted after everything stopped referencing it is no longer part of the build; it is
      // left untransformed and unrequested so it is only re-queued if referenced again.
      let mut reachable_errors = DiagnosticList(Vec::new());
      for (node_index, err) in errors {
        // TODO: if we didn't transform unreachable nodes in the first place this wouldn't happen
        if reachable.contains(&node_index) {
          reachable_errors.0.extend(err.0);
        } else {
          self.asset_nodes[node_index.index()].requested = false;
        }
      }
      if !reachable_errors.0.is_empty() {
        return Err(reachable_errors);
      }
    }

    self.warn_missing_symbols(missing_symbols);

    let mut changed = FixedBitSet::with_capacity(self.assets.len());
    changed.extend(changed_assets.iter().map(|asset| asset.index()));
    for index in resolutions_changed.ones() {
      if !changed.put(index) {
        changed_assets.push(AssetIndex::from_index(index));
      }
    }
    let changed_requests = self.requests.update(&self.assets, &changed);

    // Only assets added since the last build need ids: replaced assets keep theirs.
    // Production builds re-compute everything (incremental builds don't really happen there yet).
    let project_root = &self.options.project_root;
    let start = if self.options.mode == BuildMode::Production {
      0
    } else {
      self.asset_ids.len()
    };
    let hashes = self.assets[start..]
      .par_iter()
      .map(|asset| asset.id_u64(project_root))
      .collect();
    if self.options.mode == BuildMode::Production {
      self.asset_ids.assign_short(hashes);
    } else {
      self.asset_ids.extend(hashes);
    }

    Ok(AssetGraphBuildResult {
      asset_graph: AssetGraph {
        asset_nodes: Cow::Borrowed(&self.asset_nodes),
        assets: Cow::Borrowed(&self.assets),
        entries: Cow::Borrowed(&self.entries),
        asset_ids: Cow::Borrowed(&self.asset_ids),
      },
      changed_assets,
      changed_requests,
    })
  }

  /// Builds the asset graph and returns owned graph storage.
  ///
  /// This is useful for one-shot builds where the builder will be dropped immediately after
  /// building, so its retained assets and entries can be moved instead of cloned.
  pub fn build_owned(self) -> Result<AssetGraph<'static>, DiagnosticList> {
    Ok(self.build_owned_with_changes()?.asset_graph)
  }

  /// Builds the asset graph, reports transformed assets, and returns owned graph storage.
  pub fn build_owned_with_changes(
    mut self,
  ) -> Result<AssetGraphBuildResult<'static>, DiagnosticList> {
    let result = self.build_with_changes()?;
    let (changed_assets, changed_requests) = (result.changed_assets, result.changed_requests);
    Ok(AssetGraphBuildResult {
      asset_graph: AssetGraph {
        asset_nodes: Cow::Owned(self.asset_nodes),
        assets: Cow::Owned(self.assets),
        entries: Cow::Owned(self.entries),
        asset_ids: Cow::Owned(self.asset_ids),
      },
      changed_assets,
      changed_requests,
    })
  }
}

/// Which symbols were requested from each asset, as of the end of a build.
///
/// Request state is recomputed from scratch every build, and propagation while transforms drain
/// marks it before that, so a build can't tell which requests changed from its own state. This
/// keeps a copy to compare against instead.
#[derive(Default)]
struct RequestSnapshot {
  /// Each asset's `used_namespace` flag, then the requested flags of its exports, indirect
  /// exports and star re-exports.
  requested: FixedBitSet,
  /// The start of each asset's flags in `requested`, followed by the end of the last asset's.
  offsets: Vec<usize>,
}

impl RequestSnapshot {
  /// Records the request state of `assets`, returning those not in `changed` whose requests
  /// differ from the previous snapshot.
  fn update(&mut self, assets: &[Asset], changed: &FixedBitSet) -> Vec<AssetIndex> {
    let mut capacity = 0;
    for asset in assets.iter() {
      let symbols = &asset.symbols;
      capacity += 1 + symbols.exports.len() + symbols.indirect.len() + symbols.star.len();
    }
    let mut requested = FixedBitSet::with_capacity(capacity);
    let mut len = 0;
    let mut offsets = Vec::with_capacity(assets.len() + 1);
    let mut changed_requests = Vec::new();
    for (index, asset) in assets.iter().enumerate() {
      let symbols = &asset.symbols;
      let start = len;
      offsets.push(start);
      let flags = std::iter::once(symbols.used_namespace)
        .chain(symbols.exports.iter().map(|export| export.requested))
        .chain(symbols.indirect.iter().map(|export| export.requested))
        .chain(symbols.star.iter().map(|export| export.requested));
      for (offset, flag) in flags.enumerate() {
        requested.set(start + offset, flag);
        len += 1;
      }

      if changed.contains(index) {
        continue;
      }
      let len = len - start;
      let differs = match (self.offsets.get(index), self.offsets.get(index + 1)) {
        (Some(&prev_start), Some(&prev_end)) if prev_end - prev_start == len => {
          !ranges_equal(&requested, start, &self.requested, prev_start, len)
        }
        _ => true,
      };
      if differs {
        changed_requests.push(AssetIndex::from_index(index));
      }
    }
    offsets.push(requested.len());
    self.requested = requested;
    self.offsets = offsets;
    changed_requests
  }
}

/// Compares two equal-length ranges between two FixedBitSets at different offsets.
#[inline]
fn ranges_equal(
  a: &FixedBitSet,
  a_start: usize,
  b: &FixedBitSet,
  b_start: usize,
  len: usize,
) -> bool {
  const BITS: usize = usize::BITS as usize;
  let a_blocks = a.as_slice();
  let b_blocks = b.as_slice();

  // Extract up to one machine word starting at an arbitrary bit.
  #[inline]
  fn extract(blocks: &[usize], start: usize) -> usize {
    let i = start / BITS;
    let offset = start % BITS;
    let mut word = blocks[i] >> offset;
    if offset != 0 {
      let next = blocks.get(i + 1).copied().unwrap_or(0);
      word |= next << (BITS - offset);
    }
    word
  }

  let mut offset = 0;
  while offset < len {
    let count = (len - offset).min(BITS);
    let mask = usize::MAX >> (BITS - count);
    let x = extract(a_blocks, a_start + offset);
    let y = extract(b_blocks, b_start + offset);
    if (x ^ y) & mask != 0 {
      return false;
    }

    offset += count;
  }

  true
}

/// The set of asset nodes reachable from the entries through resolved dependencies.
/// Resolves a needed import, requesting what it resolves to, and records its resolution.
fn finalize_import(
  asset_nodes: &mut [AssetNode],
  assets: &mut [Asset],
  queue: &mut TransformQueue,
  missing_symbols: &mut Vec<MissingSymbol>,
  resolutions_changed: &mut FixedBitSet,
  asset_index: AssetIndex,
  import_index: usize,
) {
  let asset = &assets[asset_index.index()];
  let symbol = &asset.symbols.imports[import_index];
  let dep_index = symbol.dep_index;
  let dep = &asset.dependencies[dep_index as usize];
  let DependencyResolution::Asset(resolved_node_index) = dep.resolution else {
    return;
  };
  let name = symbol.symbol.clone();
  let members = symbol.members.clone();
  let environment = asset.target.environment;
  let priority = dep.priority;
  // Code the importer doesn't load (e.g. browser code imported from a server with
  // `with {env: 'browser'}`, see `Dependency::is_loaded_by`) is never imported there. What the
  // importer gets is up to a linker, so its names aren't resolved against the target's exports:
  // the whole target is requested, so that it's built, and the importer reads names from what the
  // dependency resolves to at runtime.
  let resolved = asset_nodes[resolved_node_index.index()].asset;
  let crosses_runtime = !dep.is_loaded_by(
    environment,
    resolved.map(|index| &*assets[index.index()].target),
  );
  let requested = resolve_symbol(
    &mut RequestSymbols {
      asset_nodes,
      assets,
      queue,
      missing: Some(missing_symbols),
    },
    resolved_node_index,
    if crosses_runtime {
      SymbolName::Namespace
    } else {
      name.clone()
    },
    Some(environment),
    Some((asset_index, dep_index)),
    // Only synchronous imports read symbols from where they resolve; other imports read them from
    // the namespace of the module they load.
    priority != Priority::Sync,
    members.as_deref(),
    &mut HashSet::new(),
  );
  // Lazy imports resolve at runtime, but the request above still marks the
  // target's symbols as used so its dependencies are packaged.
  let resolution = if crosses_runtime {
    match asset_nodes[resolved_node_index.index()].asset {
      Some(target_index) => SymbolResolution::Runtime {
        asset_index: target_index,
        name,
      },
      None => requested,
    }
  } else if priority == Priority::Lazy
    && let Some(target_index) = asset_nodes[resolved_node_index.index()].asset
  {
    // The target's exports object must provide the name, including through
    // `export *` re-exports of side-effect-free modules.
    request_runtime_star_exports(
      asset_nodes,
      assets,
      resolved_node_index,
      &name,
      &mut HashSet::new(),
    );
    SymbolResolution::Runtime {
      asset_index: target_index,
      name,
    }
  } else {
    requested
  };

  // Importers converted from ESM read only the exports they import, but other importers, and
  // those given the namespace object, may read the exports object itself, as may an importer in
  // another environment, which is packaged differently.
  let asset = &assets[asset_index.index()];
  let symbol = &asset.symbols.imports[import_index];
  if let Some(target) = resolution.asset_index()
    && (!asset.flags.contains(AssetFlags::IS_ESM)
      || symbol.symbol == SymbolName::Namespace
      || symbol.symbol.as_str() == "__esModule"
      || matches!(resolution, SymbolResolution::Namespace { .. })
      || assets[target.index()].target.environment != asset.target.environment)
  {
    assets[target.index()].symbols.exports_object_used = true;
  }

  set_import_resolution(
    assets,
    resolutions_changed,
    asset_index,
    import_index,
    resolution,
  );
}

/// Records the resolution of an import that isn't needed, which is none, so that it isn't
/// packaged. Its name is still checked, so a misspelled import in unused code is reported.
fn finalize_unneeded_import(
  asset_nodes: &[AssetNode],
  assets: &mut [Asset],
  missing_symbols: &mut Vec<MissingSymbol>,
  resolutions_changed: &mut FixedBitSet,
  asset_index: AssetIndex,
  import_index: usize,
) {
  let asset = &assets[asset_index.index()];
  let symbol = &asset.symbols.imports[import_index];
  let dep_index = symbol.dep_index;
  let dep = &asset.dependencies[dep_index as usize];
  // Names imported from code the importer doesn't load aren't checked (see `finalize_import`).
  if let DependencyResolution::Asset(resolved_node_index) = dep.resolution
    && dep.is_loaded_by(
      asset.target.environment,
      asset_nodes[resolved_node_index.index()]
        .asset
        .map(|index| &*assets[index.index()].target),
    )
  {
    let name = symbol.symbol.clone();
    let environment = asset.target.environment;
    resolve_symbol(
      &mut ResolveSymbols {
        asset_nodes,
        assets,
        missing: Some(missing_symbols),
      },
      resolved_node_index,
      name,
      Some(environment),
      Some((asset_index, dep_index)),
      false,
      None,
      &mut HashSet::new(),
    );
  }

  set_import_resolution(
    assets,
    resolutions_changed,
    asset_index,
    import_index,
    SymbolResolution::None,
  );
}

fn set_import_resolution(
  assets: &mut [Asset],
  resolutions_changed: &mut FixedBitSet,
  asset_index: AssetIndex,
  import_index: usize,
  resolution: SymbolResolution,
) {
  let symbol = &mut assets[asset_index.index()].symbols.imports[import_index];
  if symbol.resolved.target() != resolution.target() {
    resolutions_changed.grow_and_insert(asset_index.index());
  }
  symbol.resolved = resolution;
}

fn reachable_nodes(
  asset_nodes: &[AssetNode],
  assets: &[Asset],
  entries: &[Entry],
) -> HashSet<AssetNodeIndex> {
  let mut visited = HashSet::new();
  let mut stack: Vec<AssetNodeIndex> = entries.iter().filter_map(|e| e.asset).collect();
  while let Some(node_index) = stack.pop() {
    if !visited.insert(node_index) {
      continue;
    }
    if let Some(asset_index) = asset_nodes[node_index.index()].asset {
      for dep in &assets[asset_index.index()].dependencies {
        if let DependencyResolution::Asset(target) = dep.resolution {
          stack.push(target);
        }
      }
    }
  }
  visited
}

impl AssetGraphBuilder {
  /// Warns about names imported from assets that don't export them, e.g. a misspelled icon in
  /// `<use href="sprite.svg#hom">` or a misspelled import in JS.
  fn warn_missing_symbols(&self, missing: Vec<MissingSymbol>) {
    for MissingSymbol {
      importer: (asset_index, dep_index),
      name,
    } in missing
    {
      let dep = &self.assets[asset_index.index()].dependencies[dep_index as usize];
      let DependencyResolution::Asset(node_index) = dep.resolution else {
        continue;
      };
      let Some(resolved) = self.asset_nodes[node_index.index()].asset else {
        continue;
      };
      let resolved = &self.assets[resolved.index()];
      if provided_by_interop(resolved, dep, &name) {
        continue;
      }
      let url = &resolved.loc.url;
      let file = url.to_file_path().map_or_else(
        |_| url.to_string(),
        |path| {
          path
            .relative(&self.options.project_root)
            .to_string_lossy()
            .into_owned()
        },
      );
      self.options.log_diagnostic(
        LogLevel::Warn,
        Diagnostic {
          message: format!("{file} does not export '{}'.", name.as_str()),
          origin: Some("@parcel/core".into()),
          severity: DiagnosticSeverity::Warning,
          code_frames: dep
            .loc
            .iter()
            .map(|loc| CodeFrame::from_loc(loc, None))
            .collect(),
          documentation_url: None,
          hints: Vec::new(),
        },
      );
    }
  }
}

/// Whether JS module interop provides a name that `asset` doesn't export to an importer
/// requesting it through `dep`.
fn provided_by_interop(asset: &Asset, dep: &Dependency, name: &SymbolName) -> bool {
  match name {
    // An ES module imported as a URL or its content resolves to that rather than its exports,
    // e.g. `import url from 'url:./worker.js'` or `import text from './a.js' with {type: 'text'}`.
    SymbolName::Default => {
      dep.import_type != ImportType::JavaScript || asset.bundle_behavior != BundleBehavior::None
    }
    // Defined on ES modules for CommonJS importers.
    SymbolName::Name(name) if name == "__esModule" => true,
    // A JS module without any exports is used through CommonJS for its side effects, or is the
    // empty module that modules aliased to `false` resolve to, which provides nothing on purpose.
    _ => {
      asset.ty == AssetType::Js
        && !asset
          .flags
          .intersects(AssetFlags::IS_ESM | AssetFlags::HAS_CJS_EXPORTS)
    }
  }
}

/// Abstracts the side effects of symbol resolution so a single ResolveExport traversal
/// can drive both the mutating build-time pass (which marks symbols as requested and
/// queues deferred assets for transformation) and read-only resolution on a completed
/// graph.
trait SymbolGraph {
  fn asset_node(&self, node_index: AssetNodeIndex) -> &AssetNode;

  fn asset(&self, asset_index: AssetIndex) -> &Asset;

  /// Whether a re-export gets its exports from a linker because the target runs elsewhere.
  fn crosses_runtime(&self, importer: &Asset, dep: &Dependency, target: AssetNodeIndex) -> bool {
    let resolved = self
      .asset_node(target)
      .asset
      .map(|index| &*self.asset(index).target);
    dep.crosses_environments(importer.target.environment, resolved)
  }

  /// Called when resolution reaches an asset that has not been transformed yet.
  fn resolve_deferred(&mut self, node_index: AssetNodeIndex, name: SymbolName) -> SymbolResolution;

  /// Called for each asset node resolution passes through.
  fn visit_node(&mut self, _node_index: AssetNodeIndex) {}
  fn mark_export_requested(&mut self, _node_index: AssetNodeIndex, _export_index: usize) {}
  fn mark_indirect_requested(&mut self, _node_index: AssetNodeIndex, _indirect_index: usize) {}
  fn mark_star_requested(&mut self, _node_index: AssetNodeIndex, _star_index: usize) {}
  fn request_all(&mut self, _node_index: AssetNodeIndex) {}
  /// Called instead of `request_all` when the importer of a namespace only reads these members.
  fn request_members(&mut self, _node_index: AssetNodeIndex, _members: &[SymbolName]) {}
  /// Called when an importer requests a name through a dependency whose asset's exports are all
  /// known, but none of them provide it.
  fn missing_symbol(&mut self, _importer: Importer, _name: &SymbolName) {}
}

/// An asset and the index of a dependency it requests symbols through.
type Importer = (AssetIndex, u32);

/// A name an importer requests that its dependency's asset doesn't export.
struct MissingSymbol {
  importer: Importer,
  name: SymbolName,
}

/// Build-time resolution over a graph that is still being constructed.
struct RequestSymbols<'a> {
  asset_nodes: &'a mut [AssetNode],
  assets: &'a mut [Asset],
  queue: &'a mut TransformQueue,
  missing: Option<&'a mut Vec<MissingSymbol>>,
}

impl SymbolGraph for RequestSymbols<'_> {
  fn asset_node(&self, node_index: AssetNodeIndex) -> &AssetNode {
    &self.asset_nodes[node_index.index()]
  }

  fn asset(&self, asset_index: AssetIndex) -> &Asset {
    &self.assets[asset_index.index()]
  }

  fn resolve_deferred(&mut self, node_index: AssetNodeIndex, name: SymbolName) -> SymbolResolution {
    let node = &mut self.asset_nodes[node_index.index()];
    debug_assert!(node.asset.is_none());

    node.pending_symbols.push(name);
    if node.mark_requested() {
      self.queue.transform(node_index, node.request.clone());
    }

    SymbolResolution::Ambiguous
  }

  fn visit_node(&mut self, node_index: AssetNodeIndex) {
    // A fresh build transforms every asset requested symbols are resolved through.
    self.asset_nodes[node_index.index()].loaded = true;
  }

  fn mark_export_requested(&mut self, node_index: AssetNodeIndex, export_index: usize) {
    let asset_index = self.asset_nodes[node_index.index()].asset.unwrap();
    let needed = self.assets[asset_index.index()]
      .symbols
      .request_exports([export_index as u32]);
    self.request_imports(asset_index, needed);
  }

  fn mark_indirect_requested(&mut self, node_index: AssetNodeIndex, indirect_index: usize) {
    let asset_index = self.asset_nodes[node_index.index()].asset.unwrap();
    let asset = &mut self.assets[asset_index.index()];
    asset.symbols.indirect[indirect_index].requested = true;
  }

  fn mark_star_requested(&mut self, node_index: AssetNodeIndex, star_index: usize) {
    let asset_index = self.asset_nodes[node_index.index()].asset.unwrap();
    self.assets[asset_index.index()].symbols.star[star_index].requested = true;
  }

  fn request_all(&mut self, node_index: AssetNodeIndex) {
    request_all(self.asset_nodes, self.assets, node_index, self.queue);
  }

  fn request_members(&mut self, node_index: AssetNodeIndex, members: &[SymbolName]) {
    // The importer reads each member from the namespace object, i.e. the asset's exports object,
    // so it must provide them, including through its `export *` re-exports.
    for member in members {
      request_symbol(
        self.asset_nodes,
        self.assets,
        node_index,
        member.clone(),
        None,
        None,
        &mut HashSet::new(),
        self.queue,
      );
      request_runtime_star_exports(
        self.asset_nodes,
        self.assets,
        node_index,
        member,
        &mut HashSet::new(),
      );
    }
  }

  fn missing_symbol(&mut self, importer: Importer, name: &SymbolName) {
    if let Some(missing) = &mut self.missing {
      add_missing_symbol(missing, importer, name);
    }
  }
}

impl RequestSymbols<'_> {
  /// Requests what an asset's imports that became needed resolve to (see
  /// `AssetSymbols::request_exports`).
  fn request_imports(&mut self, asset_index: AssetIndex, imports: Vec<usize>) {
    for import_index in imports {
      let asset = &self.assets[asset_index.index()];
      let import = &asset.symbols.imports[import_index];
      let dep = &asset.dependencies[import.dep_index as usize];
      if let DependencyResolution::Asset(resolved) = dep.resolution {
        let name = import.symbol.clone();
        let members = import.members.clone();
        let environment = asset.target.environment;
        let keep_reexports = dep.priority != Priority::Sync;
        resolve_symbol(
          self,
          resolved,
          name,
          Some(environment),
          None,
          keep_reexports,
          members.as_deref(),
          &mut HashSet::new(),
        );
      }
    }
  }
}

fn add_missing_symbol(missing: &mut Vec<MissingSymbol>, importer: Importer, name: &SymbolName) {
  if !missing
    .iter()
    .any(|symbol| symbol.importer == importer && symbol.name == *name)
  {
    missing.push(MissingSymbol {
      importer,
      name: name.clone(),
    });
  }
}

/// Read-only resolution over a completed graph, e.g. during packaging.
struct ResolveSymbols<'a> {
  asset_nodes: &'a [AssetNode],
  assets: &'a [Asset],
  missing: Option<&'a mut Vec<MissingSymbol>>,
}

impl SymbolGraph for ResolveSymbols<'_> {
  fn asset_node(&self, node_index: AssetNodeIndex) -> &AssetNode {
    &self.asset_nodes[node_index.index()]
  }

  fn asset(&self, asset_index: AssetIndex) -> &Asset {
    &self.assets[asset_index.index()]
  }

  fn resolve_deferred(
    &mut self,
    _node_index: AssetNodeIndex,
    _name: SymbolName,
  ) -> SymbolResolution {
    // The asset was never transformed (e.g. side effect free and unused), so its exports
    // are unknown. Matches the build-time resolution for deferred assets.
    SymbolResolution::Ambiguous
  }

  fn missing_symbol(&mut self, importer: Importer, name: &SymbolName) {
    if let Some(missing) = &mut self.missing {
      add_missing_symbol(missing, importer, name);
    }
  }
}

fn request_symbol(
  asset_nodes: &mut [AssetNode],
  assets: &mut [Asset],
  node_index: AssetNodeIndex,
  name: SymbolName,
  boundary_environment: Option<Environment>,
  members: Option<&[SymbolName]>,
  resolve_set: &mut HashSet<(AssetNodeIndex, SymbolName)>,
  queue: &mut TransformQueue,
) -> SymbolResolution {
  resolve_symbol(
    &mut RequestSymbols {
      asset_nodes,
      assets,
      queue,
      missing: None,
    },
    node_index,
    name,
    boundary_environment,
    None,
    // Without an importer, the symbol may be read through the module's exports object.
    true,
    members,
    resolve_set,
  )
}

// https://tc39.es/ecma262/multipage/ecmascript-language-scripts-and-modules.html#sec-resolveexport
// `importer` is the dependency the name is requested through, reported if no export provides it.
// Lookups through `export *` pass None, since another star re-export may provide the name.
fn resolve_symbol<G: SymbolGraph>(
  graph: &mut G,
  asset_node_index: AssetNodeIndex,
  name: SymbolName,
  boundary_environment: Option<Environment>,
  importer: Option<Importer>,
  keep_reexports: bool,
  members: Option<&[SymbolName]>,
  resolve_set: &mut HashSet<(AssetNodeIndex, SymbolName)>,
) -> SymbolResolution {
  if !resolve_set.insert((asset_node_index, name.clone())) {
    // Circular.
    return SymbolResolution::None;
  }
  graph.visit_node(asset_node_index);

  let Some(asset_index) = graph.asset_node(asset_node_index).asset else {
    // Only the members of a namespace the importer reads are needed. They are requested once the
    // asset is transformed, as reads through its exports object (see `request_members`).
    if name == SymbolName::Namespace
      && let Some(members) = members
    {
      for member in members {
        graph.resolve_deferred(asset_node_index, member.clone());
      }
      return SymbolResolution::Ambiguous;
    }
    return graph.resolve_deferred(asset_node_index, name);
  };

  if name == SymbolName::Namespace {
    match members {
      Some(members) => graph.request_members(asset_node_index, members),
      None => graph.request_all(asset_node_index),
    }
    return SymbolResolution::Namespace { asset_index };
  }

  let asset = graph.asset(asset_index);
  // Symbols don't resolve past a module that runs elsewhere, or that must provide them itself.
  let is_boundary = asset.flags.contains(AssetFlags::KEEPS_REEXPORTS)
    || boundary_environment.is_some_and(|environment| asset.target.environment != environment);

  if let Some(export_index) = asset
    .symbols
    .exports
    .iter()
    .position(|export| export.exported == name)
  {
    graph.mark_export_requested(asset_node_index, export_index);
    return SymbolResolution::Export {
      asset_index,
      export_index: export_index as u32,
      name,
    };
  }

  if let Some(indirect_index) = asset
    .symbols
    .indirect
    .iter()
    .position(|export| export.exported == name)
  {
    let export = &asset.symbols.indirect[indirect_index];
    let dep_index = export.dep_index;
    let imported = export.imported.clone();

    let dep = &asset.dependencies[dep_index as usize];
    if let DependencyResolution::Asset(resolved_asset_index) = dep.resolution {
      let crosses_runtime = graph.crosses_runtime(asset, dep, resolved_asset_index);
      let resolution = resolve_symbol(
        graph,
        resolved_asset_index,
        if crosses_runtime {
          SymbolName::Namespace
        } else {
          imported
        },
        boundary_environment,
        Some((asset_index, dep_index)),
        keep_reexports,
        // A namespace re-exported by name (`export {ns}`, `export * as ns from`) is read only
        // through the members the importer accesses.
        members,
        resolve_set,
      );

      // Keep the module on this side that reads a linked dependency, or the public facade
      // on the other side of a boundary (e.g. a React client reference).
      if crosses_runtime || (is_boundary && resolution.asset_index().is_some()) {
        graph.mark_indirect_requested(asset_node_index, indirect_index);
        return SymbolResolution::Runtime { asset_index, name };
      }

      // Static importers read a symbol that resolved to another asset from that asset directly,
      // so the re-export (and its dependency) is only needed when the symbol didn't resolve past
      // it, or when the importer reads it through this module's exports object, e.g. a dynamic
      // import. Re-exports read their dependency's exports in turn (see `keep_reexports`).
      if keep_reexports || resolution.asset_index().is_none() {
        graph.mark_indirect_requested(asset_node_index, indirect_index);
      }

      return resolution;
    } else {
      // The dependency isn't an asset in the graph that the symbol can be followed into: it's
      // external, or its resolver generates it. Preserve the re-export, and read the symbol from this
      // module at runtime, so importers keep their dependency on it even without side effects.
      graph.mark_indirect_requested(asset_node_index, indirect_index);
      return SymbolResolution::Runtime { asset_index, name };
    }
  }

  let mut star_resolution = SymbolResolution::None;
  let mut linked_stars = Vec::new();
  // Whether an `export *` re-exports a module whose exports are unknown, e.g. an external one.
  let mut unresolved_star = false;

  // A default export cannot be provided by an export * from "mod" declaration.
  if name != SymbolName::Default {
    for i in 0..asset.symbols.star.len() {
      let asset = graph.asset(asset_index);
      let dep = &asset.dependencies[asset.symbols.star[i].dep_index as usize];
      unresolved_star |= !matches!(dep.resolution, DependencyResolution::Asset(_));
      if let DependencyResolution::Asset(resolved_asset_index) = dep.resolution {
        // The linker decides what names this star provides. First try to resolve the name
        // statically through the other stars, regardless of declaration order.
        if graph.crosses_runtime(asset, dep, resolved_asset_index) {
          linked_stars.push((i, resolved_asset_index));
          continue;
        }
        let res = resolve_symbol(
          graph,
          resolved_asset_index,
          name.clone(),
          boundary_environment,
          None,
          keep_reexports,
          None,
          resolve_set,
        );

        match res {
          SymbolResolution::None => continue,
          SymbolResolution::Runtime { .. } => {
            graph.request_all(asset_node_index);
            return SymbolResolution::Runtime { asset_index, name };
          }
          _ => {
            if star_resolution == SymbolResolution::None {
              star_resolution = res;
            } else if star_resolution != res {
              star_resolution = SymbolResolution::Ambiguous;
            }
          }
        }
      }
    }
  }

  if star_resolution == SymbolResolution::None && !linked_stars.is_empty() {
    for (i, target) in linked_stars {
      graph.mark_star_requested(asset_node_index, i);
      resolve_symbol(
        graph,
        target,
        SymbolName::Namespace,
        boundary_environment,
        None,
        true,
        None,
        resolve_set,
      );
    }
    return SymbolResolution::Runtime { asset_index, name };
  }

  let flags = graph.asset(asset_index).flags;

  // The default export of anything but an ES module is the whole module: a CommonJS module's
  // exports object, or the URL or content of another type of asset.
  if star_resolution == SymbolResolution::None
    && name == SymbolName::Default
    && !flags.contains(AssetFlags::IS_ESM)
  {
    graph.request_all(asset_node_index);
    return SymbolResolution::Runtime { asset_index, name };
  }

  if star_resolution == SymbolResolution::None
    && !unresolved_star
    && flags.contains(AssetFlags::STATIC_EXPORTS)
    && let Some(importer) = importer
  {
    graph.missing_symbol(importer, &name);
  }

  // If the asset has side effects or non-static exports, resolve at runtime.
  if star_resolution == SymbolResolution::None
    && (flags.contains(AssetFlags::SIDE_EFFECTS) || !flags.contains(AssetFlags::STATIC_EXPORTS))
  {
    graph.request_all(asset_node_index);
    return SymbolResolution::Runtime { asset_index, name };
  }

  if is_boundary && star_resolution.asset_index().is_some() {
    // The module reads the symbol through its `export *`.
    graph.request_all(asset_node_index);
    return SymbolResolution::Runtime { asset_index, name };
  }

  star_resolution
}

fn request_all(
  asset_nodes: &mut [AssetNode],
  assets: &mut [Asset],
  node_index: AssetNodeIndex,
  queue: &mut TransformQueue,
) {
  let Some(asset_index) = asset_nodes[node_index.index()].asset else {
    return;
  };

  let asset = &mut assets[asset_index.index()];
  if asset.symbols.used_namespace {
    return;
  }

  asset.symbols.used_namespace = true;
  let needed = asset
    .symbols
    .request_exports(0..asset.symbols.exports.len() as u32);
  RequestSymbols {
    asset_nodes: &mut *asset_nodes,
    assets: &mut *assets,
    queue: &mut *queue,
    missing: None,
  }
  .request_imports(asset_index, needed);

  for indirect_index in 0..assets[asset_index.index()].symbols.indirect.len() {
    let Some(asset_index) = asset_nodes[node_index.index()].asset else {
      continue;
    };

    let asset = &mut assets[asset_index.index()];
    let export = &mut asset.symbols.indirect[indirect_index];
    // A requested re-export of a namespace may only have had some of its members requested (see
    // `request_members`), so request the rest. Requesting a whole namespace again is a no-op.
    if export.requested && export.imported != SymbolName::Namespace {
      continue;
    }

    export.requested = true;

    let dep = &asset.dependencies[export.dep_index as usize];
    if let DependencyResolution::Asset(resolved_asset_index) = dep.resolution {
      let name = export.imported.clone();
      request_symbol(
        asset_nodes,
        assets,
        resolved_asset_index,
        name,
        None,
        None,
        &mut HashSet::new(),
        queue,
      );
    }
  }

  let Some(asset_index) = asset_nodes[node_index.index()].asset else {
    return;
  };

  let asset = &mut assets[asset_index.index()];
  for star_index in 0..asset.symbols.star.len() {
    let Some(asset_index) = asset_nodes[node_index.index()].asset else {
      continue;
    };

    // A requested `export *` may only provide the members of the namespace an importer reads (see
    // `request_runtime_star_exports`), so its target's namespace is requested regardless. That is a
    // no-op once its namespace is used, which also ends cycles of `export *`.
    let asset = &mut assets[asset_index.index()];
    let export = &mut asset.symbols.star[star_index];
    export.requested = true;

    let dep = &asset.dependencies[export.dep_index as usize];
    if let DependencyResolution::Asset(resolved_asset_index) = dep.resolution {
      request_symbol(
        asset_nodes,
        assets,
        resolved_asset_index,
        SymbolName::Namespace,
        None,
        None,
        &mut HashSet::new(),
        queue,
      );
    }
  }
}

/// Marks the `export *` declarations that provide `name` as requested, following re-exports.
///
/// Symbol resolution normally skips side-effect-free re-exports: importers reference the
/// module that declares the export directly. A symbol read from a module's exports object at
/// runtime (e.g. through a dynamic import) must instead be reachable from that module, so its
/// star re-exports of the name have to be packaged too. Named re-exports are already marked
/// during resolution.
fn request_runtime_star_exports(
  asset_nodes: &mut [AssetNode],
  assets: &mut [Asset],
  node_index: AssetNodeIndex,
  name: &SymbolName,
  visited: &mut HashSet<AssetNodeIndex>,
) {
  if *name == SymbolName::Namespace || *name == SymbolName::Default || !visited.insert(node_index) {
    return;
  }

  let Some(asset_index) = asset_nodes[node_index.index()].asset else {
    return;
  };

  let asset = &assets[asset_index.index()];
  if asset.symbols.used_namespace || asset.symbols.exports.iter().any(|e| e.exported == *name) {
    return;
  }

  if let Some(indirect) = asset.symbols.indirect.iter().find(|e| e.exported == *name) {
    if let DependencyResolution::Asset(target) =
      asset.dependencies[indirect.dep_index as usize].resolution
    {
      let imported = indirect.imported.clone();
      request_runtime_star_exports(asset_nodes, assets, target, &imported, visited);
    }
    return;
  }

  for star_index in 0..asset.symbols.star.len() {
    let asset = &assets[asset_index.index()];
    let dep = &asset.dependencies[asset.symbols.star[star_index].dep_index as usize];
    let DependencyResolution::Asset(target) = dep.resolution else {
      continue;
    };

    let provides = resolve_symbol(
      &mut ResolveSymbols {
        asset_nodes,
        assets,
        missing: None,
      },
      target,
      name.clone(),
      None,
      None,
      true,
      None,
      &mut HashSet::new(),
    ) != SymbolResolution::None;

    if provides {
      assets[asset_index.index()].symbols.star[star_index].requested = true;
      request_runtime_star_exports(asset_nodes, assets, target, name, visited);
    }
  }
}

impl<'a> AssetGraph<'a> {
  /// Visits all assets in depth-first order starting from each entry. The third element is the
  /// entry's requested dist path, for the entry asset of each entry that has one.
  pub fn dfs<'b>(&'b self) -> impl Iterator<Item = (AssetIndex, &'b Asset, Option<PathId>)> {
    let mut stack = Vec::new();
    let mut visited = FixedBitSet::with_capacity(self.assets.len());
    let mut entries = self.entries.iter();
    let mut first_entry = true;
    let mut entry_index = 0;

    std::iter::from_fn(move || {
      loop {
        if stack.is_empty() {
          while let Some(entry) = entries.next() {
            if first_entry {
              first_entry = false;
            } else {
              entry_index += 1;
            }

            if let Some(index) = self.resolved_entry(entry) {
              if !visited.contains(index.index()) {
                stack.push(index);
                break;
              }
            }
          }
        }

        if stack.is_empty() {
          return None;
        }

        while let Some(index) = stack.pop() {
          if visited.contains(index.index()) {
            continue;
          }

          visited.insert(index.index());
          let asset = &self.assets[index.index()];
          // Parts have no source URL of their own. Visit them in import order alongside
          // the original dependency graph (including any intervening re-exports).
          if asset.flags.contains(AssetFlags::HAS_SPLIT_IMPORTS) {
            for import in asset.symbols.imports.iter().rev() {
              if let Some(target) = import.resolved.asset_index() {
                stack.push(target);
              }
            }
          }
          for dep in asset.dependencies.iter().rev() {
            // An asset transformed for an earlier build that this one doesn't load isn't part of
            // it, so it must not affect e.g. the order of assets.
            if let DependencyResolution::Asset(node_index) = dep.resolution
              && !self.asset_nodes[node_index.index()].loaded
            {
              continue;
            }
            if let Some((index, _)) = self.resolved_asset(dep) {
              if !visited.contains(index.index()) {
                stack.push(index);
              }
            }
          }

          let name = if Some(index) == self.resolved_entry(&self.entries[entry_index]) {
            self.entries[entry_index].dist_entry.clone()
          } else {
            None
          };

          return Some((index, asset, name));
        }
      }
    })
  }

  /// Iterates over all resolved asset indices that this asset depends on, in dependency order.
  /// NOTE: This may include duplicates. self.symbols.imports must be sorted by dep_index.
  pub fn resolved_dependencies<'g>(
    &'g self,
    asset: &'g Asset,
  ) -> impl Iterator<Item = AssetIndex> + use<'g, 'a> {
    self
      .resolved_dependencies_with_indices(asset)
      .map(|(_, asset)| asset)
  }

  /// Like `resolved_dependencies`, but retains the dependency index for priority,
  /// isolation, and ordering information, including for resolved symbol targets.
  pub fn resolved_dependencies_with_indices<'g>(
    &'g self,
    asset: &'g Asset,
  ) -> ResolvedDependencies<'g> {
    ResolvedDependencies::resume(self, asset, 0)
  }

  /// The symbols a dependency requests, by the name the importer requests them by, and the asset that
  /// provides each and its name there, if anything in the graph does. None if the dependency is only
  /// imported for its side effects.
  ///
  /// If the importer needs the whole module, these are all of its used exports, or only the namespace
  /// if its exports aren't known.
  pub fn dependency_symbols(
    &self,
    importer: AssetIndex,
    dependency_index: usize,
  ) -> Vec<(SymbolName, Option<(AssetIndex, SymbolName)>)> {
    let target = |resolution: &SymbolResolution| {
      (resolution.target()).map(|(asset, name)| (asset, name.clone()))
    };
    let asset = self.asset(importer);
    let dep = &asset.dependencies[dependency_index];
    let environment = asset.target.environment;
    let is_from_dep = |dep_index: u32| dep_index as usize == dependency_index;

    let mut symbols = IndexMap::new();
    let mut needs_namespace =
      (asset.symbols.star.iter()).any(|star| star.requested && is_from_dep(star.dep_index));
    for import in &asset.symbols.imports {
      if !is_from_dep(import.dep_index) || !asset.symbols.is_import_needed(import) {
        continue;
      }
      match import.symbol {
        SymbolName::Namespace => needs_namespace = true,
        _ => {
          symbols.insert(import.symbol.clone(), target(&import.resolved));
        }
      }
    }
    for export in &asset.symbols.indirect {
      if !export.requested || !is_from_dep(export.dep_index) {
        continue;
      }
      match (&export.imported, &dep.resolution) {
        (SymbolName::Namespace, _) => needs_namespace = true,
        (name, DependencyResolution::Asset(node)) => {
          let resolution = self.resolve_export(*node, name.clone(), environment);
          symbols.insert(name.clone(), target(&resolution));
        }
        (name, _) => {
          symbols.insert(name.clone(), None);
        }
      }
    }
    // `import()` and `require` give the importer the whole module, unless it only reads some names.
    needs_namespace |= symbols.is_empty() && !dep.is_static_import();

    if needs_namespace && let Some((index, _)) = self.resolved_asset(dep) {
      if self.has_unknown_exports(index) {
        let namespace = SymbolName::Namespace;
        return vec![(namespace.clone(), Some((index, namespace)))];
      }
      for (name, resolution) in self.get_exports(index, environment) {
        if resolution.is_used(self) {
          symbols.entry(name).or_insert_with(|| target(&resolution));
        }
      }
    }
    symbols.into_iter().collect()
  }

  /// Whether a module may have exports `get_exports` doesn't list, because it, or a module it
  /// re-exports everything from, isn't an ES module or isn't in the graph.
  fn has_unknown_exports(&self, asset_index: AssetIndex) -> bool {
    let mut seen = HashSet::new();
    let mut stack = vec![asset_index];
    while let Some(index) = stack.pop() {
      if !seen.insert(index) {
        continue;
      }
      let asset = self.asset(index);
      if !asset.flags.contains(AssetFlags::STATIC_EXPORTS) {
        return true;
      }
      for star in &asset.symbols.star {
        match self.resolved_asset(&asset.dependencies[star.dep_index as usize]) {
          Some((target, _)) => stack.push(target),
          None => return true,
        }
      }
    }
    false
  }

  // https://tc39.es/ecma262/multipage/ecmascript-language-scripts-and-modules.html#sec-getexportednames
  pub fn get_exports(
    &self,
    asset_index: AssetIndex,
    boundary_environment: Environment,
  ) -> Vec<(SymbolName, SymbolResolution)> {
    fn get_exports(
      asset_graph: &AssetGraph,
      asset_index: AssetIndex,
      boundary_environment: Environment,
      export_star_set: &mut HashSet<AssetIndex>,
    ) -> Vec<(SymbolName, SymbolResolution)> {
      if !export_star_set.insert(asset_index) {
        // We've reached the starting point of an export * circularity.
        return Vec::new();
      }

      let mut exported_names = Vec::new();
      let asset = asset_graph.asset(asset_index);
      let is_boundary = asset.flags.contains(AssetFlags::KEEPS_REEXPORTS)
        || asset.target.environment != boundary_environment;

      for (index, export) in asset.symbols.exports.iter().enumerate() {
        exported_names.push((
          export.exported.clone(),
          SymbolResolution::Export {
            asset_index,
            export_index: index as u32,
            name: export.exported.clone(),
          },
        ));
      }

      for export in &asset.symbols.indirect {
        if let DependencyResolution::Asset(resolved) =
          asset.dependencies[export.dep_index as usize].resolution
        {
          let resolved = if is_boundary {
            SymbolResolution::Runtime {
              asset_index,
              name: export.exported.clone(),
            }
          } else {
            asset_graph.resolve_export(resolved, export.imported.clone(), boundary_environment)
          };
          exported_names.push((export.exported.clone(), resolved));
        }
      }

      // Per GetExportedNames, names provided by local or named re-exports take precedence
      // over export *, and conflicting export * declarations of the same name are ambiguous.
      let mut seen: HashMap<SymbolName, usize> = exported_names
        .iter()
        .enumerate()
        .map(|(index, (name, _))| (name.clone(), index))
        .collect();
      let star_start = exported_names.len();

      for star in &asset.symbols.star {
        if let Some((resolved, _)) =
          asset_graph.resolved_asset(&asset.dependencies[star.dep_index as usize])
        {
          let names = get_exports(asset_graph, resolved, boundary_environment, export_star_set);
          for (name, resolution) in names {
            if name != SymbolName::Default {
              let resolution = if is_boundary && resolution.asset_index().is_some() {
                SymbolResolution::Runtime {
                  asset_index,
                  name: name.clone(),
                }
              } else {
                resolution
              };
              match seen.entry(name) {
                std::collections::hash_map::Entry::Occupied(entry) => {
                  let index = *entry.get();
                  if index >= star_start && exported_names[index].1 != resolution {
                    exported_names[index].1 = SymbolResolution::Ambiguous;
                  }
                }
                std::collections::hash_map::Entry::Vacant(entry) => {
                  exported_names.push((entry.key().clone(), resolution));
                  entry.insert(exported_names.len() - 1);
                }
              }
            }
          }
        }
      }

      exported_names
    }

    get_exports(self, asset_index, boundary_environment, &mut HashSet::new())
  }

  // https://tc39.es/ecma262/multipage/ecmascript-language-scripts-and-modules.html#sec-resolveexport
  pub fn resolve_export(
    &self,
    asset_index: AssetNodeIndex,
    name: SymbolName,
    boundary_environment: Environment,
  ) -> SymbolResolution {
    resolve_symbol(
      &mut ResolveSymbols {
        asset_nodes: &self.asset_nodes,
        assets: &self.assets,
        missing: None,
      },
      asset_index,
      name,
      Some(boundary_environment),
      None,
      true,
      None,
      &mut HashSet::new(),
    )
  }

  #[inline]
  pub fn resolved_entry(&self, entry: &Entry) -> Option<AssetIndex> {
    entry.asset.and_then(|a| self.asset_nodes[a.index()].asset)
  }

  #[inline]
  pub fn resolved_asset(&self, dep: &Dependency) -> Option<(AssetIndex, &Asset)> {
    if let DependencyResolution::Asset(asset_node_index) = dep.resolution {
      if let Some(asset_index) = self.asset_nodes[asset_node_index.index()].asset {
        return Some((asset_index, self.asset(asset_index)));
      }
    }

    None
  }

  #[inline]
  pub fn asset(&'a self, asset_index: AssetIndex) -> &'a Asset {
    &self.assets[asset_index.index()]
  }
}

/// The assets an asset depends on, in dependency order, as `(dependency index, asset)` pairs.
/// See [`AssetGraph::resolved_dependencies_with_indices`].
///
/// For each dependency, emits the asset it resolved to when it is needed (it has side effects,
/// or the asset uses its namespace or re-exports through it), followed by the assets its
/// imported symbols resolved to, before moving on to the next dependency.
///
/// Its position is a [`cursor`](Self::cursor), from which [`resume`](Self::resume) continues
/// without repeating any work, so callers that can't hold the iterator itself (plugins, across
/// the ABI) can still walk it in linear time.
#[derive(Clone)]
pub struct ResolvedDependencies<'g> {
  graph: &'g AssetGraph<'g>,
  asset: &'g Asset,
  dep_index: u32,
  import_index: u32,
  /// Whether the dependency at `dep_index` was itself considered, leaving only its imports.
  dep_visited: bool,
}

impl<'g> ResolvedDependencies<'g> {
  /// Continues from `cursor`, a value returned by [`cursor`](Self::cursor) on an iterator over
  /// the same asset. Zero starts at the beginning. Any other value yields some suffix of the
  /// sequence, or nothing, but never panics.
  pub fn resume(graph: &'g AssetGraph<'g>, asset: &'g Asset, cursor: u64) -> Self {
    let state = cursor as u32;
    ResolvedDependencies {
      graph,
      asset,
      dep_index: state >> 1,
      import_index: (cursor >> 32) as u32,
      dep_visited: state & 1 != 0,
    }
  }

  /// The iterator's position, to [`resume`](Self::resume) from.
  pub fn cursor(&self) -> u64 {
    ((self.import_index as u64) << 32) | ((self.dep_index as u64) << 1) | self.dep_visited as u64
  }

  fn is_dependency_used(&self, dep_index: usize) -> bool {
    let asset = self.asset;
    let symbols = &asset.symbols;
    debug_assert!(symbols.indirect.is_sorted_by_key(|i| i.dep_index));
    debug_assert!(symbols.star.is_sorted_by_key(|i| i.dep_index));
    let dep_index = dep_index as u32;
    // Both lists are sorted by dependency, so find this dependency's range rather than scanning
    // them all: barrel files can have thousands of dependencies and re-exports.
    let indirect_start = symbols
      .indirect
      .partition_point(|i| i.dep_index < dep_index);
    let star_start = symbols.star.partition_point(|i| i.dep_index < dep_index);
    asset.dependencies[dep_index as usize]
      .flags
      .contains(DependencyFlags::SIDE_EFFECTS)
      || symbols.used_namespace
      // TODO: check
      || symbols.indirect[indirect_start..]
        .iter()
        .take_while(|i| i.dep_index == dep_index)
        .any(|i| i.requested)
      || symbols.star[star_start..]
        .iter()
        .take_while(|i| i.dep_index == dep_index)
        .any(|i| i.requested)
  }
}

impl Iterator for ResolvedDependencies<'_> {
  type Item = (usize, AssetIndex);

  fn next(&mut self) -> Option<Self::Item> {
    let dependencies = &self.asset.dependencies;
    let imports = &self.asset.symbols.imports;
    loop {
      let dep_index = self.dep_index as usize;

      // If a dependency has side effects, emit its resolved asset.
      // If the namespace of this asset is used, include all dependencies.
      // If the dependency is referenced by a used indirect or star export, include it.
      if !self.dep_visited && dep_index < dependencies.len() {
        self.dep_visited = true;
        if self.is_dependency_used(dep_index)
          && let Some((asset, target)) = self.graph.resolved_asset(&dependencies[dep_index])
          && !target.flags.contains(AssetFlags::SPLIT)
        {
          return Some((dep_index, asset));
        }
      }

      // Emit all resolved assets for imported symbols in this dependency.
      // Side-effect free re-exports are not included - they are referenced directly through their importers.
      while let Some(import) = imports.get(self.import_index as usize) {
        if import.dep_index > self.dep_index {
          break;
        }

        self.import_index += 1;
        if let Some(asset) = import.resolved.asset_index() {
          return Some((import.dep_index as usize, asset));
        }
      }

      // Continue looping while there are more dependencies.
      if dep_index >= dependencies.len() {
        return None;
      }
      self.dep_index += 1;
      self.dep_visited = false;
    }
  }
}

#[cfg(test)]
mod tests {
  use std::{borrow::Cow, sync::Arc};

  use super::*;
  use crate::{AssetSymbols, BufferContent, ImportedSymbol, SpecifierType, Target};

  fn asset(dependencies: Vec<Dependency>, imports: Vec<ImportedSymbol>) -> Asset {
    Asset {
      loc: crate::SourceLocation::default(),
      ty: AssetType::Js,
      content: Arc::new(BufferContent::new(Vec::new())),
      target: Arc::new(Target::default()),
      pipeline: None,
      bundle_behavior: BundleBehavior::None,
      flags: AssetFlags::empty(),
      unique_key: None,
      tags: Default::default(),
      dependencies,
      symbols: AssetSymbols {
        imports,
        ..Default::default()
      },
    }
  }

  fn dependency(resolved: usize, flags: DependencyFlags) -> Dependency {
    Dependency {
      specifier: "./dep.js".into(),
      specifier_type: SpecifierType::Esm,
      priority: Priority::Sync,
      bundle_behavior: BundleBehavior::None,
      import_type: ImportType::JavaScript,
      flags,
      concurrent_group: 0,
      target: Arc::new(Target::default()),
      loc: None,
      placeholder: None,
      resolve_from: None,
      range: None,
      conditions: Default::default(),
      resolution: DependencyResolution::Asset(AssetNodeIndex::from_index(resolved)),
    }
  }

  fn import(dep_index: u32, resolved: usize) -> ImportedSymbol {
    ImportedSymbol {
      dep_index,
      symbol: SymbolName::Namespace,
      resolved: SymbolResolution::Namespace {
        asset_index: AssetIndex::from_index(resolved),
      },
      owners: Vec::new(),
      members: None,
    }
  }

  fn graph(assets: Vec<Asset>) -> AssetGraph<'static> {
    AssetGraph {
      asset_nodes: Cow::Owned(
        assets
          .iter()
          .enumerate()
          .map(|(index, asset)| AssetNode::from_asset(AssetIndex::from_index(index), asset))
          .collect(),
      ),
      assets: Cow::Owned(assets),
      entries: Cow::Owned(Vec::new()),
      asset_ids: Cow::Owned(Default::default()),
    }
  }

  #[test]
  fn resolved_dependencies_emit_imports_with_their_dependency() {
    // Both dependencies have side effects, and each has an import that resolves past the
    // dependency's asset (e.g. through a side-effect free re-export). Each dependency's imports
    // must come before the next dependency.
    let graph = graph(vec![
      asset(
        vec![
          dependency(1, DependencyFlags::SIDE_EFFECTS),
          dependency(2, DependencyFlags::SIDE_EFFECTS),
        ],
        vec![import(0, 3), import(1, 4)],
      ),
      asset(Vec::new(), Vec::new()),
      asset(Vec::new(), Vec::new()),
      asset(Vec::new(), Vec::new()),
      asset(Vec::new(), Vec::new()),
    ]);

    let order: Vec<(usize, usize)> = graph
      .resolved_dependencies_with_indices(graph.asset(AssetIndex::from_index(0)))
      .map(|(dep, asset)| (dep, asset.index()))
      .collect();
    assert_eq!(order, vec![(0, 1), (0, 3), (1, 2), (1, 4)]);
  }

  #[test]
  fn resolved_dependencies_resume_from_any_cursor() {
    let graph = graph(vec![
      asset(
        vec![
          dependency(1, DependencyFlags::SIDE_EFFECTS),
          dependency(2, DependencyFlags::empty()),
          dependency(3, DependencyFlags::SIDE_EFFECTS),
        ],
        vec![import(0, 4), import(1, 2), import(1, 4), import(2, 3)],
      ),
      asset(Vec::new(), Vec::new()),
      asset(Vec::new(), Vec::new()),
      asset(Vec::new(), Vec::new()),
      asset(Vec::new(), Vec::new()),
    ]);
    let source = graph.asset(AssetIndex::from_index(0));
    let expected: Vec<_> = graph.resolved_dependencies_with_indices(source).collect();
    assert_eq!(
      expected
        .iter()
        .map(|&(dep, asset)| (dep, asset.index()))
        .collect::<Vec<_>>(),
      vec![(0, 1), (0, 4), (1, 2), (1, 4), (2, 3), (2, 3)]
    );

    // Resuming a fresh iterator after every step yields the same sequence.
    let mut cursor = 0;
    let mut resumed = Vec::new();
    loop {
      let mut iter = ResolvedDependencies::resume(&graph, source, cursor);
      let Some(item) = iter.next() else { break };
      resumed.push(item);
      cursor = iter.cursor();
    }
    assert_eq!(resumed, expected);

    // Garbage cursors end the sequence rather than panicking.
    for cursor in [u64::MAX, u64::MAX >> 32, 1 << 40, 0xffff_fffe] {
      let _ = ResolvedDependencies::resume(&graph, source, cursor).count();
    }
  }
}
