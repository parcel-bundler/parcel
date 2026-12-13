//! The transform of route modules, the files `routes.ts` names, before Parcel's JS transformer.
//!
//! - In browsers, the exports only servers run (`loader`, `action`, `middleware`, `headers`) are
//!   removed, along with the top-level code only they used, such as an import of a `.server`
//!   module. It's what `babel-dead-code-elimination` does for React Router's Vite plugin: a binding
//!   that was referenced before the exports were removed, and no longer is, is removed too, until
//!   none is left. Bindings that were never referenced are kept, as they may be there for their
//!   side effects.
//! - Everywhere, the component exports (`default`, `ErrorBoundary`, `HydrateFallback`) are wrapped
//!   with React Router's `UNSAFE_with*Props`, which pass them their route's `loaderData`, `params`
//!   and `matches` as props.
//! - In browsers with hot reloading, the module accepts its own updates, and hands them to the
//!   framework's runtime (`framework:hmr`), which updates the router's routes: route modules export
//!   functions other than components (`meta`, `clientLoader`), which React Refresh alone can't
//!   update.
//!
//! The module is parsed with Oxc, but edited as text, so the output is the authored code with
//! pieces removed or wrapped, and its source map maps everything that's left to where it was.

use std::cell::RefCell;
use std::collections::HashSet;

use oxc_allocator::Allocator;
use oxc_ast::ast::{
  AssignmentTarget, BindingPattern, Declaration, ExportDefaultDeclarationKind, ExportSpecifier,
  Expression, ImportDeclarationSpecifier, ModuleExportName, Statement,
};
use oxc_parser::Parser;
use oxc_semantic::{Semantic, SemanticBuilder};
use oxc_span::{GetSpan, SourceType, Span};
use oxc_syntax::symbol::SymbolId;
use string_wizard::{Hires, MagicString, SourceMapOptions};

/// The exports React Router only runs on the server.
pub const SERVER_ONLY_EXPORTS: &[&str] = &["loader", "action", "middleware", "headers"];

#[derive(Debug, Default, Clone, Copy)]
pub struct Options {
  /// Remove the exports only servers run, for a browser.
  pub remove_server_exports: bool,
  /// Accept hot updates, and hand them to the framework's runtime.
  pub hot: bool,
}

#[derive(Debug)]
pub struct Transformed {
  pub code: String,
  /// A source map from `code` to the authored code, named `filename`.
  pub map: String,
}

/// Transforms the route module `source`, at `filename`. Returns `None` when it can't be parsed,
/// leaving Parcel's JS transformer to report the error, or when there's nothing to change.
pub fn transform(source: &str, filename: &str, options: Options) -> Option<Transformed> {
  let allocator = Allocator::default();
  let source_type = SourceType::from_path(filename).unwrap_or_else(|_| SourceType::tsx());
  let parsed = Parser::new(&allocator, source, source_type).parse();
  if parsed.panicked || parsed.diagnostics.has_errors() {
    return None;
  }
  let program = parsed.program;
  let semantic = SemanticBuilder::new()
    .with_build_nodes(true)
    .build(&program)
    .semantic;
  let body = &program.body;

  let exports = export_names(body);
  let mut state = State::new(body);

  if options.remove_server_exports {
    let removed_any = remove_server_exports(body, &mut state);
    if removed_any {
      eliminate_dead_code(body, &semantic, &mut state);
    }
  }

  let mut edits = Edits::new(source, filename);
  state.emit(body, source, &mut edits);
  decorate_components(body, source, &state, &mut edits);
  if options.hot {
    edits.append_hot_footer(&exports);
  }
  if !edits.changed {
    return None;
  }
  Some(edits.finish())
}

/// The names a module exports at runtime: not types, nor `export *`, which can't be known without
/// the other module.
pub fn export_names(body: &[Statement]) -> Vec<String> {
  let mut names = Vec::new();
  for statement in body {
    match statement {
      Statement::ExportDeclaration(export) => {
        names.extend(declaration_names(&export.declaration));
      }
      Statement::ExportNamedDeclaration(export) if export.export_kind.is_value() => {
        names.extend(specifier_names(&export.specifiers));
      }
      Statement::ExportFromDeclaration(export) if export.export_kind.is_value() => {
        names.extend(specifier_names(&export.specifiers));
      }
      Statement::ExportDefaultDeclaration(export) => {
        if !matches!(
          export.declaration,
          ExportDefaultDeclarationKind::TSInterfaceDeclaration(_)
        ) {
          names.push("default".into());
        }
      }
      _ => {}
    }
  }
  names
}

fn declaration_names(declaration: &Declaration) -> Vec<String> {
  match declaration {
    Declaration::VariableDeclaration(variables) => variables
      .declarations
      .iter()
      .flat_map(|declarator| declarator.id.get_binding_identifiers())
      .map(|id| id.name.to_string())
      .collect(),
    Declaration::FunctionDeclaration(function) => {
      function.id.iter().map(|id| id.name.to_string()).collect()
    }
    Declaration::ClassDeclaration(class) => class.id.iter().map(|id| id.name.to_string()).collect(),
    Declaration::TSEnumDeclaration(enumeration) => vec![enumeration.id.name.to_string()],
    _ => Vec::new(),
  }
}

fn specifier_names(specifiers: &[ExportSpecifier]) -> Vec<String> {
  specifiers
    .iter()
    .filter(|specifier| specifier.export_kind.is_value())
    .map(|specifier| export_name(&specifier.exported))
    .collect()
}

fn export_name(name: &ModuleExportName) -> String {
  match name {
    ModuleExportName::IdentifierName(name) => name.name.to_string(),
    ModuleExportName::IdentifierReference(name) => name.name.to_string(),
    ModuleExportName::StringLiteral(literal) => literal.value.to_string(),
  }
}

/// What's removed from each top-level statement: all of it, or some of its parts (an import's
/// specifiers, a variable declaration's declarators, or an export's specifiers).
struct State {
  statements: Vec<StatementState>,
}

#[derive(Default, Clone)]
struct StatementState {
  removed: bool,
  /// Indexed like the statement's parts.
  removed_parts: Vec<bool>,
}

impl State {
  fn new(body: &[Statement]) -> Self {
    State {
      statements: body
        .iter()
        .map(|statement| StatementState {
          removed: false,
          removed_parts: vec![false; parts(statement).len()],
        })
        .collect(),
    }
  }

  fn remove_part(&mut self, statement: usize, part: usize) {
    let state = &mut self.statements[statement];
    state.removed_parts[part] = true;
    // A statement with nothing left goes entirely.
    if state.removed_parts.iter().all(|removed| *removed) {
      state.removed = true;
    }
  }

  /// The ranges of code removed so far, for counting the references that are left.
  fn removed_spans(&self, body: &[Statement]) -> Vec<Span> {
    let mut spans = Vec::new();
    for (statement, state) in body.iter().zip(&self.statements) {
      if state.removed {
        spans.push(statement.span());
        continue;
      }
      for (span, removed) in parts(statement).into_iter().zip(&state.removed_parts) {
        if *removed {
          spans.push(span);
        }
      }
    }
    spans
  }

  /// Writes the removals into `edits`.
  fn emit(&self, body: &[Statement], source: &str, edits: &mut Edits) {
    for (statement, state) in body.iter().zip(&self.statements) {
      let span = statement.span();
      if state.removed {
        edits.remove(span.start, span.end);
        continue;
      }
      if !state.removed_parts.iter().any(|removed| *removed) {
        continue;
      }
      match statement {
        Statement::ImportDeclaration(import) => {
          let specifiers = import
            .specifiers
            .as_deref()
            .map(|s| &s[..])
            .unwrap_or_default();
          let kept: Vec<_> = specifiers
            .iter()
            .zip(&state.removed_parts)
            .filter(|(_, removed)| !**removed)
            .map(|(specifier, _)| specifier)
            .collect();
          let mut clause = Vec::new();
          let mut named = Vec::new();
          for specifier in kept {
            let text = slice(source, specifier.span());
            match specifier {
              ImportDeclarationSpecifier::ImportSpecifier(_) => named.push(text),
              _ => clause.push(text.to_owned()),
            }
          }
          if !named.is_empty() {
            clause.push(format!("{{ {} }}", named.join(", ")));
          }
          let type_keyword = if import.import_kind.is_type() {
            "type "
          } else {
            ""
          };
          // Up to the source, which stays as written, with any attributes after it.
          edits.overwrite(
            span.start,
            import.source.span.start,
            format!("import {type_keyword}{} from ", clause.join(", ")),
          );
        }
        Statement::VariableDeclaration(variables) => {
          remove_list_items(
            &variables
              .declarations
              .iter()
              .map(|declarator| declarator.span)
              .collect::<Vec<_>>(),
            &state.removed_parts,
            edits,
          );
        }
        Statement::ExportDeclaration(export) => {
          if let Declaration::VariableDeclaration(variables) = &export.declaration {
            remove_list_items(
              &variables
                .declarations
                .iter()
                .map(|declarator| declarator.span)
                .collect::<Vec<_>>(),
              &state.removed_parts,
              edits,
            );
          }
        }
        Statement::ExportNamedDeclaration(export) => {
          let kept = kept_specifiers(source, &export.specifiers, &state.removed_parts);
          edits.overwrite(span.start, span.end, format!("export {{ {kept} }};"));
        }
        Statement::ExportFromDeclaration(export) => {
          let kept = kept_specifiers(source, &export.specifiers, &state.removed_parts);
          edits.overwrite(
            span.start,
            export.source.span.start,
            format!("export {{ {kept} }} from "),
          );
        }
        _ => {}
      }
    }
  }
}

fn kept_specifiers(source: &str, specifiers: &[ExportSpecifier], removed: &[bool]) -> String {
  specifiers
    .iter()
    .zip(removed)
    .filter(|(_, removed)| !**removed)
    .map(|(specifier, _)| slice(source, specifier.span))
    .collect::<Vec<_>>()
    .join(", ")
}

/// Removes the `removed` items of a comma separated list, with their commas, keeping at least one.
fn remove_list_items(items: &[Span], removed: &[bool], edits: &mut Edits) {
  let last_kept = removed.iter().rposition(|removed| !*removed);
  for (index, item) in items.iter().enumerate() {
    if !removed[index] {
      continue;
    }
    match last_kept {
      // Up to the next item, with the comma after it.
      Some(last) if index < last => edits.remove(item.start, items[index + 1].start),
      // The items after the last one kept go with the comma before them, at once.
      Some(last) if index == last + 1 => {
        edits.remove(items[last].end, items[items.len() - 1].end);
      }
      _ => {}
    }
  }
}

/// The spans of a statement's removable parts, in order.
fn parts(statement: &Statement) -> Vec<Span> {
  match statement {
    Statement::ImportDeclaration(import) => import
      .specifiers
      .as_deref()
      .map(|specifiers| &specifiers[..])
      .unwrap_or_default()
      .iter()
      .map(GetSpan::span)
      .collect(),
    Statement::VariableDeclaration(variables) => variables
      .declarations
      .iter()
      .map(|declarator| declarator.span)
      .collect(),
    Statement::ExportDeclaration(export) => match &export.declaration {
      Declaration::VariableDeclaration(variables) => variables
        .declarations
        .iter()
        .map(|declarator| declarator.span)
        .collect(),
      _ => Vec::new(),
    },
    Statement::ExportNamedDeclaration(export) => export
      .specifiers
      .iter()
      .map(|specifier| specifier.span)
      .collect(),
    Statement::ExportFromDeclaration(export) => export
      .specifiers
      .iter()
      .map(|specifier| specifier.span)
      .collect(),
    _ => Vec::new(),
  }
}

/// Marks the server-only exports removed. Returns whether there were any.
fn remove_server_exports(body: &[Statement], state: &mut State) -> bool {
  let is_server_only = |name: &str| SERVER_ONLY_EXPORTS.contains(&name);
  let mut removed_any = false;
  // The local names of removed exports, whose properties may be set at the top level, as in
  // `loader.hydrate = true`.
  let mut removed_locals = HashSet::new();
  for (index, statement) in body.iter().enumerate() {
    match statement {
      Statement::ExportDeclaration(export) => match &export.declaration {
        Declaration::FunctionDeclaration(function) => {
          if let Some(id) = &function.id
            && is_server_only(&id.name)
          {
            state.statements[index].removed = true;
            removed_locals.insert(id.name.to_string());
            removed_any = true;
          }
        }
        Declaration::ClassDeclaration(class) => {
          if let Some(id) = &class.id
            && is_server_only(&id.name)
          {
            state.statements[index].removed = true;
            removed_locals.insert(id.name.to_string());
            removed_any = true;
          }
        }
        Declaration::VariableDeclaration(variables) => {
          for (part, declarator) in variables.declarations.iter().enumerate() {
            if let BindingPattern::BindingIdentifier(id) = &declarator.id
              && is_server_only(&id.name)
            {
              state.remove_part(index, part);
              removed_locals.insert(id.name.to_string());
              removed_any = true;
            }
          }
        }
        _ => {}
      },
      Statement::ExportNamedDeclaration(export) => {
        for (part, specifier) in export.specifiers.iter().enumerate() {
          if is_server_only(&export_name(&specifier.exported)) {
            state.remove_part(index, part);
            removed_locals.insert(export_name(&specifier.local));
            removed_any = true;
          }
        }
      }
      Statement::ExportFromDeclaration(export) => {
        for (part, specifier) in export.specifiers.iter().enumerate() {
          if is_server_only(&export_name(&specifier.exported)) {
            state.remove_part(index, part);
            removed_any = true;
          }
        }
      }
      _ => {}
    }
  }
  for (index, statement) in body.iter().enumerate() {
    if let Statement::ExpressionStatement(expression) = statement
      && let Expression::AssignmentExpression(assignment) = &expression.expression
      && let Some(object) = assigned_object(&assignment.left)
      && removed_locals.contains(object)
    {
      state.statements[index].removed = true;
    }
  }
  removed_any
}

/// The object an assignment like `loader.hydrate = true` sets a property of.
fn assigned_object<'a>(target: &'a AssignmentTarget) -> Option<&'a str> {
  let member = match target {
    AssignmentTarget::StaticMemberExpression(member) => &member.object,
    AssignmentTarget::ComputedMemberExpression(member) => &member.object,
    _ => return None,
  };
  match member {
    Expression::Identifier(id) => Some(id.name.as_str()),
    _ => None,
  }
}

/// A top-level declaration that may be dead: an import specifier, a variable declarator, or a
/// function or class that isn't exported.
struct Candidate {
  statement: usize,
  /// The part of the statement, or `None` for all of it.
  part: Option<usize>,
  span: Span,
  symbols: Vec<SymbolId>,
}

/// Removes the declarations that are no longer referenced once the server-only exports are gone,
/// until there are none (see the module docs).
fn eliminate_dead_code(body: &[Statement], semantic: &Semantic, state: &mut State) {
  let scoping = semantic.scoping();
  let nodes = semantic.nodes();
  let mut candidates = Vec::new();
  for (index, statement) in body.iter().enumerate() {
    match statement {
      Statement::ImportDeclaration(import) => {
        for (part, specifier) in import.specifiers.iter().flatten().enumerate() {
          let local = match specifier {
            ImportDeclarationSpecifier::ImportSpecifier(specifier) => &specifier.local,
            ImportDeclarationSpecifier::ImportDefaultSpecifier(specifier) => &specifier.local,
            ImportDeclarationSpecifier::ImportNamespaceSpecifier(specifier) => &specifier.local,
          };
          candidates.push(Candidate {
            statement: index,
            part: Some(part),
            span: specifier.span(),
            symbols: local.symbol_id.get().into_iter().collect(),
          });
        }
      }
      Statement::VariableDeclaration(variables) => {
        for (part, declarator) in variables.declarations.iter().enumerate() {
          candidates.push(Candidate {
            statement: index,
            part: Some(part),
            span: declarator.span,
            symbols: declarator
              .id
              .get_binding_identifiers()
              .iter()
              .filter_map(|id| id.symbol_id.get())
              .collect(),
          });
        }
      }
      Statement::FunctionDeclaration(function) => {
        candidates.push(Candidate {
          statement: index,
          part: None,
          span: function.span,
          symbols: function
            .id
            .iter()
            .filter_map(|id| id.symbol_id.get())
            .collect(),
        });
      }
      Statement::ClassDeclaration(class) => {
        candidates.push(Candidate {
          statement: index,
          part: None,
          span: class.span,
          symbols: class
            .id
            .iter()
            .filter_map(|id| id.symbol_id.get())
            .collect(),
        });
      }
      _ => {}
    }
  }
  // Only what was referenced before can become dead.
  candidates.retain(|candidate| {
    !candidate.symbols.is_empty()
      && candidate
        .symbols
        .iter()
        .all(|&symbol| !scoping.get_resolved_reference_ids(symbol).is_empty())
  });

  let mut removed = vec![false; candidates.len()];
  loop {
    let removed_spans = state.removed_spans(body);
    let is_removed = |span: Span| {
      removed_spans
        .iter()
        .any(|removed| removed.start <= span.start && span.end <= removed.end)
    };
    let mut changed = false;
    for (index, candidate) in candidates.iter().enumerate() {
      if removed[index] || state.statements[candidate.statement].removed {
        continue;
      }
      let is_dead = candidate.symbols.iter().all(|&symbol| {
        scoping
          .get_resolved_reference_ids(symbol)
          .iter()
          .all(|&reference| {
            let span = nodes
              .get_node(scoping.get_reference(reference).node_id())
              .span();
            // References from its own declaration, as in a recursive function, don't count.
            is_removed(span)
              || (candidate.span.start <= span.start && span.end <= candidate.span.end)
          })
      });
      if is_dead {
        removed[index] = true;
        changed = true;
        match candidate.part {
          Some(part) => state.remove_part(candidate.statement, part),
          None => state.statements[candidate.statement].removed = true,
        }
      }
    }
    if !changed {
      break;
    }
  }
}

/// Wraps the component exports with React Router's `UNSAFE_with*Props`.
fn decorate_components(body: &[Statement], source: &str, state: &State, edits: &mut Edits) {
  let mut hocs: Vec<(&'static str, String)> = Vec::new();
  let mut hoc = |name: &'static str, edits: &Edits| -> String {
    if let Some((_, local)) = hocs.iter().find(|(hoc, _)| *hoc == name) {
      return local.clone();
    }
    let local = edits.unused_name(&format!("_{}", name.trim_start_matches("UNSAFE_")));
    hocs.push((name, local.clone()));
    local
  };
  let hoc_for = |name: &str| -> Option<&'static str> {
    match name {
      "default" => Some("UNSAFE_withComponentProps"),
      "HydrateFallback" => Some("UNSAFE_withHydrateFallbackProps"),
      "ErrorBoundary" => Some("UNSAFE_withErrorBoundaryProps"),
      _ => None,
    }
  };
  let mut trailing = String::new();

  for (statement, statement_state) in body.iter().zip(&state.statements) {
    if statement_state.removed {
      continue;
    }
    match statement {
      Statement::ExportDefaultDeclaration(export) => {
        let wrapped = match &export.declaration {
          ExportDefaultDeclarationKind::FunctionDeclaration(function) => Some(function.span),
          ExportDefaultDeclarationKind::ClassDeclaration(_)
          | ExportDefaultDeclarationKind::TSInterfaceDeclaration(_) => None,
          declaration => declaration.as_expression().map(GetSpan::span),
        };
        if let Some(span) = wrapped {
          let local = hoc("UNSAFE_withComponentProps", edits);
          edits.insert_before(span.start, format!("{local}("));
          edits.insert_after(span.end, ");".to_owned());
        }
      }
      Statement::ExportDeclaration(export) => match &export.declaration {
        Declaration::FunctionDeclaration(function) => {
          let Some(id) = &function.id else { continue };
          let Some(name) = hoc_for(&id.name).filter(|_| id.name != "default") else {
            continue;
          };
          // `export function ErrorBoundary() {}` becomes a constant, as the Vite plugin does.
          let local = hoc(name, edits);
          edits.overwrite(
            export.span.start,
            function.span.start,
            format!("export const {} = {local}(", id.name),
          );
          edits.insert_after(function.span.end, ");".to_owned());
        }
        Declaration::VariableDeclaration(variables) => {
          for declarator in &variables.declarations {
            let BindingPattern::BindingIdentifier(id) = &declarator.id else {
              continue;
            };
            let (Some(name), Some(init)) = (hoc_for(&id.name), &declarator.init) else {
              continue;
            };
            let local = hoc(name, edits);
            edits.insert_before(init.span().start, format!("{local}("));
            edits.insert_after(init.span().end, ")".to_owned());
          }
        }
        _ => {}
      },
      Statement::ExportNamedDeclaration(export) if export.export_kind.is_value() => {
        decorate_specifiers(
          source,
          &export.specifiers,
          &statement_state.removed_parts,
          None,
          export.span,
          edits,
          &mut trailing,
          &mut |name, edits| hoc_for(name).map(|hoc_name| hoc(hoc_name, edits)),
        );
      }
      Statement::ExportFromDeclaration(export) if export.export_kind.is_value() => {
        decorate_specifiers(
          source,
          &export.specifiers,
          &statement_state.removed_parts,
          Some(slice(source, export.source.span)),
          export.span,
          edits,
          &mut trailing,
          &mut |name, edits| hoc_for(name).map(|hoc_name| hoc(hoc_name, edits)),
        );
      }
      _ => {}
    }
  }

  if !trailing.is_empty() {
    edits.append(trailing);
  }
  if !hocs.is_empty() {
    let specifiers = hocs
      .iter()
      .map(|(name, local)| format!("{name} as {local}"))
      .collect::<Vec<_>>()
      .join(", ");
    // At the end, as imports are hoisted: prepending a line would move the module's code, and
    // Parcel reports later transforms' locations (a dependency's code frame, say) unmapped.
    edits.append(format!(
      "\nimport {{ {specifiers} }} from \"react-router\";\n"
    ));
  }
}

/// Decorates the components an `export {}` (or `export {} from`, with `from`) names: they're taken
/// out of it, and exported wrapped at the end of the module.
#[allow(clippy::too_many_arguments)]
fn decorate_specifiers(
  source: &str,
  specifiers: &[ExportSpecifier],
  removed: &[bool],
  from: Option<&str>,
  span: Span,
  edits: &mut Edits,
  trailing: &mut String,
  hoc: &mut dyn FnMut(&str, &Edits) -> Option<String>,
) {
  let mut decorated = vec![false; specifiers.len()];
  for (index, specifier) in specifiers.iter().enumerate() {
    if removed[index] || !specifier.export_kind.is_value() {
      continue;
    }
    let exported = export_name(&specifier.exported);
    let Some(local_hoc) = hoc(&exported, edits) else {
      continue;
    };
    decorated[index] = true;
    let mut local = export_name(&specifier.local);
    if let Some(from) = from {
      let imported = edits.unused_name(&format!("_{exported}Import"));
      let imported_name = if local == "default" {
        imported.clone()
      } else {
        format!("{{ {local} as {imported} }}")
      };
      trailing.push_str(&format!("\nimport {imported_name} from {from};"));
      local = imported;
    }
    let wrapped = edits.unused_name(&format!("_{exported}"));
    trailing.push_str(&format!(
      "\nconst {wrapped} = {local_hoc}({local});\nexport {{ {wrapped} as {exported} }};"
    ));
  }
  if !decorated.iter().any(|decorated| *decorated) {
    return;
  }
  let gone: Vec<bool> = removed
    .iter()
    .zip(&decorated)
    .map(|(removed, decorated)| *removed || *decorated)
    .collect();
  let kept = kept_specifiers(source, specifiers, &gone);
  let text = match (kept.is_empty(), from) {
    (true, _) => String::new(),
    (false, Some(from)) => format!("export {{ {kept} }} from {from};"),
    (false, None) => format!("export {{ {kept} }};"),
  };
  edits.overwrite(span.start, span.end, text);
}

fn slice(source: &str, span: Span) -> &str {
  &source[span.start as usize..span.end as usize]
}

/// The edits to a module's code, and the source map they make.
struct Edits<'a> {
  code: MagicString<'a>,
  source: &'a str,
  filename: String,
  changed: bool,
  /// Names given to generated bindings, so they don't collide.
  used_names: RefCell<Vec<String>>,
}

impl<'a> Edits<'a> {
  fn new(source: &'a str, filename: &str) -> Self {
    Edits {
      code: MagicString::new(source),
      source,
      filename: filename.to_owned(),
      changed: false,
      used_names: RefCell::new(Vec::new()),
    }
  }

  fn remove(&mut self, start: u32, end: u32) {
    if start < end {
      self.code.remove(start, end).expect("valid range");
      self.changed = true;
    }
  }

  fn overwrite(&mut self, start: u32, end: u32, text: String) {
    if start == end {
      self.insert_before(start, text);
      return;
    }
    if text.is_empty() {
      self.remove(start, end);
      return;
    }
    self.code.update(start, end, text).expect("valid range");
    self.changed = true;
  }

  fn insert_before(&mut self, index: u32, text: String) {
    self.code.prepend_right(index, text).expect("valid index");
    self.changed = true;
  }

  fn insert_after(&mut self, index: u32, text: String) {
    self.code.append_left(index, text).expect("valid index");
    self.changed = true;
  }

  fn append(&mut self, text: String) {
    self.code.append(text);
    self.changed = true;
  }

  /// `base`, or `base` with a number after it, such that neither the module nor another generated
  /// name has it.
  fn unused_name(&self, base: &str) -> String {
    let taken = |name: &str| {
      self.source.contains(name) || self.used_names.borrow().iter().any(|used| used == name)
    };
    let name = if !taken(base) {
      base.to_owned()
    } else {
      (1..)
        .map(|suffix| format!("{base}{suffix}"))
        .find(|name| !taken(name))
        .unwrap()
    };
    self.used_names.borrow_mut().push(name.clone());
    name
  }

  /// Accepts the module's hot updates, and hands them to the framework's runtime, with the
  /// exports it had before the server-only ones were removed, which say what the route has.
  fn append_hot_footer(&mut self, exports: &[String]) {
    let has = |name: &str| exports.iter().any(|export| export == name);
    let runtime = self.unused_name("_reactRouterHmr");
    let info = format!(
      "{{hasLoader: {}, hasAction: {}, hasClientLoader: {}, hasClientAction: {}, hasClientMiddleware: {}, hasDefaultExport: {}, hasErrorBoundary: {}}}",
      has("loader"),
      has("action"),
      has("clientLoader"),
      has("clientAction"),
      has("clientMiddleware"),
      has("default"),
      has("ErrorBoundary"),
    );
    // The module's own exports, through a namespace import of itself rather than `module.exports`,
    // which would make Parcel treat it as CommonJS, with no static exports for its bundle to export.
    // The `framework:route:` prefix resolves it to this same route-tagged module.
    let this = self.unused_name("_reactRouterRoute");
    let file_name = std::path::Path::new(&self.filename)
      .file_name()
      .and_then(|name| name.to_str())
      .unwrap_or_default();
    let specifier = format!("{:?}", format!("framework:route:./{file_name}"));
    self.append(format!(
      "\nimport * as {runtime} from \"framework:hmr\";\nimport * as {this} from {specifier};\nif (module.hot) {{\n  module.hot.dispose(data => {{\n    data.reactRouterExports = {{...{this}}};\n  }});\n  module.hot.accept(() => {{\n    {runtime}.updateRouteModule(module.hot.data && module.hot.data.reactRouterExports, {this}, {info});\n  }});\n}}\n"
    ));
  }

  fn finish(mut self) -> Transformed {
    let code = self.code.to_string();
    let map = self
      .code
      .source_map(SourceMapOptions {
        include_content: true,
        source: self.filename.as_str().into(),
        hires: Hires::Boundary,
      })
      .to_json_string();
    Transformed { code, map }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn browser(source: &str) -> String {
    transform(
      source,
      "/app/routes/route.tsx",
      Options {
        remove_server_exports: true,
        hot: false,
      },
    )
    .map(|transformed| transformed.code)
    .unwrap_or_else(|| source.to_owned())
  }

  fn server(source: &str) -> String {
    transform(source, "/app/routes/route.tsx", Options::default())
      .map(|transformed| transformed.code)
      .unwrap_or_else(|| source.to_owned())
  }

  #[test]
  fn removes_server_exports_and_what_only_they_use() {
    let code = browser(
      "import { db, unrelated } from './db.server';\nimport { useState } from 'react';\nimport './side-effect';\nimport { unused } from 'x';\nconst SECRET = 'secret';\nfunction query() { return db.get(SECRET); }\nexport async function loader() { return query(); }\nexport const action = async () => unrelated();\nexport function meta() { return []; }\n",
    );
    assert!(!code.contains("db.server"), "{code}");
    assert!(!code.contains("SECRET"), "{code}");
    assert!(!code.contains("query"), "{code}");
    assert!(!code.contains("loader"), "{code}");
    assert!(!code.contains("action"), "{code}");
    assert!(code.contains("import { useState } from 'react'"), "{code}");
    // Imports for their side effects, and bindings that were never used, stay.
    assert!(code.contains("import './side-effect'"), "{code}");
    assert!(code.contains("import { unused } from 'x'"), "{code}");
    assert!(code.contains("export function meta()"), "{code}");
  }

  #[test]
  fn keeps_what_other_code_still_uses() {
    let code = browser(
      "import { a, b } from './lib';\nexport function loader() { return a() + b(); }\nexport default function Page() { return b(); }\n",
    );
    assert!(code.contains("import { b } from './lib'"), "{code}");
    assert!(!code.contains("a()"), "{code}");
  }

  #[test]
  fn removes_parts_of_lists() {
    let code = browser(
      "const x = 1, y = 2;\nexport const loader = () => x, meta = () => [];\nexport { y as action, x as headers2 };\n",
    );
    assert!(code.contains("export const meta = () => [];"), "{code}");
    assert!(!code.contains("loader"), "{code}");
    assert!(code.contains("export { x as headers2 };"), "{code}");
    assert!(code.contains("const x = 1;"), "{code}");
    assert!(!code.contains("y = 2"), "{code}");
  }

  #[test]
  fn removes_properties_set_on_removed_exports() {
    let code = browser("export function loader() {}\nloader.hydrate = true;\nexport default 1;\n");
    assert!(!code.contains("hydrate"), "{code}");
  }

  #[test]
  fn servers_keep_server_exports() {
    let code = server("export function loader() { return 1; }\n");
    assert!(code.contains("export function loader()"), "{code}");
  }

  #[test]
  fn wraps_component_exports() {
    let code = server(
      "export default function Page({ loaderData }) { return null; }\nexport function ErrorBoundary() { return null; }\nexport const HydrateFallback = () => null;\nexport function meta() { return []; }\n",
    );
    assert!(
      code.contains("\nimport { UNSAFE_withComponentProps as _withComponentProps, UNSAFE_withErrorBoundaryProps as _withErrorBoundaryProps, UNSAFE_withHydrateFallbackProps as _withHydrateFallbackProps } from \"react-router\";\n"),
      "{code}"
    );
    assert!(
      code.contains(
        "export default _withComponentProps(function Page({ loaderData }) { return null; });"
      ),
      "{code}"
    );
    assert!(
      code.contains("export const ErrorBoundary = _withErrorBoundaryProps(function ErrorBoundary() { return null; });"),
      "{code}"
    );
    assert!(
      code.contains("export const HydrateFallback = _withHydrateFallbackProps(() => null);"),
      "{code}"
    );
    assert!(code.contains("export function meta()"), "{code}");
  }

  #[test]
  fn wraps_exported_specifiers() {
    let code = server("function Page() {}\nconst x = 1;\nexport { Page as default, x };\n");
    assert!(code.contains("export { x };"), "{code}");
    assert!(
      code.contains("const _default = _withComponentProps(Page);\nexport { _default as default };"),
      "{code}"
    );
    let code = server("export { default } from './page';\n");
    assert!(
      code.contains("import _defaultImport from './page';"),
      "{code}"
    );
  }

  #[test]
  fn wraps_default_expressions() {
    let code = server("const Page = () => null;\nexport default Page;\n");
    assert!(
      code.contains("export default _withComponentProps(Page);"),
      "{code}"
    );
  }

  #[test]
  fn hot_footer_reports_route_exports() {
    let transformed = transform(
      "export function loader() {}\nexport default function Page() {}\n",
      "/app/routes/route.tsx",
      Options {
        remove_server_exports: true,
        hot: true,
      },
    )
    .unwrap();
    assert!(
      transformed.code.contains("hasLoader: true"),
      "{}",
      transformed.code
    );
    assert!(
      transformed.code.contains("module.hot.accept"),
      "{}",
      transformed.code
    );
    assert!(
      !transformed.code.contains("function loader"),
      "{}",
      transformed.code
    );
  }

  #[test]
  fn maps_point_to_the_authored_code() {
    let source = "export function loader() {}\nexport function meta() { return []; }\n";
    let transformed = transform(
      source,
      "/app/routes/route.tsx",
      Options {
        remove_server_exports: true,
        hot: false,
      },
    )
    .unwrap();
    let map: serde_json::Value = serde_json::from_str(&transformed.map).unwrap();
    assert_eq!(map["sources"], serde_json::json!(["/app/routes/route.tsx"]));
    assert_eq!(map["sourcesContent"], serde_json::json!([source]));
    // `meta` moved up a line, and still maps to line 2.
    assert!(
      transformed.code.starts_with("\nexport function meta()"),
      "{}",
      transformed.code
    );
    assert!(
      map["mappings"].as_str().unwrap().starts_with(";AACA"),
      "{map}"
    );
  }
}
