use std::{
  collections::{HashMap, HashSet},
  vec,
};

use ast::*;
use swc_core::{
  common::{DUMMY_SP, Mark, sync::Lrc},
  ecma::{
    ast,
    atoms::Atom as JsWord,
    visit::{VisitMut, VisitMutWith},
  },
};

use crate::transformer::utils::*;

/// What `import.meta.env` has besides the environment variables.
pub struct ImportMetaEnv {
  /// `MODE`: `"development"` or `"production"`.
  pub mode: &'static str,
  /// `DEV`, and `PROD`, its opposite.
  pub dev: bool,
  /// `SSR`: whether the code runs on a server.
  pub ssr: bool,
  /// `BASE_URL`: the target's public URL, ending with a slash.
  pub base_url: String,
}

/// Replaces process.env and import.meta.env usage with the literal strings for values referenced.
pub struct EnvReplacer<'a> {
  pub replace_env: bool,
  /// Variables to replace where code reads `process.env.NAME`, even if `replace_env` is off.
  pub inlined_env: Option<&'a HashMap<JsWord, JsWord>>,
  /// Replaces `import.meta.env`, when set. Unlike `process.env`, it doesn't exist at runtime, so
  /// it's replaced in every environment, and a variable that isn't defined is `undefined`.
  pub import_meta_env: Option<ImportMetaEnv>,
  pub is_browser: bool,
  pub env: &'a HashMap<JsWord, JsWord>,
  pub used_env: &'a mut HashSet<JsWord>,
  pub source_map: Lrc<swc_core::common::SourceMap>,
  pub diagnostics: &'a mut Vec<Diagnostic>,
  pub unresolved_mark: Mark,
}

impl<'a> VisitMut for EnvReplacer<'a> {
  fn visit_mut_expr(&mut self, node: &mut Expr) {
    // Replace assignments to process.browser with `true`
    // TODO: this seems questionable but we did it in the JS version??
    if let Some(value) = self.replace_browser_assignment(&node) {
      *node = value;
      return;
    }

    if let Some(replacement) = self.replace_import_meta_env(node) {
      *node = replacement;
      return;
    }

    // Replace `'foo' in process.env` with a boolean.
    match &node {
      Expr::Bin(binary) if binary.op == BinaryOp::In => {
        if let (Expr::Lit(Lit::Str(left)), Expr::Member(member)) = (&*binary.left, &*binary.right) {
          if match_member_expr(member, vec!["process", "env"], self.unresolved_mark) {
            self.used_env.insert(left.value.to_string_lossy().into());
            *node = Expr::Lit(Lit::Bool(Bool {
              value: self.env.contains_key(&left.value),
              span: DUMMY_SP,
            }));
            return;
          }
        }
      }
      _ => {}
    }

    if let Expr::Member(member) = node {
      if self.is_browser
        && match_member_expr(member, vec!["process", "browser"], self.unresolved_mark)
      {
        *node = Expr::Lit(Lit::Bool(Bool {
          value: true,
          span: DUMMY_SP,
        }));
        return;
      }

      if !self.replace_env {
        if let Some(inlined) = self.inlined_env
          && let Expr::Member(obj) = &*member.obj
          && match_member_expr(obj, vec!["process", "env"], self.unresolved_mark)
          && let Some((name, _)) = match_property_name(member)
          && let Some(value) = inlined.get(&name)
        {
          *node = Expr::Lit(Lit::Str(value.clone().into()));
          return;
        }
        node.visit_mut_children_with(self);
        return;
      }

      if let Expr::Member(obj) = &*member.obj {
        if match_member_expr(obj, vec!["process", "env"], self.unresolved_mark) {
          if let Some((sym, _)) = match_property_name(member) {
            if let Some(replacement) = self.replace(&sym, true) {
              *node = replacement;
              return;
            }
          }
        }
      }
    }

    if let Expr::Assign(assign) = node {
      if !self.replace_env {
        node.visit_mut_children_with(self);
        return;
      }

      // process.env.FOO = ...;
      if let AssignTarget::Simple(SimpleAssignTarget::Member(member)) = &assign.left {
        if let Expr::Member(obj) = &*member.obj {
          if match_member_expr(obj, vec!["process", "env"], self.unresolved_mark) {
            self.emit_mutating_error(assign.span);
            assign.right.visit_mut_with(self);
            *node = *assign.right.clone();
            return;
          }
        }
      }

      if let Expr::Member(member) = &*assign.right {
        if assign.op == AssignOp::Assign
          && match_member_expr(member, vec!["process", "env"], self.unresolved_mark)
        {
          let pat = match &assign.left {
            // ({x, y, z, ...} = process.env);
            AssignTarget::Simple(SimpleAssignTarget::Ident(ident)) => {
              Some(Pat::Ident(ident.clone()))
            }
            // foo = process.env;
            AssignTarget::Pat(AssignTargetPat::Object(obj)) => Some(obj.clone().into()),
            _ => None,
          };
          if let Some(pat) = pat {
            let mut decls = vec![];
            self.collect_pat_bindings(&pat, &mut decls);

            let mut exprs: Vec<Box<Expr>> = decls
              .iter()
              .map(|decl| {
                Box::new(Expr::Assign(AssignExpr {
                  span: DUMMY_SP,
                  op: AssignOp::Assign,
                  left: decl.name.clone().try_into().unwrap(),
                  right: Box::new(if let Some(init) = &decl.init {
                    *init.clone()
                  } else {
                    Expr::Ident(get_undefined_ident(self.unresolved_mark))
                  }),
                }))
              })
              .collect();

            exprs.push(Box::new(Expr::Object(ObjectLit {
              span: DUMMY_SP,
              props: vec![],
            })));

            *node = Expr::Seq(SeqExpr {
              span: assign.span,
              exprs,
            });
            return;
          }
        }
      }
    }

    if self.replace_env {
      match &node {
        // e.g. delete process.env.SOMETHING
        Expr::Unary(UnaryExpr { op: UnaryOp::Delete, arg, span, .. }) |
        // e.g. process.env.UPDATE++
        Expr::Update(UpdateExpr { arg, span, .. }) => {
          if let Expr::Member(MemberExpr { obj, .. }) = &**arg {
            if let Expr::Member(member) = &**obj {
              if match_member_expr(member, vec!["process", "env"], self.unresolved_mark) {
                self.emit_mutating_error(*span);
                *node = match &node {
                  Expr::Unary(_) => Expr::Lit(Lit::Bool(Bool { span: *span, value: true })),
                  Expr::Update(_) => {
                    // TODO: This can be written to run in-place to make it more efficient
                    let mut replacement = *arg.clone();
                    replacement.visit_mut_with(self);
                    replacement
                  }
                  _ => unreachable!()
                };
              }
            }
          }
        },
        _ => {}
      }
    }

    node.visit_mut_children_with(self);
  }

  fn visit_mut_var_decl(&mut self, node: &mut VarDecl) {
    if !self.replace_env {
      node.visit_mut_children_with(self);
      return;
    }

    let mut decls = vec![];
    for decl in &node.decls {
      if let Some(init) = &decl.init {
        if let Expr::Member(member) = &**init {
          if match_member_expr(member, vec!["process", "env"], self.unresolved_mark) {
            self.collect_pat_bindings(&decl.name, &mut decls);
            continue;
          }
        }
      }

      let mut decl = decl.clone();
      decl.visit_mut_with(self);
      decls.push(decl);
    }

    *node = VarDecl {
      span: node.span,
      kind: node.kind,
      decls,
      declare: node.declare,
      ctxt: node.ctxt,
    };
  }
}

impl<'a> EnvReplacer<'a> {
  /// The replacement of `node` if it reads `import.meta.env`: `import.meta.env.FOO`,
  /// `'FOO' in import.meta.env`, or `import.meta.env` itself.
  fn replace_import_meta_env(&mut self, node: &Expr) -> Option<Expr> {
    let meta = self.import_meta_env.as_ref()?;
    match node {
      Expr::Bin(binary) if binary.op == BinaryOp::In && is_import_meta_env(&binary.right) => {
        let Expr::Lit(Lit::Str(name)) = &*binary.left else {
          return None;
        };
        let name = JsWord::from(&*name.value.to_string_lossy());
        let value = builtin(meta, &name).is_some() || {
          self.used_env.insert(name.clone());
          self.env.contains_key(&name)
        };
        Some(Expr::Lit(Lit::Bool(Bool {
          value,
          span: DUMMY_SP,
        })))
      }
      Expr::Member(member) if is_import_meta_env(&member.obj) => {
        let (name, _) = match_property_name(member)?;
        if let Some(value) = builtin(meta, &name) {
          return Some(value);
        }
        Some(match self.replace(&name, false) {
          Some(value) => value,
          None => Expr::Ident(get_undefined_ident(self.unresolved_mark)),
        })
      }
      _ if is_import_meta_env(node) => {
        // Only the built-ins: the environment variables are the build's, which can include
        // secrets, so code that enumerates them must not put them all in its output.
        let names = ["BASE_URL", "MODE", "DEV", "PROD", "SSR"];
        let prop = |name: &str, value: Expr| {
          PropOrSpread::Prop(Box::new(Prop::KeyValue(KeyValueProp {
            key: PropName::Str(name.into()),
            value: Box::new(value),
          })))
        };
        let props: Vec<PropOrSpread> = names
          .into_iter()
          .map(|name| prop(name, builtin(meta, name).unwrap()))
          .collect();
        Some(Expr::Object(ObjectLit {
          span: DUMMY_SP,
          props,
        }))
      }
      _ => None,
    }
  }

  /// If an expression matches `process.browser = ...` then the RHS is replaced with
  /// `true` when `is_browser` is set to true.
  ///
  /// This likely doesn't make sense so it should be deprecated in the future.
  fn replace_browser_assignment(&mut self, node: &Expr) -> Option<Expr> {
    let Expr::Assign(assign) = node else {
      return None;
    };
    let AssignTarget::Simple(SimpleAssignTarget::Member(member)) = &assign.left else {
      return None;
    };

    if !self.is_browser
      || !match_member_expr(member, vec!["process", "browser"], self.unresolved_mark)
    {
      return None;
    }

    let mut res = assign.clone();
    res.right = Box::new(Expr::Lit(Lit::Bool(Bool {
      value: true,
      span: DUMMY_SP,
    })));
    Some(Expr::Assign(res))
  }

  fn replace(&mut self, sym: &JsWord, fallback_undefined: bool) -> Option<Expr> {
    if let Some(val) = self.env.get(sym) {
      self.used_env.insert(sym.clone());
      return Some(Expr::Lit(Lit::Str(Str {
        span: DUMMY_SP,
        value: val.clone().into(),
        raw: None,
      })));
    } else if fallback_undefined {
      match sym as &str {
        // don't replace process.env.hasOwnProperty with undefined
        "hasOwnProperty"
        | "isPrototypeOf"
        | "propertyIsEnumerable"
        | "toLocaleString"
        | "toSource"
        | "toString"
        | "valueOf" => {}
        _ => {
          self.used_env.insert(sym.clone());
          return Some(Expr::Ident(get_undefined_ident(self.unresolved_mark)));
        }
      };
    }
    None
  }

  fn collect_pat_bindings(&mut self, pat: &Pat, decls: &mut Vec<VarDeclarator>) {
    match pat {
      Pat::Object(object) => {
        for prop in &object.props {
          match prop {
            ObjectPatProp::KeyValue(kv) => {
              let key = match &kv.key {
                PropName::Ident(ident) => Some(ident.sym.clone()),
                PropName::Str(str) => Some(str.value.to_string_lossy().into()),
                // Non-static. E.g. computed property.
                _ => None,
              };

              decls.push(VarDeclarator {
                span: DUMMY_SP,
                name: {
                  // TODO: This can be written to run in-place to make it more efficient
                  let mut replacement = *kv.value.clone();
                  replacement.visit_mut_with(self);
                  replacement
                },
                init: if let Some(key) = key {
                  self.replace(&key, false).map(Box::new)
                } else {
                  None
                },
                definite: false,
              });
            }
            ObjectPatProp::Assign(assign) => {
              // let {x} = process.env;
              // let {x = 2} = process.env;
              decls.push(VarDeclarator {
                span: DUMMY_SP,
                name: Pat::Ident(BindingIdent::from(assign.key.clone())),
                init: if let Some(init) = self.replace(&assign.key.sym, false) {
                  Some(Box::new(init))
                } else {
                  // TODO: This can be written to run in-place to make it more efficient
                  let mut replacement = assign.value.clone();
                  replacement.visit_mut_with(self);
                  replacement
                },
                definite: false,
              })
            }
            ObjectPatProp::Rest(rest) => {
              if let Pat::Ident(ident) = &*rest.arg {
                decls.push(VarDeclarator {
                  span: DUMMY_SP,
                  name: Pat::Ident(ident.clone()),
                  init: Some(Box::new(Expr::Object(ObjectLit {
                    span: DUMMY_SP,
                    props: vec![],
                  }))),
                  definite: false,
                })
              }
            }
          }
        }
      }
      Pat::Ident(ident) => decls.push(VarDeclarator {
        span: DUMMY_SP,
        name: Pat::Ident(ident.clone()),
        init: Some(Box::new(Expr::Object(ObjectLit {
          span: DUMMY_SP,
          props: vec![],
        }))),
        definite: false,
      }),
      _ => {}
    }
  }

  fn emit_mutating_error(&mut self, span: swc_core::common::Span) {
    self.diagnostics.push(diagnostic(
      "Mutating process.env is not supported",
      vec![highlight(&self.source_map, span)],
      DiagnosticSeverity::SourceError,
    ));
  }
}

#[cfg(test)]
mod test {
  use crate::transformer::test_utils::{RunTestContext, RunVisitResult, run_visit};

  use super::*;

  fn make_env_replacer<'a>(
    run_test_context: RunTestContext,
    env: &'a HashMap<JsWord, JsWord>,
    used_env: &'a mut HashSet<JsWord>,
    diagnostics: &'a mut Vec<Diagnostic>,
  ) -> EnvReplacer<'a> {
    EnvReplacer {
      replace_env: true,
      inlined_env: None,
      import_meta_env: None,
      is_browser: true,
      env,
      used_env,
      source_map: run_test_context.source_map.clone(),
      diagnostics,
      unresolved_mark: run_test_context.unresolved_mark,
    }
  }

  fn import_meta_env() -> Option<ImportMetaEnv> {
    Some(ImportMetaEnv {
      mode: "production",
      dev: false,
      ssr: false,
      base_url: "/app/".into(),
    })
  }

  #[test]
  fn test_replace_import_meta_env() {
    let mut env: HashMap<JsWord, JsWord> = HashMap::new();
    env.insert("API_URL".into(), "https://api.example.com".into());
    let mut used_env = HashSet::new();
    let mut diagnostics = Vec::new();

    let RunVisitResult { output_code, .. } = run_visit(
      r#"
const url = import.meta.env.API_URL;
const missing = import.meta.env['MISSING'];
const mode = import.meta.env.MODE;
if (import.meta.env.DEV) dev();
const flags = [import.meta.env.PROD, import.meta.env.SSR, import.meta.env.BASE_URL];
const has = ['API_URL' in import.meta.env, 'MISSING' in import.meta.env, 'DEV' in import.meta.env];
const other = import.meta.url;
"#,
      |run_test_context: RunTestContext| EnvReplacer {
        import_meta_env: import_meta_env(),
        ..make_env_replacer(run_test_context, &env, &mut used_env, &mut diagnostics)
      },
    );

    assert_eq!(
      output_code,
      r#"const url = "https://api.example.com";
const missing = undefined;
const mode = "production";
if (false) dev();
const flags = [
    true,
    false,
    "/app/"
];
const has = [
    true,
    false,
    true
];
const other = import.meta.url;
"#
    );
    assert_eq!(
      used_env,
      ["API_URL", "MISSING"]
        .iter()
        .map(|s| (*s).into())
        .collect::<HashSet<JsWord>>()
    );
    assert_eq!(diagnostics, vec![]);
  }

  #[test]
  fn test_replace_import_meta_env_object() {
    let mut env: HashMap<JsWord, JsWord> = HashMap::new();
    env.insert("SECRET".into(), "1".into());
    let mut used_env = HashSet::new();
    let mut diagnostics = Vec::new();
    let RunVisitResult { output_code, .. } =
      run_visit("const env = import.meta.env;", |run_test_context| {
        EnvReplacer {
          import_meta_env: import_meta_env(),
          ..make_env_replacer(run_test_context, &env, &mut used_env, &mut diagnostics)
        }
      });
    // Only the built-ins: the build's environment variables aren't enumerable.
    assert_eq!(
      output_code,
      r#"const env = {
    "BASE_URL": "/app/",
    "MODE": "production",
    "DEV": false,
    "PROD": true,
    "SSR": false
};
"#
    );
  }

  #[test]
  fn test_replacer_disabled() {
    let env: HashMap<JsWord, JsWord> = HashMap::new();
    let mut used_env = HashSet::new();
    let mut diagnostics = Vec::new();

    let RunVisitResult { output_code, .. } = run_visit(
      r#"process.browser = '1234';
console.log('thing' in process.env);
const isTest = process.env.IS_TEST === "true";
const { package, IS_TEST: isTest2, ...other } = process.env;
"#,
      |run_test_context: RunTestContext| EnvReplacer {
        replace_env: false,
        inlined_env: None,
        import_meta_env: None,
        is_browser: true,
        env: &env,
        used_env: &mut used_env,
        source_map: run_test_context.source_map.clone(),
        diagnostics: &mut diagnostics,
        unresolved_mark: run_test_context.unresolved_mark,
      },
    );

    // transforms the inline value
    // TODO: This behaviour is wrong, nothing should be changed on this case
    assert_eq!(
      output_code,
      r#"process.browser = true;
console.log(false);
const isTest = process.env.IS_TEST === "true";
const { package, IS_TEST: isTest2, ...other } = process.env;
"#,
    );
  }

  #[test]
  fn test_inlined_env() {
    let env = HashMap::from([("NODE_ENV".into(), "production".into())]);
    let mut used_env = HashSet::new();
    let mut diagnostics = Vec::new();

    let RunVisitResult { output_code, .. } = run_visit(
      r#"
if (process.env.NODE_ENV !== 'production') dev(process.env['NODE_ENV']);
console.log(process.env.PORT);
process.env.NODE_ENV = 'test';
"#,
      |run_test_context: RunTestContext| EnvReplacer {
        replace_env: false,
        inlined_env: Some(&env),
        ..make_env_replacer(run_test_context, &env, &mut used_env, &mut diagnostics)
      },
    );

    assert_eq!(
      output_code,
      r#"if ("production" !== 'production') dev("production");
console.log(process.env.PORT);
process.env.NODE_ENV = 'test';
"#
    );
  }

  // TODO: This behaviour should be removed and will be disabled for canary builds.
  #[test]
  fn test_replace_browser_assignments() {
    let env: HashMap<JsWord, JsWord> = HashMap::new();
    let mut used_env = HashSet::new();
    let mut diagnostics = Vec::new();

    let RunVisitResult { output_code, .. } = run_visit(
      r#"
process.browser = '1234';
other = '1234';
console.log(process.browser = false);
console.log(other = false);
    "#,
      |run_test_context: RunTestContext| {
        make_env_replacer(run_test_context, &env, &mut used_env, &mut diagnostics)
      },
    );

    // transforms the inline value
    assert_eq!(
      output_code,
      r#"process.browser = true;
other = '1234';
console.log(process.browser = true);
console.log(other = false);
"#
    );
    // tracks that the variable was used
    assert_eq!(used_env, HashSet::new());
    assert_eq!(diagnostics, vec![]);
  }

  #[test]
  fn test_replace_env_assignments() {
    let env: HashMap<JsWord, JsWord> = HashMap::new();
    let mut used_env = HashSet::new();
    let mut diagnostics = Vec::new();

    let RunVisitResult { output_code, .. } = run_visit(
      r#"
process.env = {};
    "#,
      |run_test_context: RunTestContext| {
        make_env_replacer(run_test_context, &env, &mut used_env, &mut diagnostics)
      },
    );

    // transforms the inline value
    assert_eq!(
      output_code,
      r#"process.env = {};
"#
    );
    // tracks that the variable was used
    assert_eq!(used_env, HashSet::new());
    assert_eq!(diagnostics, vec![]);
  }

  #[test]
  fn test_replace_env_member_assignments() {
    let env: HashMap<JsWord, JsWord> = HashMap::new();
    let mut used_env = HashSet::new();
    let mut diagnostics = Vec::new();

    let RunVisitResult { output_code, .. } = run_visit(
      r#"
process.env.PROP = 'other';
delete process.env.PROP;
process.env.PROP++;
    "#,
      |run_test_context: RunTestContext| {
        make_env_replacer(run_test_context, &env, &mut used_env, &mut diagnostics)
      },
    );

    // transforms the inline value
    assert_eq!(
      output_code,
      r#"'other';
true;
undefined;
"#
    );
    // tracks that the variable was used
    assert_eq!(used_env, HashSet::from(["PROP".into()]));
    assert_eq!(diagnostics.len(), 3);
    assert_eq!(
      diagnostics[0].message,
      "Mutating process.env is not supported"
    );
    assert_eq!(
      diagnostics[1].message,
      "Mutating process.env is not supported"
    );
    assert_eq!(
      diagnostics[2].message,
      "Mutating process.env is not supported"
    );
  }

  #[test]
  fn test_replace_env_in_expressions() {
    let mut env: HashMap<JsWord, JsWord> = HashMap::new();
    let mut used_env = HashSet::new();
    let mut diagnostics = Vec::new();

    env.insert("foo".into(), "foo".into());

    let RunVisitResult { output_code, .. } = run_visit(
      r#"
console.log(foo = process.env);
const x = ({ foo, ...others } = process.env);
    "#,
      |run_test_context: RunTestContext| {
        make_env_replacer(run_test_context, &env, &mut used_env, &mut diagnostics)
      },
    );

    // TODO: This seems wrong as there's an extra trailing object
    assert_eq!(
      output_code,
      r#"console.log(foo = {}, {});
const x = (foo = "foo", others = {}, {});
"#
    );
    // tracks that the variable was used
    assert_eq!(used_env, HashSet::from(["foo".into()]));
    assert_eq!(diagnostics.len(), 0);
  }

  #[test]
  fn test_replace_process_dot_browser() {
    let env: HashMap<JsWord, JsWord> = HashMap::new();
    let mut used_env = HashSet::new();
    let mut diagnostics = Vec::new();

    let RunVisitResult { output_code, .. } = run_visit(
      r#"
console.log(process.browser);
function run(enabled = process.browser) {}
    "#,
      |run_test_context: RunTestContext| {
        make_env_replacer(run_test_context, &env, &mut used_env, &mut diagnostics)
      },
    );

    // transforms the inline value
    assert_eq!(
      output_code,
      r#"console.log(true);
function run(enabled = true) {}
"#
    );
    // tracks that the variable was used
    assert_eq!(used_env, HashSet::new());
    assert_eq!(diagnostics, vec![]);
  }

  #[test]
  fn test_replace_foo_in_process_env() {
    let mut env: HashMap<JsWord, JsWord> = HashMap::new();
    let mut used_env = HashSet::new();
    let mut diagnostics = Vec::new();

    env.insert("thing".into(), "here".into());

    let RunVisitResult { output_code, .. } = run_visit(
      r#"
console.log('thing' in process.env);
console.log('other' in process.env);
    "#,
      |run_test_context: RunTestContext| {
        make_env_replacer(run_test_context, &env, &mut used_env, &mut diagnostics)
      },
    );

    // transforms the inline value
    assert_eq!(
      output_code,
      r#"console.log(true);
console.log(false);
"#
    );
    // tracks that the variable was used
    assert_eq!(used_env, HashSet::from(["thing".into(), "other".into()]));
    assert_eq!(diagnostics, vec![]);
  }

  #[test]
  fn test_unrelated_code_is_not_affected() {
    let env: HashMap<JsWord, JsWord> = HashMap::new();
    let mut used_env = HashSet::new();
    let mut diagnostics = Vec::new();

    let RunVisitResult { output_code, .. } = run_visit(
      r#"
const isTest = process.something;
const version = process.env.hasOwnProperty('version');
    "#,
      |run_test_context: RunTestContext| {
        make_env_replacer(run_test_context, &env, &mut used_env, &mut diagnostics)
      },
    );

    // transforms the inline value
    assert_eq!(
      output_code,
      r#"const isTest = process.something;
const version = process.env.hasOwnProperty('version');
"#
    );
    // tracks that the variable was used
    assert_eq!(used_env, HashSet::new());
    assert_eq!(diagnostics, vec![]);
  }

  #[test]
  fn test_replace_env_has_the_variable() {
    let mut env: HashMap<JsWord, JsWord> = HashMap::new();
    let mut used_env = HashSet::new();
    let mut diagnostics = Vec::new();

    env.insert("IS_TEST".into(), "true".into());
    env.insert("VERSION".into(), "1.2.3".into());
    env.insert("package".into(), "parcel".into());

    let RunVisitResult { output_code, .. } = run_visit(
      r#"
const isTest = process.env.IS_TEST === "true";
const version = process.env['VERSION'];
const { package, IS_TEST: isTest2 } = process.env;
    "#,
      |run_test_context: RunTestContext| {
        make_env_replacer(run_test_context, &env, &mut used_env, &mut diagnostics)
      },
    );

    // transforms the inline value
    assert_eq!(
      output_code,
      r#"const isTest = "true" === "true";
const version = "1.2.3";
const package = "parcel", isTest2 = "true";
"#
    );
    // tracks that the variable was used
    assert_eq!(
      used_env,
      ["package", "IS_TEST", "VERSION"]
        .iter()
        .map(|s| (*s).into())
        .collect::<HashSet<JsWord>>()
    );
    assert_eq!(diagnostics, vec![]);
  }

  #[test]
  fn test_replace_env_rest_spread() {
    let mut env: HashMap<JsWord, JsWord> = HashMap::new();
    let mut used_env = HashSet::new();
    let mut diagnostics = Vec::new();

    env.insert("package".into(), "parcel".into());

    let RunVisitResult { output_code, .. } = run_visit(
      r#"
const { package, ...other } = process.env;
    "#,
      |run_test_context: RunTestContext| {
        make_env_replacer(run_test_context, &env, &mut used_env, &mut diagnostics)
      },
    );

    // transforms the inline value
    assert_eq!(
      output_code,
      r#"const package = "parcel", other = {};
"#
    );
    // tracks that the variable was used
    assert_eq!(
      used_env,
      ["package"]
        .iter()
        .map(|s| (*s).into())
        .collect::<HashSet<JsWord>>()
    );
    assert_eq!(diagnostics, vec![]);
  }

  #[test]
  fn test_assign_env_to_variable() {
    let mut env: HashMap<JsWord, JsWord> = HashMap::new();
    let mut used_env = HashSet::new();
    let mut diagnostics = Vec::new();

    env.insert("A".into(), "A".into());
    env.insert("B".into(), "B".into());
    env.insert("C".into(), "C".into());

    let RunVisitResult { output_code, .. } = run_visit(
      r#"
const env = process.env;
    "#,
      |run_test_context: RunTestContext| {
        make_env_replacer(run_test_context, &env, &mut used_env, &mut diagnostics)
      },
    );

    // transforms the inline value
    assert_eq!(
      output_code,
      r#"const env = {};
"#
    );
    // tracks that the variable was used
    assert_eq!(used_env, HashSet::new());
    assert_eq!(diagnostics, vec![]);
  }
}

/// Whether `expr` is `import.meta.env`.
fn is_import_meta_env(expr: &Expr) -> bool {
  let Expr::Member(member) = expr else {
    return false;
  };
  matches!(
    &*member.obj,
    Expr::MetaProp(MetaPropExpr {
      kind: MetaPropKind::ImportMeta,
      ..
    })
  ) && match_property_name(member).is_some_and(|(name, _)| name == "env")
}

/// The value of `import.meta.env`'s built-in `name`, if it is one.
fn builtin(meta: &ImportMetaEnv, name: &str) -> Option<Expr> {
  let bool = |value| {
    Some(Expr::Lit(Lit::Bool(Bool {
      value,
      span: DUMMY_SP,
    })))
  };
  let str = |value: &str| Some(Expr::Lit(Lit::Str(value.into())));
  match name {
    "MODE" => str(meta.mode),
    "DEV" => bool(meta.dev),
    "PROD" => bool(!meta.dev),
    "SSR" => bool(meta.ssr),
    "BASE_URL" => str(&meta.base_url),
    _ => None,
  }
}
