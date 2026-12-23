//! Makes references to TypeScript ambient values global.
//!
//! `declare const require: any` declares nothing at runtime, so `require` is still the global. The
//! resolver has to bind it like any other declaration though, since types may refer to it, which
//! leaves references marked as local after the TypeScript pass removes the declaration.

use rustc_hash::FxHashSet;
use swc_core::{
  common::{Mark, SyntaxContext},
  ecma::{
    ast::{Decl, Id, Ident, ModuleItem, Program, Stmt},
    utils::collect_decls,
    visit::{VisitMut, VisitMutWith},
  },
};

/// The top-level values declared with `declare`, in a resolved program that still has its types.
pub fn ambient_values(program: &Program) -> FxHashSet<Id> {
  let stmts: Vec<&Stmt> = match program {
    Program::Module(module) => module.body.iter().filter_map(ModuleItem::as_stmt).collect(),
    Program::Script(script) => script.body.iter().collect(),
  };

  let mut ids = FxHashSet::default();
  for decl in stmts.into_iter().filter_map(Stmt::as_decl) {
    match decl {
      Decl::Var(var) if var.declare => {
        let names = var.decls.iter().filter_map(|decl| decl.name.as_ident());
        ids.extend(names.map(|name| name.to_id()));
      }
      Decl::Fn(function) if function.declare => ids.extend([function.ident.to_id()]),
      Decl::Class(class) if class.declare => ids.extend([class.ident.to_id()]),
      _ => {}
    }
  }
  ids
}

/// Marks references to `ambient_values` as unresolved, in the program without its types.
pub fn unresolve(program: &mut Program, mut ids: FxHashSet<Id>, unresolved_mark: Mark) {
  if ids.is_empty() {
    return;
  }

  // The same name may also be declared at runtime, e.g. by a namespace merged with a function.
  let declared: FxHashSet<Id> = collect_decls(program);
  ids.retain(|id| !declared.contains(id));
  let ctxt = SyntaxContext::empty().apply_mark(unresolved_mark);
  program.visit_mut_with(&mut Unresolver { ids, ctxt });
}

struct Unresolver {
  ids: FxHashSet<Id>,
  ctxt: SyntaxContext,
}

impl VisitMut for Unresolver {
  fn visit_mut_ident(&mut self, ident: &mut Ident) {
    if self.ids.contains(&ident.to_id()) {
      ident.ctxt = self.ctxt;
    }
  }
}
