use swc_core::{
  common::{DUMMY_SP, FileName, Mark, Span, SyntaxContext, sync::Lrc},
  ecma::{
    ast::*,
    parser::{EsSyntax, Parser, StringInput, Syntax, lexer::Lexer, unstable::Token},
    visit::{VisitMut, VisitMutWith},
  },
};

use crate::transformer::utils::*;

/// Replaces what a target defines (see `parcel_core::Defines`) with their
/// expressions, like esbuild's `define`: global identifiers (`__DEV__`) and member paths rooted in
/// one (`process.browser`) or in `import.meta` (`import.meta.env.API_URL`), wherever they're read. Declared variables of the same name, and
/// assignments, are left alone.
pub struct DefineReplacer {
  /// Each define's path, and its expression.
  defines: Vec<(Vec<String>, Expr)>,
  unresolved_mark: Mark,
}

impl DefineReplacer {
  /// The replacer of `defines`, by name or member path, whose expressions are parsed here, and an
  /// error for each name that isn't an identifier or member path, or expression that doesn't parse.
  pub fn new(
    defines: &parcel_core::Defines,
    source_map: &Lrc<swc_core::common::SourceMap>,
    unresolved_mark: Mark,
  ) -> (DefineReplacer, Vec<Diagnostic>) {
    let mut diagnostics = Vec::new();
    let mut parsed = Vec::new();
    for (name, source) in defines.iter() {
      let path: Vec<String> = name.split('.').map(String::from).collect();
      if path.iter().any(|part| !is_identifier(part)) {
        diagnostics.push(error(format!(
          "The define {name:?} isn't an identifier or member path, like `__DEV__`, `process.browser` or `import.meta.env.API_URL`"
        )));
        continue;
      }
      match parse_expression(source, source_map) {
        Some(mut expr) => {
          // The expression's own globals, such as `globalThis` in `globalThis.config`, are
          // unresolved references, as if they were written in the module.
          expr.visit_mut_with(&mut Unresolved(unresolved_mark));
          parsed.push((path, expr));
        }
        None => diagnostics.push(error(format!(
          "The define {name:?} isn't a JavaScript expression: {source:?}"
        ))),
      }
    }
    let replacer = DefineReplacer {
      defines: parsed,
      unresolved_mark,
    };
    (replacer, diagnostics)
  }

  pub fn is_empty(&self) -> bool {
    self.defines.is_empty()
  }

  /// The expression of what `expr` reads, if it reads something defined.
  fn replacement(&self, expr: &Expr) -> Option<Expr> {
    if !matches!(expr, Expr::Ident(_) | Expr::Member(_) | Expr::MetaProp(_)) {
      return None;
    }
    self
      .defines
      .iter()
      .find(|(path, _)| self.reads(expr, path))
      .map(|(_, replacement)| replacement.clone())
  }

  /// Whether `expr` reads `path`: a global identifier, `import.meta`, or a property of one.
  fn reads(&self, expr: &Expr, path: &[String]) -> bool {
    match (expr, path) {
      (Expr::Ident(ident), [name]) => {
        ident.sym == **name && is_unresolved(ident, self.unresolved_mark)
      }
      (
        Expr::MetaProp(MetaPropExpr {
          kind: MetaPropKind::ImportMeta,
          ..
        }),
        [import, meta],
      ) => import == "import" && meta == "meta",
      (Expr::Member(member), [object @ .., property]) if !object.is_empty() => {
        match_property_name(member).is_some_and(|(name, _)| name == **property)
          && self.reads(&member.obj, object)
      }
      _ => false,
    }
  }
}

impl VisitMut for DefineReplacer {
  fn visit_mut_expr(&mut self, node: &mut Expr) {
    if let Some(replacement) = self.replacement(node) {
      *node = replacement;
      return;
    }
    node.visit_mut_children_with(self);
  }

  fn visit_mut_prop(&mut self, node: &mut Prop) {
    // `{__DEV__}` reads the global too.
    if let Prop::Shorthand(ident) = node {
      if let Some(value) = self.replacement(&Expr::Ident(ident.clone())) {
        *node = Prop::KeyValue(KeyValueProp {
          key: PropName::Ident(IdentName::new(ident.sym.clone(), ident.span)),
          value: Box::new(value),
        });
        return;
      }
    }
    node.visit_mut_children_with(self);
  }
}

/// Marks identifiers as unresolved references, and removes spans, which point into the expression's
/// source rather than the module's.
struct Unresolved(Mark);

impl VisitMut for Unresolved {
  fn visit_mut_ident(&mut self, ident: &mut Ident) {
    ident.ctxt = SyntaxContext::empty().apply_mark(self.0);
    ident.span = DUMMY_SP;
  }

  fn visit_mut_span(&mut self, span: &mut Span) {
    *span = DUMMY_SP;
  }
}

fn parse_expression(source: &str, source_map: &Lrc<swc_core::common::SourceMap>) -> Option<Expr> {
  let source_file = source_map.new_source_file(
    Lrc::new(FileName::Custom("define".into())),
    source.to_owned(),
  );
  let lexer = Lexer::new(
    Syntax::Es(EsSyntax::default()),
    Default::default(),
    StringInput::from(&*source_file),
    None,
  );
  let mut parser = Parser::new_from(lexer);
  let expr = parser.parse_expr().ok()?;
  // Nothing may follow the expression, and it must have parsed without recovering from errors.
  if !parser.take_errors().is_empty() || parser.input_mut().cur() != Token::Eof {
    return None;
  }
  Some(*expr)
}

fn is_identifier(name: &str) -> bool {
  let mut chars = name.chars();
  chars
    .next()
    .is_some_and(|c| c == '$' || c == '_' || c.is_alphabetic())
    && chars.all(|c| c == '$' || c == '_' || c.is_alphanumeric())
}

fn error(message: String) -> Diagnostic {
  diagnostic(message, vec![], DiagnosticSeverity::Error)
}

#[cfg(test)]
mod test {
  use crate::transformer::test_utils::{RunTestContext, RunVisitResult, run_visit};

  use super::*;

  fn replace(code: &str, defines: &[(&str, &str)]) -> (String, Vec<Diagnostic>) {
    let defines = parcel_core::Defines::new(
      defines
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string())),
    );
    let mut diagnostics = Vec::new();
    let RunVisitResult { output_code, .. } = run_visit(code, |context: RunTestContext| {
      let (replacer, errors) =
        DefineReplacer::new(&defines, &context.source_map, context.unresolved_mark);
      diagnostics = errors;
      replacer
    });
    (output_code, diagnostics)
  }

  #[test]
  fn replaces_global_identifiers_and_member_paths() {
    let (code, diagnostics) = replace(
      r#"
if (__DEV__) log(__VERSION__);
const browser = process.browser;
const config = { __DEV__, debug: window.app.debug, other: window.app.other };
const api = API;
"#,
      &[
        ("__DEV__", "false"),
        ("__VERSION__", "'1.0.0'"),
        ("process.browser", "true"),
        ("window.app.debug", "{ level: 1 }"),
        ("API", "globalThis.api"),
      ],
    );
    assert_eq!(diagnostics, vec![]);
    assert_eq!(
      code,
      r#"if (false) log('1.0.0');
const browser = true;
const config = {
    __DEV__: false,
    debug: {
        level: 1
    },
    other: window.app.other
};
const api = globalThis.api;
"#
    );
  }

  #[test]
  fn replaces_paths_rooted_in_import_meta() {
    let (code, diagnostics) = replace(
      r#"
const a = [import.meta.env.TSS_BASE, process.env['TSS_BASE'], import.meta.env.OTHER, import.meta.url];
"#,
      &[
        ("import.meta.env.TSS_BASE", "'/base/'"),
        ("process.env.TSS_BASE", "'/base/'"),
      ],
    );
    assert_eq!(diagnostics, vec![]);
    assert_eq!(
      code,
      r#"const a = [
    '/base/',
    '/base/',
    import.meta.env.OTHER,
    import.meta.url
];
"#
    );
  }

  #[test]
  fn leaves_declared_variables_and_assignments_alone() {
    let (code, diagnostics) = replace(
      r#"
function f(__DEV__) { return __DEV__; }
const process = { browser: false };
const browser = process.browser;
__DEV__ = true;
const obj = { __DEV__: 1 };
const prop = obj.__DEV__;
"#,
      &[("__DEV__", "false"), ("process.browser", "true")],
    );
    assert_eq!(diagnostics, vec![]);
    assert_eq!(
      code,
      r#"function f(__DEV__) {
    return __DEV__;
}
const process = {
    browser: false
};
const browser = process.browser;
__DEV__ = true;
const obj = {
    __DEV__: 1
};
const prop = obj.__DEV__;
"#
    );
  }

  #[test]
  fn reports_invalid_names_and_expressions() {
    let (code, diagnostics) = replace(
      "const a = [A, B, C];",
      &[("A", "1 +"), ("B", "1; 2"), ("C-D", "3"), ("C", "3")],
    );
    assert_eq!(code, "const a = [\n    A,\n    B,\n    3\n];\n");
    let messages: Vec<&str> = diagnostics.iter().map(|d| d.message.as_str()).collect();
    assert_eq!(messages.len(), 3, "{messages:?}");
    assert!(messages[0].contains("\"A\""), "{messages:?}");
    assert!(messages[1].contains("\"B\""), "{messages:?}");
    assert!(messages[2].contains("\"C-D\""), "{messages:?}");
  }
}
