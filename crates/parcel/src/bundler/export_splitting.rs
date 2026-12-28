//! Refine shared JS modules before availability analysis. Work on the bundler's copy of
//! the graph so a rebuild can choose a completely different partition of the same source.

use std::collections::HashMap;

use super::reachability::is_sync_dep;
use indexmap::IndexMap;
use parcel_core::{
  Asset, AssetFlags, AssetGraph, AssetIndex, AssetNode, AssetType, DependencyFlags,
  EnvironmentFlags, PathId, SymbolResolution,
};
use parcel_js::bundling::{Part, declaration_graph, module_parts};

use super::{BitMatrix, BitRow, BundleRoots, Reachability};

pub(super) fn reachability(
  graph: &mut AssetGraph,
  bundle_roots: &BundleRoots,
  project_root: PathId,
) -> Reachability {
  let mut requests = HashMap::new();
  for (i, asset) in graph.assets.iter().enumerate() {
    let index = AssetIndex::from_index(i);
    if asset.symbols.exports.len() > 1
      && declaration_graph(asset).is_some()
      && asset.dependencies.iter().all(|dep| {
        graph
          .resolved_asset(dep)
          .is_none_or(|(_, target)| target.target.environment == asset.target.environment)
      })
      && !bundle_roots.is_original_root(index)
      && bundle_roots.manual_shared_bundle(index).is_none()
    {
      requests.insert(index, Vec::new());
    }
  }
  if requests.is_empty() {
    return Reachability::from_bundle_roots(graph, bundle_roots);
  }
  for (source, asset, _) in graph.dfs() {
    // Re-exports that weren't bypassed need the original namespace at runtime.
    for dep in asset
      .symbols
      .indirect
      .iter()
      .filter(|s| s.requested)
      .map(|s| s.dep_index)
      .chain(
        asset
          .symbols
          .star
          .iter()
          .filter(|s| s.requested)
          .map(|s| s.dep_index),
      )
    {
      if let Some((target, _)) = graph.resolved_asset(&asset.dependencies[dep as usize]) {
        requests.remove(&target);
      }
    }
    for (i, import) in asset.symbols.imports.iter().enumerate() {
      let Some(target) = import.resolved.asset_index() else {
        continue;
      };
      let Some(incoming) = requests.get_mut(&target) else {
        continue;
      };
      if let SymbolResolution::Export { export_index, .. } = import.resolved
        && asset.ty == AssetType::Js
        && asset.flags.contains(AssetFlags::IS_ESM)
        && asset
          .target
          .flags
          .contains(EnvironmentFlags::SHOULD_OPTIMIZE)
        && !asset.target.flags.contains(EnvironmentFlags::IS_LIBRARY)
        && asset.dependencies[import.dep_index as usize].is_static_import()
        && asset.target.environment == graph.asset(target).target.environment
      {
        incoming.push((source, i, export_index as usize));
      } else {
        requests.remove(&target);
      }
    }
  }

  let mut splitter = Splitter {
    requests,
    splits: HashMap::new(),
    initializers: HashMap::new(),
    parts: Vec::new(),
    nodes: Vec::new(),
  };
  let reach = Reachability::compute(graph, bundle_roots, Some(&mut splitter));
  let Splitter {
    parts,
    nodes,
    splits,
    mut initializers,
    ..
  } = splitter;
  if parts.is_empty() {
    return reach;
  }

  // Only links between parts need new dependency nodes. Existing imports
  // continue to refer to the original source node with redirected symbols.
  let source_nodes = graph.asset_nodes.len();
  if !nodes.is_empty() {
    graph.asset_nodes.to_mut().extend(nodes);
  }
  let assets = graph.assets.to_mut();
  assets.extend(parts);
  for &index in splits.keys() {
    if let Some(init) = initializers.remove(&index) {
      assets[index.index()] = init;
    } else {
      assets[index.index()].flags.insert(AssetFlags::SPLIT);
    }
  }
  for asset in assets.iter_mut() {
    for import in &mut asset.symbols.imports {
      if let SymbolResolution::Export {
        asset_index,
        export_index,
        ..
      } = &mut import.resolved
        && let Some(split) = splits.get(asset_index)
        // A new link to initialization already uses its new export indices.
        && !matches!(asset.dependencies[import.dep_index as usize].resolution,
          parcel_core::DependencyResolution::Asset(node) if node.index() >= source_nodes)
        && let Some(&Some((part, new))) = split.get(*export_index as usize)
      {
        *asset_index = part;
        *export_index = new;
        asset.flags.insert(AssetFlags::HAS_SPLIT_IMPORTS);
      }
    }
  }
  let mut ids = parcel_core::AssetIds::default();
  ids.assign_short(assets.iter().map(|a| a.id_u64(&project_root)).collect());
  graph.asset_ids = std::borrow::Cow::Owned(ids);
  reach
}

pub(super) struct Splitter {
  // Importer, import index, and target export index.
  requests: HashMap<AssetIndex, Vec<(AssetIndex, usize, usize)>>,
  splits: HashMap<AssetIndex, Vec<Option<(AssetIndex, u32)>>>,
  initializers: HashMap<AssetIndex, Asset>,
  parts: Vec<Asset>,
  nodes: Vec<AssetNode>,
}

impl Splitter {
  pub(super) fn is_candidate(&self, index: AssetIndex) -> bool {
    self.requests.contains_key(&index)
  }

  pub(super) fn split(
    &mut self,
    index: AssetIndex,
    graph: &AssetGraph,
    bundle_roots: &BundleRoots,
    components: &mut Vec<u32>,
    reachable: &mut BitMatrix,
  ) -> Option<()> {
    let incoming = self.requests.remove(&index)?;
    let asset = graph.asset(index);
    let declarations = declaration_graph(asset)?;
    // Allocate bitsets lazily. A large module may have only a few live declarations.
    let mut rows = vec![None; declarations.dependencies.len()];
    let mut roots = BitMatrix::new(0, bundle_roots.len());
    let mut queue = Vec::new();
    for (source, import, export) in incoming {
      let decl = declarations.exports[export] as usize;
      let row = *rows[decl].get_or_insert_with(|| {
        queue.push(decl);
        roots.push_empty_row()
      });
      if let Some(split) = self.splits.get(&source)
        && !graph.asset(source).symbols.imports[import]
          .owners
          .is_empty()
      {
        // Import owners include the transitive users of private helpers.
        for &owner in &graph.asset(source).symbols.imports[import].owners {
          if let Some((part, _)) = split[owner as usize] {
            roots[row].union_with(&reachable[components[part.index()] as usize]);
          }
        }
      } else if components[source.index()] != u32::MAX {
        roots[row].union_with(&reachable[components[source.index()] as usize]);
      }
    }
    if queue.len() < 2 {
      return None;
    }

    // Every consumer, including a bare import, must evaluate the same
    // initialization statements and their transitive dependencies.
    let component = components[index.index()] as usize;
    let initializes = !declarations.initialization.is_empty()
      || asset
        .dependencies
        .iter()
        .any(|d| d.is_static_import() && d.flags.contains(DependencyFlags::SIDE_EFFECTS));
    if initializes {
      for &stmt in &declarations.initialization {
        let row = *rows[stmt as usize].get_or_insert_with(|| {
          queue.push(stmt as usize);
          roots.push_empty_row()
        });
        roots[row].union_with(&reachable[component]);
      }
    }

    // A declaration is needed by every root of every declaration that
    // references it. Recursion converges to one row for the entire cycle.
    while let Some(decl) = queue.pop() {
      let src = rows[decl].unwrap();
      for &dep in &declarations.dependencies[decl] {
        let dst = *rows[dep as usize].get_or_insert_with(|| roots.push_empty_row());
        if !roots[src].is_subset(&roots[dst]) {
          roots.union_rows(dst, src);
          queue.push(dep as usize);
        }
      }
    }
    let init_row = initializes.then(|| roots.push_row(&reachable[component]));
    let mut partitions: IndexMap<&BitRow, Part> = IndexMap::new();
    for (i, export) in asset.symbols.exports.iter().enumerate() {
      if export.requested {
        let row = rows[declarations.exports[i] as usize]?;
        partitions.entry(&roots[row]).or_default().exports.push(i);
      }
    }
    if partitions.len() < 2 || partitions.keys().any(|r| r.is_clear()) {
      return None;
    }
    for (decl, row) in rows.into_iter().enumerate() {
      if let Some(row) = row {
        partitions
          .entry(&roots[row])
          .or_default()
          .declarations
          .push(decl);
      }
    }
    if let Some(row) = init_row {
      partitions.entry(&roots[row]).or_default().initializes = true;
    }
    let (demands, partitions): (Vec<_>, Vec<_>) = partitions.into_iter().unzip();
    let first = graph.assets.len() + self.parts.len();
    // Keep the original index for initialization so side-effect-only imports
    // still resolve without changing dependency nodes or cloning importers.
    let mut next = first;
    let indices: Vec<_> = partitions
      .iter()
      .map(|p| {
        if p.initializes {
          index
        } else {
          let part = AssetIndex::from_index(next);
          next += 1;
          part
        }
      })
      .collect();
    let (modules, nodes) = module_parts(
      asset,
      &partitions,
      &indices,
      graph.asset_nodes.len() + self.nodes.len(),
    )?;
    let mut targets = vec![None; declarations.exports.len()];
    if !initializes {
      reachable[component].clear();
    }
    for (i, (module, partition)) in modules.into_iter().zip(&partitions).enumerate() {
      let part = indices[i];
      for (new, &old) in partition.exports.iter().enumerate() {
        targets[old] = Some((part, new as u32));
      }
      let row = if partition.initializes {
        for dep in &asset.dependencies {
          if dep.flags.contains(DependencyFlags::SIDE_EFFECTS)
            && let Some((target, _)) = graph.resolved_asset(dep)
            && is_sync_dep(graph, bundle_roots, asset, dep, target)
          {
            reachable.union_rows(components[target.index()] as usize, component);
          }
        }
        component
      } else {
        let row = reachable.push_row(demands[i]);
        components.push(row as u32);
        row
      };
      // The original module is acyclic. All external dependencies still
      // follow it in component order. Internal edges were propagated above.
      for import in &module.symbols.imports {
        if let Some(target) = import.resolved.asset_index()
          && target.index() < graph.assets.len()
          && target != index
          && is_sync_dep(
            graph,
            bundle_roots,
            &module,
            &module.dependencies[import.dep_index as usize],
            target,
          )
        {
          reachable.union_rows(components[target.index()] as usize, row);
        }
      }
      if partition.initializes {
        self.initializers.insert(index, module);
      } else {
        self.parts.push(module);
      }
    }
    self.nodes.extend(nodes);
    self.splits.insert(index, targets);
    Some(())
  }
}
