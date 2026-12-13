//! Refine shared JS modules before availability analysis. Work on the bundler's copy of
//! the graph so a rebuild can choose a completely different partition of the same source.

use std::collections::HashMap;

use indexmap::IndexMap;
use parcel_core::{
  AssetFlags, AssetGraph, AssetIndex, AssetType, EnvironmentFlags, PathId, SymbolResolution,
};
use parcel_js::bundling::{export_groups, module_parts};

use super::{BitMatrix, BitRow, BundleRoots, Reachability};

pub(super) fn reachability(
  graph: &mut AssetGraph,
  bundle_roots: &BundleRoots,
  project_root: PathId,
) -> Reachability {
  let mut candidates = Vec::new();
  let reach = Reachability::visit_acyclic(graph, bundle_roots, |index, roots| {
    let asset = graph.asset(index);
    if asset.symbols.exports.len() > 1
      && !bundle_roots.is_original_root(index)
      && bundle_roots.manual_shared_bundle(index).is_none()
      && roots.count_ones() > 1
      && export_groups(asset).is_some()
    {
      candidates.push(index);
    }
  });
  if candidates.is_empty() {
    return reach;
  }
  let mut requests: HashMap<_, Vec<_>> = candidates.iter().map(|&i| (i, vec![])).collect();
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

  // Per source export, the part and export index that replace it. Only keep one row
  // per resulting part after the module's temporary function matrix is dropped.
  let mut splits: HashMap<AssetIndex, Vec<Option<(AssetIndex, u32)>>> = HashMap::new();
  let mut parts = Vec::new();
  let mut part_roots: Vec<Vec<fixedbitset::Block>> = Vec::new();
  'candidate: for index in candidates {
    let Some(incoming) = requests.remove(&index) else {
      continue;
    };
    let asset = graph.asset(index);
    let functions = export_groups(asset).unwrap();
    // Allocate rows only for requested groups. A large library may export thousands
    // of functions while just a handful are imported across the whole build.
    let mut rows = HashMap::new();
    for &(_, _, export) in &incoming {
      let next = rows.len();
      rows.entry(functions[export]).or_insert(next);
    }
    if rows.len() < 2 {
      continue;
    }
    let mut roots = BitMatrix::new(rows.len(), bundle_roots.len());
    // A previously split importer only needs this import in the parts owning it.
    for (source, import, export) in incoming {
      let demand = &mut roots[rows[&functions[export]]];
      if let Some(split) = splits.get(&source) {
        for &owner in &graph.asset(source).symbols.imports[import].owners {
          if let Some((part, _)) = split[owner as usize] {
            let row = &part_roots[part.index() - graph.assets.len()];
            demand.union_with(BitRow::from_blocks(row));
          }
        }
      } else {
        demand.union_with(reach.reachable_roots(source));
      }
    }
    let mut partitions: IndexMap<&BitRow, Vec<usize>> = IndexMap::new();
    for (i, export) in asset.symbols.exports.iter().enumerate() {
      if export.requested {
        let Some(&row) = rows.get(&functions[i]) else {
          // A requested binding with no static importer may be observed at runtime.
          continue 'candidate;
        };
        partitions.entry(&roots[row]).or_default().push(i);
      }
    }
    if partitions.len() < 2 || partitions.keys().any(|r| r.is_clear()) {
      continue;
    }

    let (demands, partitions): (Vec<_>, Vec<_>) = partitions.into_iter().unzip();
    let Some(modules) = module_parts(asset, &partitions) else {
      continue;
    };
    part_roots.extend(demands.into_iter().map(|row| row.blocks().to_vec()));
    let mut targets = vec![None; functions.len()];
    for (module, exports) in modules.into_iter().zip(partitions) {
      let part = AssetIndex::from_index(graph.assets.len() + parts.len());
      for (new, &old) in exports.iter().enumerate() {
        targets[old] = Some((part, new as u32));
      }
      parts.push(module);
    }
    splits.insert(index, targets);
  }

  if parts.is_empty() {
    return reach;
  }
  drop((part_roots, reach));

  let assets = graph.assets.to_mut();
  assets.extend(parts);
  for &index in splits.keys() {
    assets[index.index()].flags.insert(AssetFlags::SPLIT);
  }
  for asset in assets.iter_mut() {
    for import in &mut asset.symbols.imports {
      if let SymbolResolution::Export {
        asset_index,
        export_index,
        ..
      } = &mut import.resolved
        && let Some(split) = splits.get(asset_index)
        && let Some(&Some((part, new))) = split.get(*export_index as usize)
      {
        *asset_index = part;
        *export_index = new;
        asset.flags.insert(AssetFlags::HAS_SPLIT_IMPORTS);
      }
    }
  }
  graph
    .asset_ids
    .to_mut()
    .assign_short(assets.iter().map(|a| a.id_u64(&project_root)).collect());
  // Only synchronous modules were added. The original roots still apply, but transitive
  // dependencies now follow the part that actually imports them.
  Reachability::from_bundle_roots(graph, bundle_roots)
}
