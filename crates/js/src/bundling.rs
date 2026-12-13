//! Splitting optimized ES modules into independently evaluable groups of functions.

use crate::{JsContent, JsOutput, transformer::Ast};
use parcel_core::{Asset, AssetFlags, AssetSymbols, DependencyFlags, EnvironmentFlags, SourceType};
use std::{collections::HashMap, sync::Arc};
use swc_core::common::Spanned;
use swc_core::ecma::ast::{Expr, ModuleItem, Prop, PropName, PropOrSpread, Stmt};

/// Group of each local export, or None when the module must stay together.
/// Only static consumers of individual bindings can bypass the original module.
pub fn export_groups(asset: &Asset) -> Option<&[u32]> {
  let content = asset.content.downcast_ref::<JsContent>()?;
  let groups = content.function_groups.as_ref()?;
  let symbols = &asset.symbols;
  if symbols.used_namespace
    || symbols.exports_object_used
    || symbols.exports.len() != groups.exports.len()
    || symbols
      .exports
      .iter()
      .filter(|e| e.requested)
      .take(2)
      .count()
      < 2
    || !symbols.local_references.is_empty()
    || !symbols.indirect.is_empty()
    || !symbols.star.is_empty()
    || !content.directives.is_empty()
    || content.react_refresh
    || content.rsc_runtime_dep.is_some()
    || content.shebang.is_some()
    || asset.target.source_type != SourceType::Module
    || !asset
      .target
      .flags
      .contains(EnvironmentFlags::SHOULD_OPTIMIZE)
    || asset.target.flags.contains(EnvironmentFlags::IS_LIBRARY)
    || asset
      .flags
      .intersects(AssetFlags::HAS_NODE_REPLACEMENTS | AssetFlags::HAS_TOP_LEVEL_AWAIT)
    || asset.dependencies.iter().any(|dep| {
      !dep.is_static_import()
        || dep.flags.contains(DependencyFlags::SIDE_EFFECTS)
        || !matches!(dep.resolution, parcel_core::DependencyResolution::Asset(_))
    })
    || symbols
      .imports
      .iter()
      .any(|import| import.owners.is_empty())
  {
    return None;
  }
  Some(&groups.exports)
}

// The object of getters built by Esm2Cjs::define_exports. Split it once, so a module
// with N exports and P partitions doesn't clone and tree shake N getters P times.
fn getters(item: &mut ModuleItem) -> Option<&mut Vec<PropOrSpread>> {
  let ModuleItem::Stmt(Stmt::Expr(stmt)) = item else {
    return None;
  };
  let Expr::Call(call) = &mut *stmt.expr else {
    return None;
  };
  let Expr::Object(object) = &mut *call.args.get_mut(1)?.expr else {
    return None;
  };
  Some(&mut object.props)
}

/// Materialize each partition together with its private declarations. Fall back to the
/// original module if the lowered prologue doesn't have the expected shape.
pub fn module_parts(asset: &Asset, partitions: &[Vec<usize>]) -> Option<Vec<Asset>> {
  let content = asset.content.downcast_ref::<JsContent>()?;
  let groups = content.function_groups.as_ref()?;
  let JsOutput::Ast {
    ast,
    input_source_map,
  } = &content.output
  else {
    return None;
  };
  let (prologue, declarations) = ast.program.body.split_at(content.esm_prologue_len);
  let mut prologue = prologue.to_vec();
  let props = std::mem::take(getters(prologue.get_mut(1)?)?);
  if props.len() != groups.exports.len() {
    // E.g. __proto__ is defined separately.
    return None;
  }

  let mut bodies = vec![prologue; partitions.len()];
  let mut sizes = vec![0; partitions.len()];
  let mut owners = vec![None; groups.declarations.len()];
  let mut names = HashMap::new();
  let mut indices = vec![None; groups.exports.len()];
  for (part, exports) in partitions.iter().enumerate() {
    for (new, &i) in exports.iter().enumerate() {
      owners[groups.exports[i] as usize] = Some(part);
      names.insert(asset.symbols.exports[i].exported.as_str(), part);
      indices[i] = Some((part, new as u32));
    }
  }
  for prop in props {
    let PropOrSpread::Prop(p) = &prop else {
      return None;
    };
    let Prop::KeyValue(kv) = &**p else {
      return None;
    };
    let name = match &kv.key {
      PropName::Ident(id) => id.sym.as_str(),
      PropName::Str(s) => s.value.as_str()?,
      _ => return None,
    };
    if let Some(&part) = names.get(name) {
      getters(&mut bodies[part][1])?.push(prop);
    }
  }
  for (decl, &group) in declarations.iter().zip(&groups.declarations) {
    if let Some(part) = owners[group as usize] {
      let span = decl.span();
      sizes[part] += span.hi.0.saturating_sub(span.lo.0) as usize;
      bodies[part].push(decl.clone());
    }
  }

  let mut symbols = vec![AssetSymbols::default(); partitions.len()];
  for import in &asset.symbols.imports {
    // A binding can be used by more than one partition. Keep each import list in
    // dependency order and renumber its owners to the part's own export indices.
    let mut by_part = HashMap::<usize, Vec<u32>>::new();
    for &owner in &import.owners {
      if let Some((part, new)) = indices[owner as usize] {
        by_part.entry(part).or_default().push(new);
      }
    }
    for (part, owners) in by_part {
      symbols[part].imports.push(parcel_core::ImportedSymbol {
        dep_index: import.dep_index,
        symbol: import.symbol.clone(),
        resolved: import.resolved.clone(),
        owners,
      });
    }
  }

  let mut parts = Vec::with_capacity(partitions.len());
  for (i, (body, mut symbols)) in bodies.into_iter().zip(symbols).enumerate() {
    let exports = &partitions[i];
    symbols
      .exports
      .extend(exports.iter().map(|&j| asset.symbols.exports[j].clone()));
    let ast = Ast {
      program: swc_core::ecma::ast::Module {
        span: ast.program.span,
        body,
        shebang: None,
      },
      globals: ast.globals.clone(),
      source_map: ast.source_map.clone(),
      comments: Default::default(),
      global_mark: ast.global_mark,
      unresolved_mark: ast.unresolved_mark,
    };
    let content = JsContent {
      output: JsOutput::Ast {
        ast,
        input_source_map: input_source_map.clone(),
      },
      source_size: sizes[i],
      function_groups: None,
      used_esm_helpers: content.used_esm_helpers,
      esm_prologue_len: content.esm_prologue_len,
      directives: Vec::new(),
      shebang: None,
      rsc_runtime_dep: None,
      needs_dirname: content.needs_dirname,
      needs_filename: content.needs_filename,
      react_refresh: false,
    };
    parts.push(Asset {
      loc: asset.loc.clone(),
      ty: asset.ty.clone(),
      target: asset.target.clone(),
      pipeline: asset.pipeline.clone(),
      bundle_behavior: asset.bundle_behavior,
      flags: asset.flags - AssetFlags::SIDE_EFFECTS,
      unique_key: Some(format!("{:?}:exports:{exports:?}", asset.unique_key).into()),
      content: Arc::new(content),
      dependencies: asset.dependencies.clone(),
      tags: asset.tags.clone(),
      symbols,
    });
  }
  Some(parts)
}
