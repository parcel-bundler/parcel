//! JavaScript module analysis shared by the bundler and packager.

pub use crate::transformer::DeclarationGraph;
use crate::{JsContent, JsOutput, transformer::Ast};
use parcel_core::{
  Asset, AssetFlags, AssetGraph, AssetIndex, AssetNode, AssetNodeIndex, AssetSymbols,
  BundleBehavior, Dependency, DependencyFlags, DependencyResolution, Environment, EnvironmentFlags,
  ImportType, ImportedSymbol, LocalSymbol, Priority, SourceType, SpecifierType, SymbolName,
  SymbolResolution,
};
use std::{
  collections::{HashMap, HashSet},
  sync::Arc,
};
use swc_core::common::Spanned;
use swc_core::ecma::ast::*;
use swc_core::{
  common::{DUMMY_SP, GLOBALS},
  quote,
};

/// Whether a server import of this asset produces a React client reference.
pub fn is_client_component(asset: &Asset) -> bool {
  asset.target.environment == Environment::ReactClient
    && asset
      .content
      .downcast_ref::<JsContent>()
      .is_some_and(|content| {
        content.directives.iter().any(|d| d == "use client")
          && !content.directives.iter().any(|d| d == "use client-entry")
      })
}

/// The synchronous edges followed when collecting the files a React client
/// reference must load. Keep placement and packaging on the same traversal.
pub fn client_dependencies<'a>(
  graph: &'a AssetGraph,
  asset: &'a Asset,
) -> impl Iterator<Item = AssetIndex> + 'a {
  graph
    .resolved_dependencies_with_indices(asset)
    .filter_map(move |(index, resolved)| {
      let dep = &asset.dependencies[index];
      let target = graph.asset(resolved);
      (dep.priority == Priority::Sync
        && dep.bundle_behavior == BundleBehavior::None
        && target.bundle_behavior == BundleBehavior::None
        && target.target.environment == Environment::ReactClient)
        .then_some(resolved)
    })
}

/// Return the declaration graph only when the module can be partitioned.
/// Only static consumers of individual bindings can bypass the original module.
pub fn declaration_graph(asset: &Asset) -> Option<&DeclarationGraph> {
  let content = asset.content.downcast_ref::<JsContent>()?;
  let graph = content.declaration_graph.as_ref()?;
  let symbols = &asset.symbols;
  if symbols.used_namespace
    || symbols.exports_object_used
    || symbols.exports.len() != graph.exports.len()
    || symbols.imports.len()
      != graph.import_users.len() + usize::from(content.rsc_runtime_dep.is_some())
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
    || content.rsc_runtime_dep.is_some_and(|runtime| {
      symbols
        .imports
        .last()
        .is_none_or(|i| i.dep_index != runtime || i.symbol != SymbolName::Namespace)
    })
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
      let is_dynamic_import =
        dep.specifier_type == SpecifierType::Esm && dep.priority == Priority::Lazy;
      !(dep.is_static_import() || is_dynamic_import)
        || !matches!(dep.resolution, parcel_core::DependencyResolution::Asset(_))
    })
  {
    return None;
  }
  Some(graph)
}

/// Whether an imported symbol is of `dep`. Each `import()` of a file is a dependency, with the same
/// placeholder.
fn is_same_import(asset: &Asset, import: &ImportedSymbol, dep: &Dependency) -> bool {
  asset.dependencies[import.dep_index as usize].placeholder == dep.placeholder
}

fn binding(item: &ModuleItem) -> Option<&Ident> {
  match item {
    ModuleItem::Stmt(Stmt::Decl(Decl::Class(c))) => Some(&c.ident),
    ModuleItem::Stmt(Stmt::Decl(Decl::Fn(f))) => Some(&f.ident),
    ModuleItem::Stmt(Stmt::Decl(Decl::Var(v))) => Some(&v.decls[0].name.as_ident()?.id),
    _ => None,
  }
}

/// Each live declaration belongs to exactly one part. A part with no public
/// exports provides shared private bindings to other parts of the same module.
#[derive(Default)]
pub struct Part {
  pub initializes: bool,
  pub exports: Vec<usize>,
  pub declarations: Vec<usize>,
}

struct Body {
  items: Vec<ModuleItem>,
  symbols: AssetSymbols,
  dependencies: Vec<Dependency>,
  // One static dependency per other part, even when several bindings cross it.
  links: HashMap<AssetIndex, (u32, Ident)>,
  bindings: Vec<ModuleItem>,
  exported: Vec<usize>,
  node: Option<AssetNodeIndex>,
}

/// Materialize the parts, falling back if the ESM prologue has an unexpected shape.
pub fn module_parts(
  asset: &Asset,
  partitions: &[Part],
  indices: &[AssetIndex],
  first_node: usize,
) -> Option<(Vec<Asset>, Vec<AssetNode>)> {
  let content = asset.content.downcast_ref::<JsContent>()?;
  let graph = content.declaration_graph.as_ref()?;
  let JsOutput::Ast {
    ast,
    input_source_map,
  } = &content.output
  else {
    return None;
  };
  let (prologue, declarations) = ast.program.body.split_at(content.esm_prologue_len);
  // Omit the original call to the ESM getter helper. These bindings are
  // immutable and the module is acyclic, so we can publish each value once
  // after initialization. A getter could have a function inlined into it
  // during compression, producing a different identity on every read.
  let [flag, ModuleItem::Stmt(Stmt::Expr(stmt)), requires @ ..] = prologue else {
    return None;
  };
  let Expr::Call(call) = &*stmt.expr else {
    return None;
  };
  let Expr::Object(getters) = &*call.args.get(1)?.expr else {
    return None;
  };
  if getters.props.len() != graph.exports.len() {
    // E.g. __proto__ is defined separately.
    return None;
  }
  let exports = &*call.args.first()?.expr;
  let initialization = partitions.iter().position(|p| p.initializes);

  let mut owners = vec![None; declarations.len()];
  for (part, partition) in partitions.iter().enumerate() {
    for &decl in &partition.declarations {
      owners[decl] = Some(part);
    }
  }
  // Only the parts containing an `import()` depend on what it loads. Otherwise the others would
  // also count as loading it, without having loaded what these did. One without symbols is unused.
  let dep_indices: Vec<Vec<Option<u32>>> = (0..partitions.len())
    .map(|part| {
      let mut next = 0;
      (asset.dependencies.iter())
        .map(|dep| {
          let is_used = dep.priority != Priority::Lazy
            || (asset.symbols.imports.iter().zip(&graph.import_users)).any(|(import, users)| {
              is_same_import(asset, import, dep)
                && users
                  .iter()
                  .any(|&decl| owners[decl as usize] == Some(part))
            });
          is_used.then(|| {
            next += 1;
            next - 1
          })
        })
        .collect()
    })
    .collect();
  let import = |part: usize, import: &ImportedSymbol| {
    Some(ImportedSymbol {
      dep_index: dep_indices[part][import.dep_index as usize]?,
      owners: Vec::new(),
      ..import.clone()
    })
  };

  let mut bodies: Vec<_> = partitions
    .iter()
    .enumerate()
    .map(|(part, partition)| {
      let dependencies = (asset.dependencies.iter())
        .zip(&dep_indices[part])
        .filter(|(_, index)| index.is_some())
        .map(|(dep, _)| {
          let mut dep = dep.clone();
          // The initialization part evaluates effectful dependencies in source order.
          if !partition.initializes && dep.priority == Priority::Sync {
            dep.flags.remove(DependencyFlags::SIDE_EFFECTS);
          }
          dep
        })
        .collect();
      let mut symbols = AssetSymbols::default();
      if content.rsc_runtime_dep.is_some() {
        // The injected runtime is a packaging dependency of every RSC part.
        symbols
          .imports
          .extend(import(part, asset.symbols.imports.last().unwrap()));
      }
      Body {
        items: vec![flag.clone()],
        symbols,
        dependencies,
        links: HashMap::new(),
        bindings: Vec::new(),
        exported: Vec::new(),
        node: None,
      }
    })
    .collect();
  let mut names = HashSet::new();
  let mut exposed = vec![None; declarations.len()];
  for (part, partition) in partitions.iter().enumerate() {
    for &i in &partition.exports {
      let export = &asset.symbols.exports[i];
      names.insert(export.exported.as_str());
      bodies[part].exported.push(graph.exports[i] as usize);
      let exports = &mut bodies[part].symbols.exports;
      exposed[graph.exports[i] as usize] = Some(exports.len() as u32);
      exports.push(export.clone());
    }
  }
  // Keep an external binding only where it is read, even if the reading
  // declaration was moved to a private part. The parts are already tree shaken.
  for (imported, users) in asset.symbols.imports.iter().zip(&graph.import_users) {
    let mut seen = HashSet::new();
    for &user in users {
      if let Some(part) = owners[user as usize]
        && seen.insert(part)
      {
        bodies[part].symbols.imports.extend(import(part, imported));
      }
    }
  }

  let mut providers = Vec::new();
  GLOBALS.set(&ast.globals, || {
    for (part, partition) in partitions.iter().enumerate() {
      // Evaluate the original module first, even when this part doesn't read
      // any of its bindings. Reuse this link for any such reads below.
      if let Some(init) = initialization
        && init != part
      {
        let node = *bodies[init].node.get_or_insert_with(|| {
          providers.push(init);
          AssetNodeIndex::from_index(first_node + providers.len() - 1)
        });
        let body = &mut bodies[part];
        let (dep, _) = body.require(asset, ast.unresolved_mark, node, indices[init]);
        body.dependencies[dep as usize]
          .flags
          .insert(DependencyFlags::SIDE_EFFECTS);
      }
      bodies[part].items.extend_from_slice(requires);
      let mut imported = HashSet::new();
      for &decl in &partition.declarations {
        for &dep in &graph.dependencies[decl] {
          let dep = dep as usize;
          let provider = owners[dep]?;
          if provider == part || !imported.insert(dep) {
            continue;
          }
          let binding = binding(&declarations[dep])?.clone();
          let body = &mut bodies[provider];
          let export = match exposed[dep] {
            Some(export) => export,
            None => {
              let export = body.expose(dep, &names);
              exposed[dep] = Some(export);
              export
            }
          };
          let symbol = body.symbols.exports[export as usize].exported.clone();
          let node = *body.node.get_or_insert_with(|| {
            let node = AssetNodeIndex::from_index(first_node + providers.len());
            providers.push(provider);
            node
          });
          let provider = indices[provider];
          bodies[part].import(
            asset,
            ast.unresolved_mark,
            binding,
            node,
            SymbolResolution::Export {
              asset_index: provider,
              export_index: export,
              name: symbol,
            },
          );
        }
      }
      bodies[part].symbols.imports.sort_by_key(|i| i.dep_index);
    }
    Some(())
  })?;

  let mut parts = Vec::with_capacity(partitions.len());
  for (part, (partition, body)) in partitions.iter().zip(bodies).enumerate() {
    let Body {
      items: mut body,
      bindings,
      exported,
      symbols,
      dependencies,
      ..
    } = body;
    let esm_prologue_len = body.len();
    // Read cross-part bindings after any asynchronous imports have settled.
    body.extend(bindings);
    let mut source_size = 0;
    for &i in &partition.declarations {
      let decl = &declarations[i];
      let span = decl.span();
      source_size += span.hi.0.saturating_sub(span.lo.0) as usize;
      body.push(decl.clone());
    }
    for (symbol, decl) in symbols.exports.iter().zip(exported) {
      let local = binding(&declarations[decl])?.clone();
      let key = Expr::Lit(Lit::Str(symbol.exported.as_str().into()));
      body.push(ModuleItem::Stmt(quote!("$exports[$key] = $local;" as Stmt,
        exports: Expr = exports.clone(), key: Expr = key, local: Ident = local)));
    }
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
      source_size,
      declaration_graph: None,
      used_esm_helpers: content.used_esm_helpers,
      esm_prologue_len,
      directives: Vec::new(),
      shebang: None,
      rsc_runtime_dep: (content.rsc_runtime_dep).and_then(|dep| dep_indices[part][dep as usize]),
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
      flags: AssetFlags::SPLIT_PART
        | if partition.initializes {
          asset.flags | AssetFlags::HAS_SPLIT_IMPORTS
        } else {
          asset.flags - AssetFlags::SIDE_EFFECTS
        },
      unique_key: if partition.initializes {
        asset.unique_key.clone()
      } else {
        Some(format!("{:?}:decls:{:?}", asset.unique_key, partition.declarations).into())
      },
      content: Arc::new(content),
      dependencies,
      tags: asset.tags.clone(),
      symbols,
    });
  }
  let nodes = providers
    .into_iter()
    .map(|i| AssetNode::from_asset(indices[i], &parts[i]))
    .collect();
  Some((parts, nodes))
}

impl Body {
  /// Expose a private binding only to other parts. The source namespace is
  /// never observable for a split module.
  fn expose(&mut self, decl: usize, public: &HashSet<&str>) -> u32 {
    let mut name = format!("$local${decl}");
    while public.contains(name.as_str()) {
      name.push('$');
    }
    let export = self.symbols.exports.len() as u32;
    self.symbols.exports.push(LocalSymbol {
      exported: SymbolName::from(name.as_str()),
      requested: true,
      self_referenced: false,
    });
    self.exported.push(decl);
    export
  }

  fn require(
    &mut self,
    asset: &Asset,
    unresolved_mark: swc_core::common::Mark,
    node: AssetNodeIndex,
    provider: AssetIndex,
  ) -> (u32, Ident) {
    self
      .links
      .entry(provider)
      .or_insert_with(|| {
        let index = self.dependencies.len() as u32;
        self.dependencies.push(Dependency {
          specifier: format!("\0parcel:part:{}", provider.index()).into(),
          specifier_type: SpecifierType::Esm,
          priority: Priority::Sync,
          bundle_behavior: BundleBehavior::None,
          import_type: ImportType::JavaScript,
          flags: DependencyFlags::empty(),
          target: asset.target.clone(),
          loc: None,
          placeholder: None,
          resolve_from: None,
          range: None,
          conditions: Default::default(),
          concurrent_group: 0,
          resolution: DependencyResolution::Asset(node),
        });
        let specifier = &self.dependencies[index as usize].specifier;
        let require = Expr::Call(crate::transformer::utils::create_require(
          specifier.as_ref().into(),
          unresolved_mark,
        ));
        let namespace = Ident::new_private("$part".into(), DUMMY_SP);
        self
          .items
          .push(ModuleItem::Stmt(quote!("var $ns = $require;" as Stmt,
        ns: Ident = namespace.clone(), require: Expr = require)));
        (index, namespace)
      })
      .clone()
  }

  fn import(
    &mut self,
    asset: &Asset,
    unresolved_mark: swc_core::common::Mark,
    binding: Ident,
    node: AssetNodeIndex,
    resolved: SymbolResolution,
  ) {
    let provider = resolved.asset_index().unwrap();
    let symbol = resolved.name().unwrap();
    let (dep_index, namespace) = self.require(asset, unresolved_mark, node, provider);
    // Binding the value locally preserves shorthand properties, lexical
    // shadowing and the receiver of direct calls.
    let key = Expr::Lit(Lit::Str(symbol.as_str().into()));
    self.bindings.push(ModuleItem::Stmt(
      quote!("var $binding = $ns[$key];" as Stmt,
      binding: Ident = binding, ns: Ident = namespace, key: Expr = key),
    ));
    self.symbols.imports.push(ImportedSymbol {
      dep_index,
      symbol: symbol.clone(),
      owners: Vec::new(),
      resolved,
    });
  }
}
