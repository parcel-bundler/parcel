use std::collections::HashSet;

use swc_core::{
  common::{Mark, SyntaxContext},
  ecma::{
    ast::*,
    utils::collect_decls,
    visit::{Visit, VisitMut, VisitMutWith, VisitWith},
  },
};

/// The names TypeScript's `declare` gives types to (`declare const __DEV__: boolean`). They refer
/// to globals, but the resolver binds references to them like any variable's, and they stay bound
/// once the TypeScript pass removes the declarations.
#[derive(Default)]
pub struct AmbientNames(HashSet<Id>);

impl AmbientNames {
  /// The names `program`, resolved but still TypeScript, declares.
  pub fn collect(program: &Program) -> Self {
    let mut names = AmbientNames::default();
    program.visit_with(&mut names);
    names
  }

  /// Makes the references to the names left in `program`, without its types, unresolved, as if
  /// they weren't declared. A name can be declared for real too, e.g. a class with a `declare
  /// namespace` of its static types, which is left alone.
  pub fn unresolve(mut self, program: &mut Program, unresolved_mark: Mark) {
    if self.0.is_empty() {
      return;
    }
    let declared = collect_decls::<Id, _>(program);
    self.0.retain(|name| !declared.contains(name));
    program.visit_mut_with(&mut Unresolve {
      names: self.0,
      ctxt: SyntaxContext::empty().apply_mark(unresolved_mark),
    });
  }
}

impl Visit for AmbientNames {
  fn visit_var_decl(&mut self, node: &VarDecl) {
    if node.declare {
      // Ambient variables can't be destructured.
      let names = node.decls.iter().filter_map(|decl| decl.name.as_ident());
      self.0.extend(names.map(|name| name.to_id()));
    }
    node.visit_children_with(self);
  }

  fn visit_fn_decl(&mut self, node: &FnDecl) {
    if node.declare {
      self.0.insert(node.ident.to_id());
    }
    node.visit_children_with(self);
  }

  fn visit_class_decl(&mut self, node: &ClassDecl) {
    if node.declare {
      self.0.insert(node.ident.to_id());
    }
    node.visit_children_with(self);
  }

  fn visit_ts_enum_decl(&mut self, node: &TsEnumDecl) {
    if node.declare {
      self.0.insert(node.id.to_id());
    }
  }

  fn visit_ts_module_decl(&mut self, node: &TsModuleDecl) {
    // What's declared inside is in the namespace's own scope.
    if let (true, TsModuleName::Ident(name)) = (node.declare, &node.id) {
      self.0.insert(name.to_id());
    }
  }
}

struct Unresolve {
  names: HashSet<Id>,
  ctxt: SyntaxContext,
}

impl VisitMut for Unresolve {
  fn visit_mut_ident(&mut self, node: &mut Ident) {
    if self.names.contains(&node.to_id()) {
      node.ctxt = self.ctxt;
    }
  }
}
