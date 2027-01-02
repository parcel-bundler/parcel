use std::collections::{HashMap, HashSet};

use parcel_core::{
  AssetFlags, AssetSymbols, ImportedSymbol, IndirectSymbol, LocalReference, LocalSymbol,
  StarSymbol, SymbolName, SymbolResolution,
};

use swc_core::{
  common::{DUMMY_SP, Mark, Span, SyntaxContext, comments::Comments},
  ecma::{
    ast::*,
    atoms::Atom as JsWord,
    utils::stack_size::maybe_grow_default,
    visit::{Visit, VisitWith, noop_visit_type},
  },
};

use crate::transformer::{
  id,
  utils::{
    Bailout, BailoutReason, is_unresolved, match_export_name, match_export_name_ident,
    match_import, match_member_expr, match_property_name, match_require,
  },
};

macro_rules! collect_visit_fn {
  ($name:ident, $type:ident) => {
    fn $name(&mut self, node: &$type) {
      let in_module_this = self.in_module_this;
      let in_function = self.in_function;
      self.in_module_this = false;
      self.in_function = true;
      node.visit_children_with(self);
      self.in_module_this = in_module_this;
      self.in_function = in_function;
    }
  };
}

/// How a CommonJS module or dynamic import is loaded.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum ImportKind {
  Require,
  DynamicImport,
}

#[derive(Debug)]
pub struct Import {
  pub source: JsWord,
  pub specifier: JsWord,
  pub span: Span,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Export {
  pub source: Option<JsWord>,
  pub specifier: JsWord,
  pub span: Span,
  pub is_esm: bool,
}

/// A static import or top-level declaration, whose references `Collect::owned` records.
#[derive(Debug)]
struct Owned {
  /// The declaration's index, if this is a local binding (see `Collect::declarations`).
  declaration: Option<u32>,
  references: References,
}

/// Where an import or top-level declaration is referenced.
#[derive(Debug)]
enum References {
  /// Only in the body of these top-level declarations, by index into `Collect::declarations`. Empty if
  /// it isn't referenced.
  Declarations(Vec<u32>),
  /// A write to the binding or a use outside the statements we can partition.
  Elsewhere,
}

pub struct Collect {
  pub unresolved_mark: Mark,
  pub ignore_mark: Mark,
  pub static_cjs_exports: bool,
  pub has_cjs_exports: bool,
  pub is_esm: bool,
  pub should_wrap: bool,
  /// local variable binding -> descriptor
  pub imports: HashMap<Id, Import>,
  /// exported name -> descriptor
  pub exports: HashMap<JsWord, Export>,
  /// source of the export-all --> location
  pub exports_all: HashMap<JsWord, Span>,
  /// Referenced bindings, filtered to `imports` in `into_symbols`. These, `non_static_access`
  /// and `static_access` are recorded for every binding because a reference can be visited before
  /// the import that declares it, e.g. in a function declared above `const ns = await import()`.
  pub used_imports: HashSet<Id>,
  pub non_static_access: HashMap<Id, Vec<Span>>,
  /// binding -> statically accessed properties, e.g. `ns.foo`
  pub static_access: HashMap<Id, Vec<(JsWord, Span)>>,
  /// (source, property) of static accesses of requires that aren't bound to a variable, e.g.
  /// `require('foo').bar`
  pub static_require_access: Vec<(JsWord, JsWord, Span)>,
  /// Sources whose whole namespace may be used, and where, for `import()`.
  non_static_requires: HashMap<JsWord, References>,
  /// Exports the module reads from its own exports object (e.g. `exports.foo`), with the export
  /// whose function the read is in, if the read only happens when that export is used.
  pub self_references: Vec<(JsWord, Option<JsWord>)>,
  /// Whether to find the exports whose declarations are the only code using each import (see
  /// `ImportedSymbol::owners`), which tree shaking removes when the exports aren't requested.
  find_import_owners: bool,
  pub bailouts: Option<Vec<Bailout>>,
  /// The static imports and top-level declarations, and where each is referenced (see
  /// `find_import_owners`).
  owned: HashMap<Id, Owned>,
  /// Statements in lowered order. Expressions have no binding but still use imports.
  declarations: Vec<Option<Id>>,
  /// Statements that must run whenever the module is evaluated.
  initialization: Vec<u32>,
  /// Variables whose initializers run when the module is evaluated, but have no side effects.
  /// Some may turn out to have to run (see `initialization`).
  pure_initializers: Vec<u32>,
  /// Local PURE callees and the initializers that invoke them.
  pure_calls: HashMap<u32, Vec<u32>>,
  /// The top-level declaration being visited (see `owned`).
  declaration: Option<u32>,
  /// The export whose function is being visited (see `self_references`).
  export_owner: Option<JsWord>,
  /// Whether the next member expression visited is the target of an assignment, which assigns
  /// rather than reads it.
  in_assign_target: bool,
  in_module_this: bool,
  in_top_level: bool,
  in_export_decl: bool,
  in_function: bool,
  in_class: bool,
  is_module: bool,
}

impl Collect {
  pub fn new(
    unresolved_mark: Mark,
    ignore_mark: Mark,
    trace_bailouts: bool,
    is_module: bool,
  ) -> Self {
    Collect {
      unresolved_mark,
      ignore_mark,
      is_module,
      static_cjs_exports: true,
      has_cjs_exports: false,
      is_esm: false,
      should_wrap: false,
      imports: HashMap::new(),
      exports: HashMap::new(),
      exports_all: HashMap::new(),
      used_imports: HashSet::new(),
      non_static_access: HashMap::new(),
      static_access: HashMap::new(),
      static_require_access: Vec::new(),
      non_static_requires: HashMap::new(),
      self_references: Vec::new(),
      find_import_owners: false,
      owned: HashMap::new(),
      declarations: Vec::new(),
      initialization: Vec::new(),
      pure_initializers: Vec::new(),
      pure_calls: HashMap::new(),
      declaration: None,
      export_owner: None,
      in_assign_target: false,
      in_module_this: true,
      in_top_level: true,
      in_export_decl: false,
      in_function: false,
      in_class: false,
      bailouts: if trace_bailouts { Some(vec![]) } else { None },
    }
  }
}

impl Collect {
  /// Whether the module's imports and exports could be statically analyzed.
  pub fn is_static(&self) -> bool {
    self.static_cjs_exports && !self.should_wrap
  }

  /// Flags describing how the module exports its symbols.
  pub fn asset_flags(&self) -> AssetFlags {
    let mut flags = AssetFlags::empty();
    flags.set(AssetFlags::HAS_CJS_EXPORTS, self.has_cjs_exports);
    flags.set(AssetFlags::SHOULD_WRAP, self.should_wrap);
    flags.set(AssetFlags::IS_ESM, self.is_esm);
    flags.set(AssetFlags::STATIC_EXPORTS, self.static_cjs_exports);
    flags
  }

  #[cfg(test)]
  pub fn into_symbols(self, dep_index: impl Fn(&JsWord) -> u32) -> AssetSymbols {
    self.into_symbols_and_graph(dep_index, &[]).0
  }

  /// The module's symbols, the dependencies between movable declarations, and the initializers to
  /// remove along with the exports that use them.
  /// `dep_index` returns the index of the dependency an import source refers to.
  pub fn into_symbols_and_graph(
    self,
    dep_index: impl Fn(&JsWord) -> u32,
    body: &[ModuleItem],
  ) -> (
    AssetSymbols,
    Option<Box<DeclarationGraph>>,
    Vec<PureInitializer>,
  ) {
    // Exports are only removed from static ES modules.
    let find_import_owners =
      self.find_import_owners && self.is_esm && !self.has_cjs_exports && self.is_static();
    let Collect {
      imports,
      used_imports,
      exports,
      exports_all,
      non_static_access,
      static_access,
      static_require_access,
      non_static_requires,
      self_references,
      owned,
      declarations,
      mut initialization,
      pure_initializers,
      has_cjs_exports,
      ..
    } = self;
    let mut symbols = AssetSymbols::default();

    // A namespace import, require or dynamic import that is only accessed statically (e.g.
    // `ns.foo`) imports just the accessed properties. Any other usage, e.g. a computed access,
    // passing the namespace around or re-assigning the binding, observes the whole namespace.
    // Each with the binding it is imported as, if any, and the properties read from that binding
    // if that's all it is used for (see `ImportedSymbol::members`).
    type Imported<'a> = (
      Span,
      &'a JsWord,
      &'a JsWord,
      &'a JsWord,
      Option<&'a Id>,
      Option<Box<[SymbolName]>>,
    );
    let mut imported: Vec<Imported> = Vec::new();
    let mut has_unused_dynamic_import = false;
    for (local, import) in &imports {
      if !used_imports.contains(local) {
        // It still loads the module, but has no symbol to say where. Static imports have no users.
        has_unused_dynamic_import |= (owned.get(local))
          .is_some_and(|o| matches!(&o.references, References::Declarations(d) if !d.is_empty()));
        continue;
      }

      if import.specifier == "*"
        && !non_static_access.contains_key(local)
        && let Some(accesses) = static_access.get(local)
      {
        let mut seen = HashSet::new();
        for (name, span) in accesses {
          if seen.insert(name) {
            imported.push((*span, name, &import.source, name, Some(local), None));
          }
        }
      } else {
        // The same for a named import, which may turn out to be a namespace re-exported by name,
        // e.g. `import {z} from 'zod'` where zod does `import * as z from './z'; export {z}`.
        let members = if non_static_access.contains_key(local) {
          None
        } else {
          static_access.get(local).map(|accesses| {
            let mut seen = HashSet::new();
            accesses
              .iter()
              .filter(|(name, _)| seen.insert(name))
              .map(|(name, _)| SymbolName::from(name.as_str()))
              .collect()
          })
        };
        imported.push((
          import.span,
          &local.0,
          &import.source,
          &import.specifier,
          Some(local),
          members,
        ));
      }
    }

    let mut seen = HashSet::new();
    for (source, name, span) in &static_require_access {
      if seen.insert((source, name)) {
        imported.push((*span, name, source, name, None, None));
      }
    }

    // The collect maps are HashMaps, so sort by source location to keep symbol
    // order deterministic across builds (it flows into asset symbols and output).
    imported.sort_by(|(a_span, a_name, ..), (b_span, b_name, ..)| {
      (a_span.lo, a_name).cmp(&(b_span.lo, b_name))
    });
    let mut import_locals = Vec::new();
    symbols.imports = imported
      .into_iter()
      .map(|(_, _, source, symbol, local, members)| {
        import_locals.push(local);
        ImportedSymbol {
          dep_index: dep_index(source),
          symbol: SymbolName::from(symbol.as_str()),
          resolved: SymbolResolution::None,
          owners: Vec::new(),
          members,
        }
      })
      .collect();

    let mut exports: Vec<_> = exports.into_iter().collect();
    exports.sort_by(|(a_exported, a), (b_exported, b)| {
      (a.span.lo, a_exported).cmp(&(b.span.lo, b_exported))
    });
    // The index of each of the module's own exports, by name.
    let mut export_indices: HashMap<JsWord, u32> = HashMap::new();
    // The exports each top-level declaration is exported as.
    let mut declaration_indices: HashMap<&JsWord, usize> = HashMap::new();
    let mut has_ambiguous_exports = false;
    for (index, id) in declarations.iter().enumerate() {
      if let Some(id) = id
        && let Some(other) = declaration_indices.insert(&id.0, index)
      {
        // The module also declares the name of a generated variable (see `declare_default_export`).
        // Exports only have names, so either may be the one exported. Keep both.
        has_ambiguous_exports = true;
        initialization.extend([other as u32, index as u32]);
      }
    }
    let mut declaration_exports: Vec<Vec<u32>> = vec![Vec::new(); declarations.len()];
    for (exported_name, export) in exports {
      let exported = SymbolName::from(exported_name.as_str());
      if export.source.is_none() {
        let index = symbols.exports.len() as u32;
        if let Some(&decl) = declaration_indices.get(&export.specifier) {
          declaration_exports[decl].push(index);
        }
        export_indices.insert(exported_name, index);
      }
      match export.source {
        Some(source) => symbols.indirect.push(IndirectSymbol {
          exported,
          dep_index: dep_index(&source),
          imported: SymbolName::from(export.specifier.as_str()),
          requested: false,
        }),
        None => symbols.exports.push(LocalSymbol {
          exported,
          requested: false,
          self_referenced: false,
        }),
      }
    }

    let mut local_references = Vec::new();
    for (name, owner) in &self_references {
      let Some(&to) = export_indices.get(name) else {
        continue;
      };
      match owner.as_ref().and_then(|owner| export_indices.get(owner)) {
        Some(&from) if from != to => local_references.push(LocalReference { from, to }),
        Some(_) => {}
        None => symbols.exports[to as usize].self_referenced = true,
      }
    }

    // An import read only by movable declarations is needed exactly when
    // an export using one of those declarations is requested.
    let mut graph = None;
    let mut owned_initializers = Vec::new();
    if find_import_owners {
      if symbols.exports.len() > 1
        && !has_ambiguous_exports
        && symbols.indirect.is_empty()
        && exports_all.is_empty()
        && !has_unused_dynamic_import
        && !owned
          .values()
          .any(|o| matches!(o.references, References::Elsewhere))
      {
        graph = declaration_graph(
          body,
          &declarations,
          &declaration_exports,
          symbols.exports.len(),
        );
      }
      let (owners, dependencies) =
        declaration_owners(&owned, &declarations, declaration_exports, &initialization);
      if let Some(graph) = &mut graph {
        graph.dependencies = dependencies;
        graph.initialization = initialization;
      }
      owned_initializers = pure_initializers
        .into_iter()
        .filter_map(|decl| {
          Some(PureInitializer {
            binding: declarations[decl as usize].clone()?,
            owners: owners[decl as usize].clone()?,
          })
        })
        .collect();
      let mut needed = Vec::with_capacity(symbols.imports.len());
      for (import, local) in symbols.imports.iter_mut().zip(import_locals) {
        let using = match local.and_then(|local| owned.get(local)) {
          Some(Owned {
            references: References::Declarations(using),
            ..
          }) if !using.is_empty() => using,
          _ => {
            graph = None;
            needed.push(true);
            continue;
          }
        };
        let mut import_owners = Vec::new();
        let owned_by_declarations = using.iter().all(|&decl| match &owners[decl as usize] {
          Some(owners) => {
            import_owners.extend_from_slice(owners);
            true
          }
          None => false,
        });
        if (!owned_by_declarations || !import_owners.is_empty())
          && let Some(graph) = &mut graph
        {
          graph.import_users.push(using.clone());
        }
        if owned_by_declarations {
          import_owners.sort_unstable();
          import_owners.dedup();
          needed.push(!import_owners.is_empty());
          import.owners = import_owners;
        } else {
          needed.push(true);
        }
      }
      let mut needed = needed.into_iter();
      symbols.imports.retain(|_| needed.next().unwrap());
    }

    local_references.sort_by_key(|reference| (reference.from, reference.to));
    local_references.dedup();
    symbols.local_references = local_references;

    // Add * symbol if there are any CJS exports so that unknown symbols don't cause errors (e.g. default interop).
    if has_cjs_exports {
      symbols.exports.push(LocalSymbol {
        exported: SymbolName::Namespace,
        requested: false,
        self_referenced: false,
      });
    }

    let mut exports_all: Vec<_> = exports_all.into_iter().collect();
    exports_all.sort_by(|(a_source, a), (b_source, b)| (a.lo, a_source).cmp(&(b.lo, b_source)));
    symbols.star = exports_all
      .into_iter()
      .map(|(source, _)| StarSymbol {
        dep_index: dep_index(&source),
        requested: false,
      })
      .collect();

    // Unknown require or dynamic import usage must retain the full namespace because any export
    // could be observed at runtime.
    let mut non_static_requires: Vec<_> = non_static_requires.into_iter().collect();
    non_static_requires.sort_by(|(a, _), (b, _)| a.cmp(b));
    for (source, references) in non_static_requires {
      let index = import_namespace(&mut symbols, dep_index(&source));
      // It may also be imported by a declaration that only some exports need.
      symbols.imports[index].owners.clear();
      match (&mut graph, references) {
        (Some(graph), References::Declarations(users)) => {
          graph
            .import_users
            .resize_with(symbols.imports.len(), Vec::new);
          graph.import_users[index].extend(users);
        }
        _ => graph = None,
      }
    }

    if let Some(graph) = &mut graph
      && !symbols.imports.is_sorted_by_key(|i| i.dep_index)
    {
      // asset_symbols sorts the imports by dependency after collecting them.
      let mut users = std::mem::take(&mut graph.import_users)
        .into_iter()
        .zip(&symbols.imports)
        .collect::<Vec<_>>();
      users.sort_by_key(|(_, import)| import.dep_index);
      graph.import_users = users.into_iter().map(|(users, _)| users).collect();
    }

    (symbols, graph, owned_initializers)
  }
}

/// Imports the namespace of a dependency, unless it is already imported. Returns the import's index.
pub fn import_namespace(symbols: &mut AssetSymbols, dep_index: u32) -> usize {
  let existing = (symbols.imports.iter())
    .position(|symbol| symbol.dep_index == dep_index && symbol.symbol == SymbolName::Namespace);
  existing.unwrap_or_else(|| {
    symbols.imports.push(ImportedSymbol {
      dep_index,
      symbol: SymbolName::Namespace,
      resolved: SymbolResolution::None,
      owners: Vec::new(),
      members: None,
    });
    symbols.imports.len() - 1
  })
}

impl Visit for Collect {
  fn visit_module(&mut self, node: &Module) {
    self.in_module_this = true;
    self.in_top_level = true;
    self.in_function = false;
    // Visit all imports first so that all imports are known when visiting the rest of the module
    for n in &node.body {
      if n.is_module_decl() {
        n.visit_with(self);
      }
    }
    // Top-level expressions have no binding to look up, so match them in source order.
    let mut next = 0;
    for n in &node.body {
      if !n.is_module_decl() {
        if self.find_import_owners && matches!(n, ModuleItem::Stmt(Stmt::Expr(_))) {
          while self.declarations[next].is_some() {
            next += 1;
          }
          self.declaration = Some(next as u32);
          next += 1;
        }
        n.visit_with(self);
        self.declaration = None;
      }
    }
    self.in_module_this = false;

    if let Some(bailouts) = &mut self.bailouts {
      for (key, Import { specifier, .. }) in &self.imports {
        if specifier == "*" {
          if let Some(spans) = self.non_static_access.get(key) {
            for span in spans {
              bailouts.push(Bailout {
                span: *span,
                reason: BailoutReason::NonStaticAccess,
              })
            }
          }
        }
      }

      bailouts.sort_by_key(|bailout| bailout.span.lo);
    }
  }

  collect_visit_fn!(visit_function, Function);
  collect_visit_fn!(visit_getter_prop, GetterProp);
  collect_visit_fn!(visit_setter_prop, SetterProp);

  fn visit_arrow_expr(&mut self, node: &ArrowExpr) {
    let in_function = self.in_function;
    self.in_function = true;
    node.visit_children_with(self);
    self.in_function = in_function;
  }

  fn visit_module_item(&mut self, node: &ModuleItem) {
    match node {
      ModuleItem::ModuleDecl(_decl) => {
        self.is_esm = true;
      }
      ModuleItem::Stmt(stmt) => {
        match stmt {
          Stmt::Decl(decl) => {
            if let Decl::Var(_var) = decl {
              decl.visit_children_with(self);
              return;
            }
          }
          Stmt::Expr(expr) => {
            // Top-level require(). Do not traverse further so it is not marked as wrapped.
            if let Some(_source) = self.match_require(&expr.expr) {
              return;
            }

            // TODO: optimize `require('foo').bar` / `require('foo').bar()` as well
          }
          _ => {}
        }
      }
    }

    self.in_top_level = false;
    node.visit_children_with(self);
    self.in_top_level = true;
  }

  fn visit_import_decl(&mut self, node: &ImportDecl) {
    for specifier in &node.specifiers {
      match specifier {
        ImportSpecifier::Named(named) => {
          let imported = match &named.imported {
            Some(imported) => match_export_name(imported).0.clone(),
            None => named.local.sym.clone(),
          };
          self.imports.insert(
            id!(named.local),
            Import {
              source: node.src.value.to_string_lossy().into(),
              specifier: imported,
              span: named.span,
            },
          );
        }
        ImportSpecifier::Default(default) => {
          self.imports.insert(
            id!(default.local),
            Import {
              source: node.src.value.to_string_lossy().into(),
              specifier: "default".into(),
              span: default.span,
            },
          );
        }
        ImportSpecifier::Namespace(namespace) => {
          self.imports.insert(
            id!(namespace.local),
            Import {
              source: node.src.value.to_string_lossy().into(),
              specifier: "*".into(),
              span: namespace.span,
            },
          );
        }
      }
    }
  }

  fn visit_named_export(&mut self, node: &NamedExport) {
    for specifier in &node.specifiers {
      let source = node
        .src
        .as_ref()
        .map(|s| -> JsWord { s.value.to_string_lossy().into() });
      match specifier {
        ExportSpecifier::Named(named) => {
          let exported = match &named.exported {
            Some(exported) => match_export_name(exported),
            None => match_export_name(&named.orig),
          };
          let (source, specifier) = match source {
            // export {foo} from "xyz";
            // export {"a b"} from "xyz";
            // `orig` can be a string literal here, so read it as an export name.
            Some(source) => (Some(source), match_export_name(&named.orig).0),
            None => {
              // Without a source, `orig` is always an Ident.
              let orig = match_export_name_ident(&named.orig);
              if let Some(reexport) = self.imports.get(&id!(orig)) {
                // import {foo} from "xyz";
                // export {foo};
                (Some(reexport.source.clone()), reexport.specifier.clone())
              } else {
                (None, orig.sym.clone())
              }
            }
          };
          self.exports.insert(
            exported.0.clone(),
            Export {
              specifier,
              span: exported.1,
              source,
              is_esm: true,
            },
          );
        }
        ExportSpecifier::Default(default) => {
          self.exports.insert(
            default.exported.sym.clone(),
            Export {
              specifier: "default".into(),
              span: default.exported.span,
              source,
              is_esm: true,
            },
          );
        }
        ExportSpecifier::Namespace(namespace) => {
          self.exports.insert(
            match_export_name(&namespace.name).0,
            Export {
              specifier: "*".into(),
              span: namespace.span,
              source,
              is_esm: true,
            },
          );
        }
      }
    }
  }

  fn visit_export_decl(&mut self, node: &ExportDecl) {
    match &node.decl {
      Decl::Class(class) => {
        self.exports.insert(
          class.ident.sym.clone(),
          Export {
            specifier: class.ident.sym.clone(),
            span: class.ident.span,
            source: None,
            is_esm: true,
          },
        );
      }
      Decl::Fn(func) => {
        self.exports.insert(
          func.ident.sym.clone(),
          Export {
            specifier: func.ident.sym.clone(),
            span: func.ident.span,
            source: None,
            is_esm: true,
          },
        );
      }
      Decl::Var(var) => {
        for decl in &var.decls {
          self.in_export_decl = true;
          decl.name.visit_with(self);
          self.in_export_decl = false;

          self.visit_declarator(decl, |this| decl.init.visit_with(this));
        }
      }
      _ => {}
    }

    node.visit_children_with(self);
  }

  fn visit_export_default_decl(&mut self, node: &ExportDefaultDecl) {
    match &node.decl {
      DefaultDecl::Class(class) => {
        if let Some(ident) = &class.ident {
          self.exports.insert(
            "default".into(),
            Export {
              specifier: ident.sym.clone(),
              span: node.span,
              source: None,
              is_esm: true,
            },
          );
        } else {
          self.exports.insert(
            "default".into(),
            Export {
              specifier: "default".into(),
              span: node.span,
              source: None,
              is_esm: true,
            },
          );
        }
      }
      DefaultDecl::Fn(func) => {
        if let Some(ident) = &func.ident {
          self.exports.insert(
            "default".into(),
            Export {
              specifier: ident.sym.clone(),
              span: node.span,
              source: None,
              is_esm: true,
            },
          );
        } else {
          self.exports.insert(
            "default".into(),
            Export {
              specifier: "default".into(),
              span: node.span,
              source: None,
              is_esm: true,
            },
          );
        }
      }
      _ => {
        unreachable!("unsupported export default declaration");
      }
    };

    match &node.decl {
      DefaultDecl::Fn(function) => self.visit_declaration(&default_function_id(function), |this| {
        node.visit_children_with(this)
      }),
      DefaultDecl::Class(ClassExpr {
        ident: Some(name), ..
      }) => self.visit_declaration(&id!(name), |this| node.visit_children_with(this)),
      _ => node.visit_children_with(self),
    }
  }

  fn visit_export_default_expr(&mut self, node: &ExportDefaultExpr) {
    self.exports.insert(
      "default".into(),
      Export {
        specifier: "default".into(),
        span: node.span,
        source: None,
        is_esm: true,
      },
    );

    node.visit_children_with(self);
  }

  fn visit_export_all(&mut self, node: &ExportAll) {
    self
      .exports_all
      .insert(node.src.value.to_string_lossy().into(), node.span);
  }

  fn visit_return_stmt(&mut self, node: &ReturnStmt) {
    if !self.in_function {
      self.should_wrap = true;
      self.add_bailout(node.span, BailoutReason::TopLevelReturn);
    }

    node.visit_children_with(self)
  }

  fn visit_binding_ident(&mut self, node: &BindingIdent) {
    if self.in_export_decl {
      self.exports.insert(
        node.id.sym.clone(),
        Export {
          specifier: node.id.sym.clone(),
          span: node.id.span,
          source: None,
          is_esm: true,
        },
      );
    }
  }

  fn visit_assign_pat_prop(&mut self, node: &AssignPatProp) {
    if self.in_export_decl {
      self.exports.insert(
        node.key.sym.clone(),
        Export {
          specifier: node.key.sym.clone(),
          span: node.key.span,
          source: None,
          is_esm: true,
        },
      );
    }

    node.value.visit_with(self);
  }

  fn visit_member_expr(&mut self, node: &MemberExpr) {
    // if module.exports, ensure only assignment or static member expression
    // if exports, ensure only static member expression
    // if require, could be static access (handle in fold)

    let is_assign_target = std::mem::take(&mut self.in_assign_target);
    if match_member_expr(node, vec!["module", "exports"], self.unresolved_mark) {
      self.static_cjs_exports = false;
      self.has_cjs_exports = true;
      return;
    }

    if match_member_expr(node, vec!["module", "hot"], self.unresolved_mark) {
      return;
    }

    if match_member_expr(node, vec!["module", "require"], self.unresolved_mark) {
      return;
    }

    macro_rules! handle_export {
      () => {
        self.has_cjs_exports = true;
        if let Some((name, span)) = match_property_name(&node) {
          if !is_assign_target {
            self
              .self_references
              .push((name.clone(), self.export_owner.clone()));
          }
          self.exports.insert(
            name.clone(),
            Export {
              specifier: name,
              source: None,
              span: span,
              is_esm: false,
            },
          );
        } else {
          self.static_cjs_exports = false;
          self.add_bailout(node.span, BailoutReason::NonStaticExports);
        }
      };
    }

    match &*node.obj {
      Expr::Member(member) => {
        if match_member_expr(member, vec!["module", "exports"], self.unresolved_mark) {
          handle_export!();
          return;
        } else {
          member.visit_with(self);
        }
      }
      Expr::Ident(ident) => {
        if &*ident.sym == "exports" && is_unresolved(&ident, self.unresolved_mark) {
          handle_export!();
        } else if ident.sym == "module" && is_unresolved(&ident, self.unresolved_mark) {
          self.has_cjs_exports = true;
          self.static_cjs_exports = false;
          self.should_wrap = true;
          self.add_bailout(node.span, BailoutReason::FreeModule);
        } else if let Some((name, _)) = match_property_name(node) {
          self
            .static_access
            .entry(id!(ident))
            .or_default()
            .push((name, node.span));
        } else {
          self
            .non_static_access
            .entry(id!(ident))
            .or_default()
            .push(node.span);
        }
        self.add_reference(id!(ident));
        // Visit computed property keys so imported symbols used there are tracked.
        if let MemberProp::Computed(_) = &node.prop {
          node.prop.visit_with(self);
        }
        return;
      }
      Expr::Call(call) => {
        // `require('foo').bar` only imports `bar`.
        if let Some(source) = self.match_require(&node.obj)
          && let Some((name, _)) = match_property_name(node)
        {
          self.add_bailout(call.span, BailoutReason::NonTopLevelRequire);
          self.static_require_access.push((source, name, node.span));
          return;
        }
      }
      Expr::This(_this) => {
        if self.in_module_this {
          if !self.is_module {
            handle_export!();
          }
        } else if !self.in_class
          && let MemberProp::Ident(prop) = &node.prop
        {
          // A function called through a namespace (`ns.foo()`) gets the exports object as
          // `this`, so `this.bar` may read the export `bar`, which must be kept even though
          // nothing imports it. Names that aren't exports are ignored in `into_symbols`.
          self
            .self_references
            .push((prop.sym.clone(), self.export_owner.clone()));
        }
        // Visit computed property keys so imported symbols used there are tracked.
        if let MemberProp::Computed(_) = &node.prop {
          node.prop.visit_with(self);
        }
        return;
      }
      _ => {}
    }

    node.visit_children_with(self);
  }

  fn visit_unary_expr(&mut self, node: &UnaryExpr) {
    if node.op == UnaryOp::TypeOf {
      match &*node.arg {
        Expr::Ident(ident)
          if ident.sym == "module" && is_unresolved(&ident, self.unresolved_mark) =>
        {
          // Do nothing to avoid the ident visitor from marking the module as non-static.
        }
        _ => node.visit_children_with(self),
      }
    } else {
      node.visit_children_with(self);
    }
  }

  fn visit_expr(&mut self, node: &Expr) {
    // If we reached this visitor, this is a non-top-level require that isn't in a variable
    // declaration. We need to wrap the referenced module to preserve side effect ordering.
    // Any export of the required module could be observed.
    if let Some(source) = self.match_require(node) {
      self.add_non_static_import(source, ImportKind::Require);
      let span = match node {
        Expr::Call(c) => c.span,
        _ => unreachable!(),
      };
      self.add_bailout(span, BailoutReason::NonTopLevelRequire);
    }

    if let Some(source) = match_import(node) {
      self.add_non_static_import(source, ImportKind::DynamicImport);
      let span = match node {
        Expr::Call(c) => c.span,
        _ => unreachable!(),
      };
      self.add_bailout(span, BailoutReason::NonStaticDynamicImport);
    }

    match node {
      Expr::Ident(ident) => {
        // Bail if `module` or `exports` are accessed non-statically.
        let is_module = ident.sym == "module";
        let is_exports = &*ident.sym == "exports";
        if (is_module || is_exports) && is_unresolved(&ident, self.unresolved_mark) {
          self.has_cjs_exports = true;
          self.static_cjs_exports = false;
          if is_module {
            self.should_wrap = true;
            self.add_bailout(ident.span, BailoutReason::FreeModule);
          } else {
            self.add_bailout(ident.span, BailoutReason::FreeExports);
          }
        }

        self
          .non_static_access
          .entry(id!(ident))
          .or_default()
          .push(ident.span);

        self.add_reference(id!(ident));
      }
      _ => {
        maybe_grow_default(|| node.visit_children_with(self));
      }
    }
  }

  fn visit_ident(&mut self, node: &Ident) {
    // This visitor helps us identify used imports in cases like:
    //
    //   import { foo } from "bar";
    //   const baz = { foo };
    self.add_reference(id!(node));
  }

  fn visit_fn_decl(&mut self, node: &FnDecl) {
    self.visit_declaration(&id!(node.ident), |this| node.visit_children_with(this));
  }

  fn visit_class_decl(&mut self, node: &ClassDecl) {
    self.visit_declaration(&id!(node.ident), |this| node.visit_children_with(this));
  }

  fn visit_class(&mut self, class: &Class) {
    let in_module_this = self.in_module_this;
    let in_function = self.in_function;
    let in_class = self.in_class;

    self.in_module_this = false;
    self.in_function = true;
    self.in_class = true;

    class.visit_children_with(self);
    self.in_module_this = in_module_this;
    self.in_function = in_function;
    self.in_class = in_class;
  }

  fn visit_this_expr(&mut self, node: &ThisExpr) {
    if !self.is_module && self.in_module_this {
      self.has_cjs_exports = true;
      self.static_cjs_exports = false;
      self.add_bailout(node.span, BailoutReason::FreeExports);
    }
  }

  fn visit_expr_stmt(&mut self, node: &ExprStmt) {
    // Tree shaking replaces the assignment of an unused export with its value, which doesn't call
    // a function. So reads in a function assigned to an export only happen when it is used.
    if let Expr::Assign(assign) = &*node.expr
      && assign.op == AssignOp::Assign
      && matches!(assign.right.unwrap_parens(), Expr::Fn(_) | Expr::Arrow(_))
      && let Some(name) = self.assigned_export(assign)
    {
      let export_owner = self.export_owner.replace(name);
      node.visit_children_with(self);
      self.export_owner = export_owner;
    } else {
      node.visit_children_with(self);
    }
  }

  fn visit_update_expr(&mut self, node: &UpdateExpr) {
    if let Expr::Ident(id) = node.arg.unwrap_parens()
      && let Some(binding) = self.owned.get_mut(&id!(id))
    {
      binding.references = References::Elsewhere;
    }
    node.visit_children_with(self);
  }

  fn visit_assign_expr(&mut self, node: &AssignExpr) {
    // if rhs is a require, record static accesses
    // if lhs is `exports`, mark as CJS exports re-assigned
    // if lhs is `module.exports`
    // if lhs is `module.exports.XXX` or `exports.XXX`, record static export

    // Assigning an export isn't a read of it, unless the assignment also reads it (e.g. `+=`).
    self.in_assign_target = node.op == AssignOp::Assign
      && matches!(
        &node.left,
        AssignTarget::Simple(SimpleAssignTarget::Member(_))
      );
    node.left.visit_with(self);
    self.in_assign_target = false;
    node.right.visit_with(self);
    self.add_assigned(&node.left);

    if has_binding_identifier(&node.left, &"exports".into(), self.unresolved_mark) {
      // Must wrap for cases like
      // ```
      // function logExports() {
      //   console.log(exports);
      // }
      // exports.test = 2;
      // logExports();
      // exports = {test: 4};
      // logExports();
      // ```
      self.static_cjs_exports = false;
      self.has_cjs_exports = true;
      self.should_wrap = true;
      self.add_bailout(node.span, BailoutReason::ExportsReassignment);
    } else if has_binding_identifier(&node.left, &"module".into(), self.unresolved_mark) {
      // Same for `module`. If it is reassigned we can't correctly statically analyze.
      self.static_cjs_exports = false;
      self.has_cjs_exports = true;
      self.should_wrap = true;
      self.add_bailout(node.span, BailoutReason::ModuleReassignment);
    }
  }

  fn visit_var_declarator(&mut self, node: &VarDeclarator) {
    self.visit_declarator(node, |this| this.visit_var_declarator_children(node));
  }

  fn visit_prop(&mut self, node: &Prop) {
    // `{ns}` observes the whole namespace, like `{ns: ns}`.
    if let Prop::Shorthand(ident) = node {
      self
        .non_static_access
        .entry(id!(ident))
        .or_default()
        .push(ident.span);
    }

    node.visit_children_with(self);
  }

  fn visit_for_in_stmt(&mut self, node: &ForInStmt) {
    self.add_assigned(&node.left);
    node.visit_children_with(self);
  }

  fn visit_for_of_stmt(&mut self, node: &ForOfStmt) {
    self.add_assigned(&node.left);
    node.visit_children_with(self);
  }

  fn visit_call_expr(&mut self, node: &CallExpr) {
    if let Callee::Expr(expr) = &node.callee {
      match &**expr {
        Expr::Ident(ident) => {
          if ident.sym == "eval" && is_unresolved(&ident, self.unresolved_mark) {
            self.should_wrap = true;
            self.add_bailout(node.span, BailoutReason::Eval);
          }
        }
        Expr::Member(member) => {
          // import('foo').then(foo => ...);
          if let Some(source) = match_import(&member.obj) {
            if match_property_name(member).map_or(false, |f| &*f.0 == "then") {
              if let Some(ExprOrSpread { expr, .. }) = node.args.first() {
                let param = match &**expr {
                  Expr::Fn(func) => func.function.params.first().map(|param| &param.pat),
                  Expr::Arrow(arrow) => arrow.params.first(),
                  _ => None,
                };

                if let Some(param) = param {
                  self.add_pat_imports(param, &source, ImportKind::DynamicImport);
                } else {
                  self.add_non_static_import(source.clone(), ImportKind::DynamicImport);
                  self.add_bailout(node.span, BailoutReason::NonStaticDynamicImport);
                }

                expr.visit_with(self);
                return;
              }
            }
          }
        }
        _ => {}
      }
    }

    node.visit_children_with(self);
  }
}

impl Collect {
  pub fn match_require(&self, node: &Expr) -> Option<JsWord> {
    match_require(node, self.unresolved_mark, self.ignore_mark)
  }

  /// Records what the current declaration uses of an `import()`, like `add_reference` does for static
  /// imports. A `require` isn't attributed, as moving it could change when the module runs.
  fn dynamic_references(&self, kind: ImportKind) -> References {
    match self.declaration {
      Some(decl) if kind == ImportKind::DynamicImport => References::Declarations(vec![decl]),
      _ => References::Elsewhere,
    }
  }

  fn add_import(&mut self, local: Id, import: Import, kind: ImportKind) {
    if self.find_import_owners && kind == ImportKind::DynamicImport {
      let owned = Owned {
        declaration: None,
        references: self.dynamic_references(kind),
      };
      self.owned.insert(local.clone(), owned);
    }
    self.imports.insert(local, import);
  }

  fn add_non_static_import(&mut self, source: JsWord, kind: ImportKind) {
    let references = self.dynamic_references(kind);
    let existing = (self.non_static_requires.entry(source))
      .or_insert_with(|| References::Declarations(Vec::new()));
    match (existing, references) {
      (References::Declarations(users), References::Declarations(new)) => users.extend(new),
      (existing, _) => *existing = References::Elsewhere,
    }
  }

  fn add_pat_imports(&mut self, node: &Pat, src: &JsWord, kind: ImportKind) {
    if !self.in_top_level {
      if kind != ImportKind::DynamicImport {
        self.add_non_static_import(src.clone(), kind);
        let span = match node {
          Pat::Ident(id) => id.id.span,
          Pat::Array(arr) => arr.span,
          Pat::Object(obj) => obj.span,
          Pat::Rest(rest) => rest.span,
          Pat::Assign(assign) => assign.span,
          Pat::Invalid(i) => i.span,
          Pat::Expr(_) => DUMMY_SP,
        };
        self.add_bailout(span, BailoutReason::NonTopLevelRequire);
      }
    }

    match node {
      Pat::Ident(ident) => {
        // let x = require('y');
        // Need to track member accesses of `x`.
        self.add_import(
          id!(ident.id),
          Import {
            source: src.clone(),
            specifier: "*".into(),
            span: ident.id.span,
          },
          kind,
        );
      }
      Pat::Object(object) => {
        if object.props.is_empty() {
          self.add_non_static_import(src.clone(), kind);
        }
        for prop in &object.props {
          match prop {
            ObjectPatProp::KeyValue(kv) => {
              let imported = match &kv.key {
                PropName::Ident(ident) => ident.sym.clone(),
                PropName::Str(str) => str.value.to_string_lossy().into(),
                _ => {
                  // Non-static. E.g. computed property.
                  self.add_non_static_import(src.clone(), kind);
                  self.add_bailout(object.span, BailoutReason::NonStaticDestructuring);
                  continue;
                }
              };

              match &*kv.value {
                Pat::Ident(ident) => {
                  // let {x: y} = require('y');
                  // Need to track `x` as a used symbol.
                  self.add_import(
                    id!(ident.id),
                    Import {
                      source: src.clone(),
                      specifier: imported,
                      span: ident.id.span,
                    },
                    kind,
                  );
                }
                _ => {
                  // Non-static.
                  self.add_non_static_import(src.clone(), kind);
                  self.add_bailout(object.span, BailoutReason::NonStaticDestructuring);
                }
              }
            }
            ObjectPatProp::Assign(assign) => {
              // let {x} = require('y');
              // let {x = 2} = require('y');
              // Need to track `x` as a used symbol.
              self.add_import(
                id!(assign.key),
                Import {
                  source: src.clone(),
                  specifier: assign.key.sym.clone(),
                  span: assign.key.span,
                },
                kind,
              );
            }
            ObjectPatProp::Rest(_rest) => {
              // let {x, ...y} = require('y');
              // Non-static. We don't know what keys are used.
              self.add_non_static_import(src.clone(), kind);
              self.add_bailout(object.span, BailoutReason::NonStaticDestructuring);
            }
          }
        }
      }
      _ => {
        // Non-static.
        self.add_non_static_import(src.clone(), kind);
        let span = match node {
          Pat::Ident(id) => id.id.span,
          Pat::Array(arr) => arr.span,
          Pat::Object(obj) => obj.span,
          Pat::Rest(rest) => rest.span,
          Pat::Assign(assign) => assign.span,
          Pat::Invalid(i) => i.span,
          Pat::Expr(_) => DUMMY_SP,
        };
        self.add_bailout(span, BailoutReason::NonStaticDestructuring);
      }
    }
  }

  fn visit_var_declarator_children(&mut self, node: &VarDeclarator) {
    // if init is a require call, record static accesses
    if let Some(init) = &node.init {
      if let Some(source) = self.match_require(init) {
        self.add_pat_imports(&node.name, &source, ImportKind::Require);
        return;
      }

      match &**init {
        Expr::Member(member) => {
          if let Some(source) = self.match_require(&member.obj) {
            // Convert member expression on require to a destructuring assignment.
            // const yx = require('y').x; -> const {x: yx} = require('x');
            let key = match &member.prop {
              MemberProp::Computed(_) => PropName::Computed(ComputedPropName {
                span: DUMMY_SP,
                expr: Box::new(*member.obj.clone()),
              }),
              MemberProp::Ident(ident) => PropName::Ident(ident.clone()),
              _ => unreachable!(),
            };

            self.add_pat_imports(
              &Pat::Object(ObjectPat {
                optional: false,
                span: DUMMY_SP,
                type_ann: None,
                props: vec![ObjectPatProp::KeyValue(KeyValuePatProp {
                  key,
                  value: Box::new(node.name.clone()),
                })],
              }),
              &source,
              ImportKind::Require,
            );
            return;
          }
        }
        Expr::Await(await_exp) => {
          // let x = await import('foo');
          // let {x} = await import('foo');
          if let Some(source) = match_import(&await_exp.arg) {
            self.add_pat_imports(&node.name, &source, ImportKind::DynamicImport);
            return;
          }
        }
        _ => {}
      }
    }

    // e.g. `var ns = await import('foo'); var ns = other;`
    self.add_reassigned_namespaces(&node.name);

    // This is visited via visit_module_item with is_top_level == true, it needs to be
    // set to false for called visitors (and restored again).
    let in_top_level = self.in_top_level;
    self.in_top_level = false;
    node.visit_children_with(self);
    self.in_top_level = in_top_level;
  }

  /// The name of the export an assignment assigns, e.g. `foo` in `exports.foo = ...`.
  fn assigned_export(&self, node: &AssignExpr) -> Option<JsWord> {
    let AssignTarget::Simple(SimpleAssignTarget::Member(member)) = &node.left else {
      return None;
    };
    let is_exports = match &*member.obj {
      Expr::Ident(ident) => &*ident.sym == "exports" && is_unresolved(ident, self.unresolved_mark),
      Expr::Member(obj) => match_member_expr(obj, vec!["module", "exports"], self.unresolved_mark),
      Expr::This(_) => self.in_module_this && !self.is_module,
      _ => false,
    };
    if is_exports {
      match_property_name(member).map(|(name, _)| name)
    } else {
      None
    }
  }

  /// Records the module's static imports and numbers its top-level declarations, whose references
  /// `add_reference` then records (see `find_import_owners`).
  /// `default_export` is the variable `declare_default_export` added, which nothing reassigns.
  pub fn find_owned(
    &mut self,
    module: &Module,
    default_export: Option<Id>,
    comments: &super::ModuleComments,
  ) {
    self.find_import_owners = true;
    for item in &module.body {
      let decl = match item {
        ModuleItem::ModuleDecl(ModuleDecl::Import(import)) => {
          // Imports with attributes may not be JavaScript evaluated by the module, e.g. URLs.
          if !import.type_only && import.with.is_none() && import.phase == ImportPhase::Evaluation {
            for specifier in &import.specifiers {
              self.owned.insert(
                id!(specifier.local()),
                Owned {
                  declaration: None,
                  references: References::Declarations(Vec::new()),
                },
              );
            }
          }
          continue;
        }
        ModuleItem::ModuleDecl(ModuleDecl::ExportDefaultDecl(ExportDefaultDecl {
          decl: DefaultDecl::Fn(function),
          ..
        })) => {
          self.add_declaration(default_function_id(function));
          continue;
        }
        ModuleItem::ModuleDecl(ModuleDecl::ExportDefaultDecl(ExportDefaultDecl {
          decl: DefaultDecl::Class(class),
          ..
        })) => {
          if let Some(name) = &class.ident {
            self.add_class(name, &class.class);
          }
          continue;
        }
        ModuleItem::Stmt(Stmt::Expr(_)) => {
          self.initialization.push(self.declarations.len() as u32);
          self.declarations.push(None);
          continue;
        }
        ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(ExportDecl { decl, .. }))
        | ModuleItem::Stmt(Stmt::Decl(decl)) => decl,
        _ => continue,
      };
      match decl {
        Decl::Fn(function) => self.add_declaration(id!(function.ident)),
        Decl::Class(class) => self.add_class(&class.ident, &class.class),
        Decl::Var(var) => {
          for decl in &var.decls {
            if let Pat::Ident(name) = &decl.name
              && let Some(init) = &decl.init
            {
              if !matches!(init.unwrap_parens(), Expr::Fn(_) | Expr::Arrow(_)) {
                if var.kind != VarDeclKind::Const && default_export != Some(id!(name.id)) {
                  continue;
                }
                let decl = self.declarations.len() as u32;
                if !self.pure_initializer(init, comments) {
                  self.initialization.push(decl);
                } else if !matches!(init.unwrap_parens(), Expr::Lit(_)) {
                  self.pure_initializers.push(decl);
                }
              }
              self.add_declaration(id!(name.id));
            }
          }
        }
        _ => {}
      }
    }
  }

  /// A PURE annotation applies only to the invocation. Evaluating the callee,
  /// arguments, spread iterators or computed keys can still run arbitrary code.
  /// In particular, a single annotation cannot vouch for a whole call chain.
  fn pure_initializer(&mut self, expr: &Expr, comments: &super::ModuleComments) -> bool {
    // A local declared later might still be in the temporal dead zone.
    let mut direct = |expr: &Expr| {
      let Expr::Ident(id) = expr.unwrap_parens() else {
        return false;
      };
      let Some(binding) = self.owned.get(&id!(id)) else {
        return is_unresolved(id, self.unresolved_mark);
      };
      if let Some(callee) = binding.declaration {
        self
          .pure_calls
          .entry(callee)
          .or_default()
          .push(self.declarations.len() as u32);
      }
      true
    };
    let args = match expr.unwrap_parens() {
      Expr::Lit(_) | Expr::Fn(_) | Expr::Arrow(_) => return true,
      // Declared above, and the module isn't split if anything reassigns it.
      Expr::Ident(id) => {
        return (self.owned.get(&id!(id))).is_some_and(|binding| binding.declaration.is_some());
      }
      Expr::Call(call)
        if comments.has_flag(call.span.lo, "PURE")
          && matches!(&call.callee, Callee::Expr(callee) if direct(callee)) =>
      {
        &call.args
      }
      Expr::New(new) if comments.has_flag(new.span.lo, "PURE") && direct(&new.callee) => {
        let Some(args) = &new.args else { return true };
        args
      }
      Expr::Array(a) => {
        return maybe_grow_default(|| {
          a.elems
            .iter()
            .flatten()
            .all(|e| e.spread.is_none() && self.pure_initializer(&e.expr, comments))
        });
      }
      Expr::Object(o) => {
        return maybe_grow_default(|| {
          o.props.iter().all(|p| {
            let PropOrSpread::Prop(prop) = p else {
              return false;
            };
            let Prop::KeyValue(kv) = &**prop else {
              return false;
            };
            !matches!(kv.key, PropName::Computed(_)) && self.pure_initializer(&kv.value, comments)
          })
        });
      }
      _ => return false,
    };
    maybe_grow_default(|| {
      args
        .iter()
        .all(|arg| arg.spread.is_none() && self.pure_initializer(&arg.expr, comments))
    })
  }

  fn add_class(&mut self, name: &Ident, class: &Class) {
    if !pure_class(class) {
      self.initialization.push(self.declarations.len() as u32);
    }
    self.add_declaration(id!(name));
  }

  fn add_declaration(&mut self, id: Id) {
    self.owned.insert(
      id.clone(),
      Owned {
        declaration: Some(self.declarations.len() as u32),
        references: References::Declarations(Vec::new()),
      },
    );
    self.declarations.push(Some(id));
  }

  /// Records a reference to a binding: the binding is used, and if it is in `owned`, where.
  fn add_reference(&mut self, id: Id) {
    let binding = self.owned.get_mut(&id);
    // A side-effect-free call can still snapshot mutable state. If its local
    // callee closes over another binding, keep the call in source order.
    if !self.pure_calls.is_empty()
      && let Some(decl) = self.declaration
      && (binding
        .as_ref()
        .is_some_and(|b| b.declaration != Some(decl))
        || id.1.outer() == self.unresolved_mark)
      && let Some(calls) = self.pure_calls.remove(&decl)
    {
      self.initialization.extend(calls);
    }
    if let Some(owned) = binding {
      match (&mut owned.references, self.declaration) {
        (References::Declarations(declarations), Some(decl)) => {
          if !declarations.contains(&decl) {
            declarations.push(decl);
          }
        }
        (references, None) => *references = References::Elsewhere,
        (References::Elsewhere, Some(_)) => {}
      }
    }
    self.used_imports.insert(id);
  }

  /// Attribute nested references to their enclosing top-level declaration.
  fn visit_declaration(&mut self, id: &Id, visit: impl FnOnce(&mut Self)) {
    let decl = self.owned.get(id).and_then(|owned| owned.declaration);
    if decl.is_some() && self.declaration.is_none() {
      self.declaration = decl;
      visit(self);
      self.declaration = None;
    } else {
      visit(self);
    }
  }

  fn visit_declarator(&mut self, decl: &VarDeclarator, visit: impl FnOnce(&mut Self)) {
    if let Pat::Ident(name) = &decl.name
      && self.declaration.is_none()
    {
      self.visit_declaration(&id!(name.id), visit)
    } else {
      visit(self)
    }
  }

  /// Marks the bindings an assignment target assigns as re-assigned (see
  /// `add_reassigned_namespaces`). Assigning a function is also a reference to it, e.g. `f = g`.
  fn add_assigned<N: VisitWith<BindingIdentCollector>>(&mut self, node: &N) {
    let mut collector = BindingIdentCollector { idents: vec![] };
    node.visit_with(&mut collector);
    for (id, span) in collector.idents {
      if let Some(owned) = self.owned.get_mut(&id) {
        owned.references = References::Elsewhere;
      }
      self.non_static_access.entry(id).or_default().push(span);
    }
  }

  /// Marks bindings of an assignment target or declaration as accessed non-statically, so that a
  /// re-assigned namespace import keeps the whole namespace, e.g.
  /// `let ns = await import('foo'); ns = other;`. Afterwards, member accesses of the binding may
  /// not refer to the namespace.
  fn add_reassigned_namespaces<N: VisitWith<BindingIdentCollector>>(&mut self, node: &N) {
    let mut collector = BindingIdentCollector { idents: vec![] };
    node.visit_with(&mut collector);
    for (id, span) in collector.idents {
      self.non_static_access.entry(id).or_default().push(span);
    }
  }

  fn add_bailout(&mut self, span: Span, reason: BailoutReason) {
    if let Some(bailouts) = &mut self.bailouts {
      bailouts.push(Bailout { span: span, reason })
    }
  }
}

/// Declares a variable for `export default <expression>`, and exports that, since only declarations
/// can be split into another bundle. This makes the code longer, so it's only for modules that may be
/// split: those with other exports, and no re-exports. Not a `const`, so that importers in a cycle that
/// read it before it's evaluated get undefined rather than an error, as they do in development.
pub fn declare_default_export(module: &mut Module) -> Option<Id> {
  let mut has_other_exports = false;
  for item in &module.body {
    match item {
      ModuleItem::ModuleDecl(ModuleDecl::ExportAll(_)) => return None,
      ModuleItem::ModuleDecl(ModuleDecl::ExportNamed(export)) => {
        if export.src.is_some() {
          return None;
        }
        has_other_exports |= !export.specifiers.is_empty();
      }
      ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(_)) => has_other_exports = true,
      _ => {}
    }
  }
  if !has_other_exports {
    return None;
  }
  let index = module.body.iter().position(|item| {
    matches!(
      item,
      ModuleItem::ModuleDecl(ModuleDecl::ExportDefaultExpr(_))
    )
  })?;
  let ModuleItem::ModuleDecl(ModuleDecl::ExportDefaultExpr(export)) = module.body.remove(index)
  else {
    unreachable!()
  };
  let name = Ident::new_private("_default".into(), DUMMY_SP);
  let id = id!(name);
  let declaration = VarDecl {
    span: export.span,
    kind: VarDeclKind::Var,
    decls: vec![VarDeclarator {
      span: export.span,
      name: Pat::Ident(name.clone().into()),
      init: Some(export.expr),
      definite: false,
    }],
    ..Default::default()
  };
  let specifier = ExportNamedSpecifier {
    span: export.span,
    orig: ModuleExportName::Ident(name),
    exported: Some(ModuleExportName::Ident(Ident::new_no_ctxt(
      "default".into(),
      export.span,
    ))),
    is_type_only: false,
  };
  module.body.splice(
    index..index,
    [
      ModuleItem::Stmt(Stmt::Decl(Decl::Var(Box::new(declaration)))),
      ModuleItem::ModuleDecl(ModuleDecl::ExportNamed(NamedExport {
        span: export.span,
        specifiers: vec![ExportSpecifier::Named(specifier)],
        src: None,
        type_only: false,
        with: None,
      })),
    ],
  );
  Some(id)
}

/// A top-level variable whose initializer has no side effects, but runs when the module is evaluated,
/// e.g. `const a = /* @__PURE__ */ foo()`. Once none of its owners are requested, neither are the
/// imports only it uses, so it can no longer run.
#[derive(Debug)]
pub struct PureInitializer {
  pub binding: Id,
  /// The exports that use the variable (see `ImportedSymbol::owners`). If empty, nothing does.
  pub owners: Vec<u32>,
}

/// Edges between movable top-level declarations, indexed in lowered source order.
/// An import's direct users differ from its transitive export owners when the
/// declaration reading it is itself shared by several parts.
pub struct DeclarationGraph {
  pub exports: Vec<u32>,
  pub dependencies: Vec<Vec<u32>>,
  pub initialization: Vec<u32>,
  pub(crate) import_users: Vec<Vec<u32>>,
}

fn declaration_graph(
  body: &[ModuleItem],
  declarations: &[Option<Id>],
  declaration_exports: &[Vec<u32>],
  export_count: usize,
) -> Option<Box<DeclarationGraph>> {
  // Check that lowering kept the declarations we numbered, in the same order.
  if body.len() != declarations.len() || declarations.len() < 2 {
    return None;
  }
  for (item, id) in body.iter().zip(declarations) {
    let Some(id) = id else {
      if !matches!(item, ModuleItem::Stmt(Stmt::Expr(_))) {
        return None;
      }
      continue;
    };
    let binding = match item {
      ModuleItem::Stmt(Stmt::Decl(Decl::Fn(f))) if f.function.decorators.is_empty() => id!(f.ident),
      ModuleItem::Stmt(Stmt::Decl(Decl::Var(v))) if v.decls.len() == 1 => {
        id!(v.decls[0].name.as_ident()?.id)
      }
      ModuleItem::Stmt(Stmt::Decl(Decl::Class(c))) => id!(c.ident),
      _ => return None,
    };
    if &binding != id {
      return None;
    }
  }
  let mut exports = vec![u32::MAX; export_count];
  for (i, names) in declaration_exports.iter().enumerate() {
    for &name in names {
      exports[name as usize] = i as u32;
    }
  }
  if exports.contains(&u32::MAX) || exports.iter().all(|&decl| decl == exports[0]) {
    return None;
  }
  Some(Box::new(DeclarationGraph {
    dependencies: Vec::new(),
    initialization: Vec::new(),
    exports,
    import_users: Vec::new(),
  }))
}

/// The exports that keep each top-level declaration: its own, and those of the declarations that
/// reference it, transitively. None if something else references it, so it is always kept.
fn declaration_owners(
  owned: &HashMap<Id, Owned>,
  declarations: &[Option<Id>],
  declaration_exports: Vec<Vec<u32>>,
  initialization: &[u32],
) -> (Vec<Option<Vec<u32>>>, Vec<Vec<u32>>) {
  // Reverse the use lists to follow references from each declaration.
  let mut referenced: Vec<Vec<u32>> = vec![Vec::new(); declarations.len()];
  let mut owners: Vec<Option<Vec<u32>>> = declaration_exports.into_iter().map(Some).collect();
  for &stmt in initialization {
    owners[stmt as usize] = None;
  }
  for (decl, id) in declarations.iter().enumerate() {
    let Some(id) = id else { continue };
    match &owned[id].references {
      References::Declarations(referencing) => {
        for &by in referencing {
          if by as usize != decl {
            referenced[by as usize].push(decl as u32);
          }
        }
      }
      References::Elsewhere => owners[decl] = None,
    }
  }

  let mut queue: Vec<u32> = (0..declarations.len() as u32).collect();
  while let Some(by) = queue.pop() {
    if referenced[by as usize].is_empty() {
      continue;
    }
    let by_owners = owners[by as usize].clone();
    for &decl in &referenced[by as usize] {
      let changed = match (&by_owners, &mut owners[decl as usize]) {
        (_, None) => false,
        (None, declaration_owners) => {
          *declaration_owners = None;
          true
        }
        (Some(by_owners), Some(declaration_owners)) => {
          let len = declaration_owners.len();
          declaration_owners.extend_from_slice(by_owners);
          declaration_owners.sort_unstable();
          declaration_owners.dedup();
          declaration_owners.len() != len
        }
      };
      if changed {
        queue.push(decl);
      }
    }
  }
  (owners, referenced)
}

/// Methods and instance initializers run later. Extends, decorators, computed
/// keys, static fields and static blocks can execute during class evaluation.
fn pure_class(class: &Class) -> bool {
  class.super_class.is_none()
    && class.decorators.is_empty()
    && class.body.iter().all(|member| match member {
      ClassMember::Constructor(_) | ClassMember::Empty(_) => true,
      ClassMember::Method(m) => {
        !matches!(m.key, PropName::Computed(_)) && m.function.decorators.is_empty()
      }
      ClassMember::PrivateMethod(m) => m.function.decorators.is_empty(),
      ClassMember::ClassProp(p) => {
        !p.is_static && !matches!(p.key, PropName::Computed(_)) && p.decorators.is_empty()
      }
      ClassMember::PrivateProp(p) => !p.is_static && p.decorators.is_empty(),
      _ => false,
    })
}

/// The binding of an exported default function, or for `export default function () {}`, which
/// has none, a name no binding can have, which is the local name `Collect::exports` gives it.
fn default_function_id(function: &FnExpr) -> Id {
  function.ident.as_ref().map_or_else(
    || ("default".into(), SyntaxContext::empty()),
    |ident| id!(ident),
  )
}

/// Collects the identifiers bound by a pattern or assignment target.
struct BindingIdentCollector {
  idents: Vec<(Id, Span)>,
}

impl Visit for BindingIdentCollector {
  noop_visit_type!();

  fn visit_binding_ident(&mut self, ident: &BindingIdent) {
    self.idents.push((id!(ident.id), ident.id.span));
  }
}

fn has_binding_identifier(node: &AssignTarget, sym: &JsWord, unresolved_mark: Mark) -> bool {
  pub struct BindingIdentFinder<'a> {
    sym: &'a JsWord,
    unresolved_mark: Mark,
    found: bool,
  }

  impl Visit for BindingIdentFinder<'_> {
    noop_visit_type!();

    fn visit_binding_ident(&mut self, ident: &BindingIdent) {
      if ident.id.sym == *self.sym && is_unresolved(&ident, self.unresolved_mark) {
        self.found = true;
      }
    }
  }

  let mut visitor = BindingIdentFinder {
    sym,
    unresolved_mark,
    found: false,
  };
  node.visit_with(&mut visitor);
  visitor.found
}

#[cfg(test)]
mod tests {
  use swc_core::{common::Mark, ecma::visit::VisitWith};

  use super::*;
  use crate::transformer::test_utils::run_with_transformation;

  /// The (source, symbol) pairs a module imports.
  fn imported_symbols(code: &str) -> Vec<(String, String)> {
    let (_, symbols) = run_with_transformation(code, |context, module| {
      let mut collect = Collect::new(
        context.unresolved_mark,
        Mark::fresh(Mark::root()),
        false,
        true,
      );
      module.visit_with(&mut collect);
      let sources: Vec<JsWord> = vec!["a".into(), "b".into()];
      collect.into_symbols(|source| sources.iter().position(|s| s == source).unwrap() as u32)
    });
    symbols
      .imports
      .iter()
      .map(|import| {
        (
          ["a", "b"][import.dep_index as usize].to_string(),
          import.symbol.as_str().to_string(),
        )
      })
      .collect()
  }

  /// The (exported, source, imported) triples a module re-exports from its dependencies.
  fn reexported_symbols(code: &str) -> Vec<(String, String, String)> {
    let (_, symbols) = run_with_transformation(code, |context, module| {
      let mut collect = Collect::new(
        context.unresolved_mark,
        Mark::fresh(Mark::root()),
        false,
        true,
      );
      module.visit_with(&mut collect);
      let sources: Vec<JsWord> = vec!["a".into(), "b".into()];
      collect.into_symbols(|source| sources.iter().position(|s| s == source).unwrap() as u32)
    });
    symbols
      .indirect
      .iter()
      .map(|symbol| {
        (
          symbol.exported.as_str().to_string(),
          ["a", "b"][symbol.dep_index as usize].to_string(),
          symbol.imported.as_str().to_string(),
        )
      })
      .collect()
  }

  fn pairs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
      .iter()
      .map(|(source, symbol)| (source.to_string(), symbol.to_string()))
      .collect()
  }

  #[test]
  fn namespace_static_access() {
    assert_eq!(
      imported_symbols("import * as ns from 'a'; ns.foo(); ns['bar']; ns.foo.baz;"),
      pairs(&[("a", "foo"), ("a", "bar")])
    );
  }

  #[test]
  fn namespace_non_static_access() {
    for code in [
      "import * as ns from 'a'; ns.foo; ns[key];",
      "import * as ns from 'a'; ns.foo; use(ns);",
      "import * as ns from 'a'; ns.foo; let o = {ns};",
      "import * as ns from 'a'; ns.foo; export default ns;",
    ] {
      assert_eq!(imported_symbols(code), pairs(&[("a", "*")]), "{code}");
    }
  }

  #[test]
  fn dynamic_import_static_access() {
    assert_eq!(
      imported_symbols("import('a').then(ns => ns.foo); const b = await import('b'); b.bar;"),
      pairs(&[("a", "foo"), ("b", "bar")])
    );
  }

  #[test]
  fn dynamic_import_non_static_access() {
    for code in [
      "import('a').then(ns => ns[key]);",
      "import('a').then(ns => ns);",
      "let ns = await import('a'); ns.foo; ns = other;",
      "(await import('a')).foo;",
    ] {
      assert_eq!(imported_symbols(code), pairs(&[("a", "*")]), "{code}");
    }
  }

  #[test]
  fn access_before_declaration() {
    assert_eq!(
      imported_symbols("function f() { return ns.foo; } sideEffect(f()); import * as ns from 'a';"),
      pairs(&[("a", "foo")])
    );
    assert_eq!(
      imported_symbols(
        "async function f() { function g() { return ns.foo + bar; } const ns = await import('a'); const {bar} = await import('b'); return g() + ns.baz; }"
      ),
      pairs(&[("a", "foo"), ("b", "bar"), ("a", "baz")])
    );
    assert_eq!(
      imported_symbols(
        "async function f() { function g() { return ns[key]; } const ns = await import('a'); return g(); }"
      ),
      pairs(&[("a", "*")])
    );
  }

  #[test]
  fn inline_require() {
    assert_eq!(
      imported_symbols("sideEffect(require('a').foo, require('a')['bar'], require('a').foo);"),
      pairs(&[("a", "foo"), ("a", "bar")])
    );
    assert_eq!(
      imported_symbols("sideEffect(require('a'), require('b')[key]);"),
      pairs(&[("a", "*"), ("b", "*")])
    );
    assert_eq!(
      imported_symbols("function f() { return require('a').foo; }"),
      pairs(&[("a", "foo")])
    );
  }

  #[test]
  fn require_static_access() {
    assert_eq!(
      imported_symbols("const ns = require('a'); ns.foo(); ns['bar']; ns.foo.baz;"),
      pairs(&[("a", "foo"), ("a", "bar")])
    );
    assert_eq!(
      imported_symbols("const {foo, bar: baz} = require('a'); foo(baz);"),
      pairs(&[("a", "foo"), ("a", "bar")])
    );
  }

  /// The (message, documentation URL) of each bailout diagnostic for a script.
  fn bailout_diagnostics(code: &str) -> Vec<(String, String)> {
    let (_, diagnostics) = run_with_transformation(code, |context, module| {
      let mut collect = Collect::new(
        context.unresolved_mark,
        Mark::fresh(Mark::root()),
        true,
        false,
      );
      module.visit_with(&mut collect);
      collect
        .bailouts
        .unwrap()
        .iter()
        .map(|bailout| {
          let diagnostic = bailout.to_diagnostic(&context.source_map);
          (diagnostic.message, diagnostic.documentation_url.unwrap())
        })
        .collect::<Vec<_>>()
    });
    diagnostics
  }

  #[test]
  fn bailout_diagnostics_link_tree_shaking_docs() {
    assert_eq!(
      bailout_diagnostics("if (x) { require('a'); } eval('y'); exports = {};"),
      vec![
        (
          "Conditional or non-top-level `require()` call. This causes all exports of the resolved module to be included.".into(),
          "https://parceljs.org/features/tree-shaking/#avoid-conditional-require()".into()
        ),
        (
          "Module contains usage of `eval`. This disables tree shaking for the module and its dependencies, and prevents the minifier from renaming variables.".into(),
          "https://parceljs.org/features/tree-shaking/#avoid-eval".into()
        ),
        (
          "Module contains a reassignment of the CommonJS `exports` object. This disables tree shaking for the module and its dependencies.".into(),
          "https://parceljs.org/features/tree-shaking/#avoid-module-and-exports-re-assignment".into()
        ),
      ]
    );
  }

  #[test]
  fn require_non_static_access() {
    for code in [
      "const ns = require('a'); ns.foo; ns[key];",
      "const ns = require('a'); ns.foo; use(ns);",
      "const ns = require('a'); ns.foo; let o = {ns};",
      "const ns = require('a'); ns.foo; module.exports = ns;",
      "let ns = require('a'); ns.foo; ns = other;",
      "const {foo, ...rest} = require('a');",
      "function f() { const ns = require('a'); return ns.foo; }",
      "if (cond) { const ns = require('a'); ns.foo; }",
    ] {
      assert!(
        imported_symbols(code).contains(&("a".to_string(), "*".to_string())),
        "{code}"
      );
    }
  }

  #[test]
  fn reexport_string_literal_name() {
    let triples = |items: &[(&str, &str, &str)]| -> Vec<(String, String, String)> {
      items
        .iter()
        .map(|(e, s, i)| (e.to_string(), s.to_string(), i.to_string()))
        .collect()
    };
    assert_eq!(
      reexported_symbols("export { \"a b\" } from 'a';"),
      triples(&[("a b", "a", "a b")])
    );
    assert_eq!(
      reexported_symbols("export { \"a b\" as c, \"d\" as \"e f\" } from 'a';"),
      triples(&[("c", "a", "a b"), ("e f", "a", "d")])
    );
    assert_eq!(
      reexported_symbols("export { foo as \"x y\" } from 'b';"),
      triples(&[("x y", "b", "foo")])
    );
  }

  /// The exports each owned import is owned by, by imported name.
  fn import_owners(code: &str) -> Vec<(String, Vec<String>)> {
    let (_, symbols) = run_with_transformation(code, |context, module| {
      let mut collect = Collect::new(
        context.unresolved_mark,
        Mark::fresh(Mark::root()),
        false,
        true,
      );
      collect.find_owned(&module, None, &Default::default());
      module.visit_with(&mut collect);
      collect.into_symbols(|_| 0)
    });
    let mut owners: Vec<_> = symbols
      .imports
      .iter()
      .filter(|import| !import.owners.is_empty())
      .map(|import| {
        let mut names: Vec<String> = import
          .owners
          .iter()
          .map(|&owner| {
            symbols.exports[owner as usize]
              .exported
              .as_str()
              .to_string()
          })
          .collect();
        names.sort();
        (import.symbol.as_str().to_string(), names)
      })
      .collect();
    owners.sort();
    owners
  }

  fn expected_owners(owners: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
    owners
      .iter()
      .map(|(symbol, names)| {
        (
          symbol.to_string(),
          names.iter().map(|name| name.to_string()).collect(),
        )
      })
      .collect()
  }

  #[test]
  fn imports_used_by_exported_functions() {
    assert_eq!(
      import_owners(
        "import {a, b} from 'x'; import c from 'y'; import * as ns from 'z';
        export function f() { return a() + ns.foo; }
        export const g = () => b;
        export const h = function () { return a(c); };
        export default function () { return c; }"
      ),
      expected_owners(&[
        ("a", &["f", "h"]),
        ("b", &["g"]),
        ("default", &["default", "h"]),
        ("foo", &["f"]),
      ])
    );
  }

  #[test]
  fn imports_used_by_functions_in_export_lists() {
    assert_eq!(
      import_owners(
        "import {a} from 'x';
        function f() { return a; }
        const g = () => a;
        export {f, f as h, g as default};"
      ),
      expected_owners(&[("a", &["default", "f", "h"])])
    );
  }

  #[test]
  fn imports_declared_after_the_functions_using_them() {
    assert_eq!(
      import_owners(
        "export function f() { return a; } export function g() { return a; } import {a} from 'x';"
      ),
      expected_owners(&[("a", &["f", "g"])])
    );
  }

  #[test]
  fn functions_calling_themselves() {
    assert_eq!(
      import_owners("import {a} from 'x'; export function f(n) { return n ? f(n - 1) : a; }"),
      expected_owners(&[("a", &["f"])])
    );
  }

  #[test]
  fn imports_used_by_class_methods() {
    assert_eq!(
      import_owners("import {a} from 'x'; export class C { m() { return a; } }"),
      expected_owners(&[("a", &["C"])])
    );
    assert_eq!(
      import_owners(
        "import {a} from 'x'; function f() { return a; } export class C { m() { return f(); } }"
      ),
      expected_owners(&[("a", &["C"])])
    );
  }

  #[test]
  fn imports_used_otherwise() {
    for code in [
      // Used at the top level, or by something other than a function.
      "import {a} from 'x'; export function f() { return a; } console.log(a);",
      "import {a} from 'x'; export const f = a;",
      "import {a} from 'x'; export class C { static field = a; }",
      // The function is referenced elsewhere, so it isn't removed with its export.
      "import {a} from 'x'; export function f() { return a; } f.displayName = 'f';",
      "import {a} from 'x'; export let f = () => a; f = null;",
      "import {a} from 'x'; export let f = () => a; [f] = [null];",
      "import {a} from 'x'; function f() { return a; } export default f;",
      "import {a} from 'x'; export function f() { return a; } setTimeout(f);",
      // So are the functions it references.
      "import {a} from 'x'; function f() { return a; } export function g() { return f(); } g();",
      "import {a} from 'x'; function f() { return a; } export class C { static { f() } }",
      // Not JavaScript evaluated by the module.
      "import a from 'x' with {type: 'url'}; export function f() { return a; }",
      // References can't be found statically.
      "import {a} from 'x'; export function f() { return a; } eval('f()');",
    ] {
      assert_eq!(import_owners(code), expected_owners(&[]), "{code}");
    }
  }

  #[test]
  fn imports_used_by_functions_exported_functions_use() {
    assert_eq!(
      import_owners(
        "import {a, b} from 'x';
        function f() { return a; }
        function g() { return f() + b; }
        export function h() { return g(); }
        export const i = () => f();
        export function j() { return a; }"
      ),
      expected_owners(&[("a", &["h", "i", "j"]), ("b", &["h"])])
    );
  }

  /// The names a module imports.
  fn imported_names(code: &str) -> Vec<String> {
    let (_, symbols) = run_with_transformation(code, |context, module| {
      let mut collect = Collect::new(
        context.unresolved_mark,
        Mark::fresh(Mark::root()),
        false,
        true,
      );
      collect.find_owned(&module, None, &Default::default());
      module.visit_with(&mut collect);
      collect.into_symbols(|_| 0)
    });
    symbols
      .imports
      .iter()
      .map(|import| import.symbol.as_str().to_string())
      .collect()
  }

  #[test]
  fn imports_only_unreferenced_functions_use_are_not_imported() {
    for code in [
      "import {a} from 'x'; function f() { return a; } export const b = 1;",
      "import {a} from 'x'; const f = () => a; function g() { return f(); } export const b = 1;",
      "import {a} from 'x'; function f() { return a && g(); } function g() { return f(); }
      export const b = 1;",
    ] {
      assert_eq!(imported_names(code), Vec::<String>::new(), "{code}");
    }
    // Unless finding import owners, e.g. when not minifying.
    let (_, symbols) = run_with_transformation(
      "import {a} from 'x'; function f() { return a; } export const b = 1;",
      |context, module| {
        let mut collect = Collect::new(
          context.unresolved_mark,
          Mark::fresh(Mark::root()),
          false,
          true,
        );
        module.visit_with(&mut collect);
        collect.into_symbols(|_| 0)
      },
    );
    assert_eq!(symbols.imports.len(), 1);
  }

  /// The members recorded for each import, by imported name.
  fn import_members(code: &str) -> Vec<(String, Option<Vec<String>>)> {
    let (_, symbols) = run_with_transformation(code, |context, module| {
      let mut collect = Collect::new(
        context.unresolved_mark,
        Mark::fresh(Mark::root()),
        false,
        true,
      );
      module.visit_with(&mut collect);
      collect.into_symbols(|_| 0)
    });
    symbols
      .imports
      .iter()
      .map(|import| {
        (
          import.symbol.as_str().to_string(),
          import
            .members
            .as_ref()
            .map(|members| members.iter().map(|m| m.as_str().to_string()).collect()),
        )
      })
      .collect()
  }

  #[test]
  fn static_accesses_of_named_imports_are_members() {
    assert_eq!(
      import_members("import {z} from 'zod'; z.string(); z.object({ a: z.string() });"),
      vec![("z".into(), Some(vec!["string".into(), "object".into()]))]
    );
    assert_eq!(
      import_members("import z from 'zod'; z.string();"),
      vec![("default".into(), Some(vec!["string".into()]))]
    );
  }

  #[test]
  fn other_uses_of_named_imports_have_no_members() {
    for code in [
      "import {z} from 'zod'; z.string(); z();",
      "import {z} from 'zod'; z.string(); use(z);",
      "import {z} from 'zod'; z[key];",
      "import {z} from 'zod'; use({ z });",
      "import {z} from 'zod'; z();",
    ] {
      assert_eq!(import_members(code), vec![("z".into(), None)], "{code}");
    }
  }

  #[test]
  fn unused_imports_are_not_imported() {
    let code = "import {a} from 'x'; export const b = 1;";
    assert_eq!(imported_names(code), Vec::<String>::new());
    let (_, symbols) = run_with_transformation(code, |context, module| {
      let mut collect = Collect::new(
        context.unresolved_mark,
        Mark::fresh(Mark::root()),
        false,
        true,
      );
      module.visit_with(&mut collect);
      collect.into_symbols(|_| 0)
    });
    assert!(symbols.imports.is_empty());
  }

  #[test]
  fn shadowed_bindings_are_not_references() {
    assert_eq!(
      import_owners(
        "import {a} from 'x'; export function f() { return a; }
        function g() { const a = 1; return a; } g();"
      ),
      expected_owners(&[("a", &["f"])])
    );
  }

  /// The exports a CommonJS script references itself, and the references between its exports.
  fn self_references(code: &str) -> (Vec<String>, Vec<(String, String)>) {
    module_self_references(code, false)
  }

  /// The exports a module or script references itself, and the references between its exports.
  fn module_self_references(code: &str, is_module: bool) -> (Vec<String>, Vec<(String, String)>) {
    let (_, symbols) = run_with_transformation(code, |context, module| {
      let mut collect = Collect::new(
        context.unresolved_mark,
        Mark::fresh(Mark::root()),
        false,
        is_module,
      );
      module.visit_with(&mut collect);
      collect.into_symbols(|_| 0)
    });
    let name = |index: u32| {
      symbols.exports[index as usize]
        .exported
        .as_str()
        .to_string()
    };
    let mut self_referenced: Vec<String> = symbols
      .exports
      .iter()
      .filter(|export| export.self_referenced)
      .map(|export| export.exported.as_str().to_string())
      .collect();
    self_referenced.sort();
    let references = symbols
      .local_references
      .iter()
      .map(|reference| (name(reference.from), name(reference.to)))
      .collect();
    (self_referenced, references)
  }

  #[test]
  fn this_reads_of_exports_keep_them() {
    // `ns.foo()` calls `foo` with the exports object as `this`, so `bar` must be kept even though
    // only `foo` is imported.
    for code in [
      "export function foo() { return this.bar(); } export function bar() {}",
      "export const foo = function () { return this.bar(); }; export const bar = 1;",
      // `this` here is whatever the method is called on, but keeping `bar` is cheap and safe.
      "export const foo = make({ m() { return this.bar(); } }); export function bar() {}",
    ] {
      assert_eq!(
        module_self_references(code, true),
        (vec!["bar".into()], vec![]),
        "{code}"
      );
    }
  }

  #[test]
  fn this_reads_of_non_exports_are_ignored() {
    for code in [
      "export function foo() { return this.other(); }",
      "export class Foo { m() { return this.bar(); } } export function bar() {}",
    ] {
      assert_eq!(
        module_self_references(code, true),
        (vec![], vec![]),
        "{code}"
      );
    }
  }

  #[test]
  fn this_reads_of_exports_keep_the_module_static() {
    // Reading an export through `this` used to disable tree shaking of the module and import the
    // whole namespace of each of its dependencies.
    let code = "import * as core from 'core';
      export const Schema = core.make({ m() { return this.check(core.rule()); } });
      export function check() {}";
    let (_, (bailouts, is_static)) = run_with_transformation(code, |context, module| {
      let mut collect = Collect::new(
        context.unresolved_mark,
        Mark::fresh(Mark::root()),
        true,
        true,
      );
      module.visit_with(&mut collect);
      let bailouts = collect.bailouts.take().unwrap_or_default().len();
      (bailouts, collect.is_static())
    });
    assert!(is_static, "module should stay static");
    assert_eq!(bailouts, 0);
  }

  #[test]
  fn self_references_in_exported_functions() {
    for code in [
      "exports.a = 1; exports.b = function () { return exports.a; };",
      "exports.a = 1; module.exports.b = () => module.exports.a;",
      "this.a = 1; this.b = () => this.a;",
      "exports.a = 1; exports.b = (function () { return function () { return exports.a; }; });",
    ] {
      assert_eq!(
        self_references(code),
        (vec![], vec![("b".into(), "a".into())]),
        "{code}"
      );
    }
  }

  #[test]
  fn self_references_outside_exported_functions() {
    for code in [
      // Read when the module runs.
      "exports.a = 1; console.log(exports.a);",
      "exports.a = 1; exports.b = exports.a + 1;",
      "exports.a = 1; exports.a += 1;",
      // Called when the module runs, even if `b` isn't used.
      "exports.a = 1; exports.b = (function () { return exports.a; })();",
      "exports.a = 1; exports.b = wrap(() => exports.a);",
      // The function is also the value of `c`, or used by `f`.
      "exports.a = 1; exports.b = exports.c = function () { return exports.a; };",
      "exports.a = 1; function f() { return exports.a; } exports.b = f;",
      // Not a statement that tree shaking removes.
      "exports.a = 1; use(exports.b = function () { return exports.a; });",
    ] {
      let (self_referenced, references) = self_references(code);
      assert!(self_referenced.contains(&"a".to_string()), "{code}");
      assert!(
        !references.iter().any(|(_, to)| to == "a"),
        "{code}: {references:?}"
      );
    }
  }

  #[test]
  fn assigning_an_export_is_not_a_self_reference() {
    assert_eq!(
      self_references(
        "exports.a = 1; module.exports.b = 2; this.c = 3; exports.d = exports.e = 4;"
      ),
      (vec![], vec![])
    );
  }

  #[test]
  fn reexport_of_import() {
    assert_eq!(
      reexported_symbols("import { foo } from 'a'; export { foo as bar };"),
      vec![("bar".to_string(), "a".to_string(), "foo".to_string())]
    );
  }

  #[test]
  fn this_in_a_function_is_not_a_self_reference() {
    assert_eq!(
      self_references("this.a = 1; exports.b = function () { return this.a; };"),
      (vec![], vec![("b".into(), "a".into())])
    );
  }

  #[test]
  fn this_in_an_exported_function_references_exports() {
    // `require('./x').b()` calls `b` with the exports object as `this`, so `this.a` reads the
    // export `a` when `b` is used.
    assert_eq!(
      self_references("this.a = 1; exports.b = function () { return this.a; };"),
      (vec![], vec![("b".into(), "a".into())])
    );
  }
}
