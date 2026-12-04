use std::{
  collections::hash_map::DefaultHasher,
  fmt,
  hash::{Hash, Hasher},
  sync::Arc,
};

use parcel_macros::{Evaluator, JsValue};
use path_slash::PathBufExt;
use swc_core::{
  common::{DUMMY_SP, Mark, SourceMap, Span, Spanned, SyntaxContext, sync::Lrc},
  ecma::{
    ast::{self, Callee, MemberProp, Module},
    atoms::Atom as JsWord,
    utils::{member_expr, stack_size::maybe_grow_default},
    visit::{Fold, FoldWith},
  },
  quote,
};

use crate::transformer::{Config, fold_member_expr_skip_prop, react_target, utils::*};
use parcel_core::{
  BundleBehavior, Dependency, DependencyFlags, DependencyResolution, Environment, ExportsCondition,
  ImportType, OutputFormat, Priority, SourceUrl, SpecifierType, Target,
};

macro_rules! hash {
  ($str:expr) => {{
    let mut hasher = DefaultHasher::new();
    $str.hash(&mut hasher);
    hasher.finish()
  }};
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum DependencyKind {
  /// Corresponds to ESM import statements
  /// ```skip
  /// import {x} from './dependency';
  /// ```
  Import,
  /// Corresponds to ESM re-export statements
  /// ```skip
  /// export {x} from './dependency';
  /// ```
  Export,
  /// Corresponds to dynamic import statements
  /// ```skip
  /// import('./dependency').then(({x}) => {/* ... */});
  /// ```
  DynamicImport,
  /// Corresponds to CJS require statements
  /// ```skip
  /// const {x} = require('./dependency');
  /// ```
  Require,
  /// Corresponds to Worker URL statements
  /// ```skip
  /// const worker = new Worker(
  ///     new URL('./dependency', import.meta.url),
  ///     {type: 'module'}
  /// );
  /// ```
  WebWorker,
  /// Corresponds to ServiceWorker URL statements
  /// ```skip
  /// navigator.serviceWorker.register(
  ///     new URL('./dependency', import.meta.url),
  ///     {type: 'module'}
  /// );
  /// ```
  ServiceWorker,
  /// CSS / WebAudio worklets
  /// ```skip
  /// CSS.paintWorklet.addModule(
  ///   new URL('./dependency', import.meta.url)
  /// );
  /// ```
  Worklet,
  /// URL statements
  /// ```skip
  /// let img = document.createElement('img');
  /// img.src = new URL('hero.jpg', import.meta.url);
  /// document.body.appendChild(img);
  /// ```
  Url,
  /// `parcelRequire` call.
  Id,
}

impl fmt::Display for DependencyKind {
  fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
    write!(f, "{:?}", self)
  }
}

impl DependencyKind {
  fn specifier_type(&self) -> SpecifierType {
    use DependencyKind::*;
    match self {
      Import | Export | DynamicImport => SpecifierType::Esm,
      Require => SpecifierType::Commonjs,
      WebWorker | ServiceWorker | Worklet | Url => SpecifierType::Url,
      Id => SpecifierType::Custom,
    }
  }

  fn priority(&self) -> Priority {
    use DependencyKind::*;
    match self {
      DynamicImport | WebWorker | ServiceWorker | Worklet | Url => Priority::Lazy,
      Import | Export | Require | Id => Priority::Sync,
    }
  }

  fn bundle_behavior(&self) -> BundleBehavior {
    use DependencyKind::*;
    match self {
      WebWorker | ServiceWorker | Worklet | Url => BundleBehavior::Isolated,
      Import | Export | DynamicImport | Require | Id => BundleBehavior::None,
    }
  }

  fn import_type(&self) -> ImportType {
    use DependencyKind::*;
    match self {
      WebWorker | ServiceWorker | Worklet | Url => ImportType::Url,
      Import | Export | DynamicImport | Require | Id => ImportType::JavaScript,
    }
  }

  fn conditions(&self) -> ExportsCondition {
    use DependencyKind::*;
    match self {
      // "module" applies to both import and require (it marks ESM that bundlers can use either way).
      Import | Export | DynamicImport => ExportsCondition::IMPORT | ExportsCondition::MODULE,
      Require => ExportsCondition::REQUIRE | ExportsCondition::MODULE,
      WebWorker | ServiceWorker => ExportsCondition::WORKER,
      Worklet => ExportsCondition::WORKLET,
      Url | Id => ExportsCondition::empty(),
    }
  }

  fn flags(&self) -> DependencyFlags {
    match self {
      DependencyKind::WebWorker => DependencyFlags::IS_WEBWORKER,
      // Browsers identify a service worker registration by its script URL, and check that URL for
      // updates. It must not change between builds.
      DependencyKind::ServiceWorker => DependencyFlags::NEEDS_STABLE_NAME,
      _ => DependencyFlags::empty(),
    }
  }
}

impl Config {
  /// A dependency of the module on `specifier`, loaded as `kind`. `source_type` is the source type
  /// of the code a worker loads.
  pub(crate) fn dependency(
    &self,
    kind: DependencyKind,
    specifier: &str,
    source_type: SourceType,
    loc: Option<parcel_core::SourceLocation>,
  ) -> Dependency {
    Dependency {
      specifier: specifier.into(),
      specifier_type: kind.specifier_type(),
      priority: kind.priority(),
      bundle_behavior: kind.bundle_behavior(),
      import_type: kind.import_type(),
      flags: kind.flags(),
      concurrent_group: 0,
      custom_conditions: Default::default(),
      target: self.dependency_target(&kind, source_type),
      loc,
      placeholder: None,
      resolve_from: Some(self.url.clone()),
      range: None,
      conditions: kind.conditions(),
      resolution: DependencyResolution::None,
    }
  }

  /// A dependency on a helper the transformer inserted, e.g. from `@swc/helpers`, which is
  /// resolved from the project root rather than the module.
  pub(crate) fn helper_dependency(&self, kind: DependencyKind, specifier: &str) -> Dependency {
    let mut dependency = self.dependency(kind, specifier, SourceType::Module, None);
    dependency.resolve_from = Some(SourceUrl::from_directory_path(&self.project_root));
    if !self.is_library() {
      dependency.flags |= DependencyFlags::FORCE_BUNDLE;
    }
    // TODO: get versions from package.json? Can we do it at compile time?
    dependency.range = if specifier.starts_with("@swc/helpers") {
      Some("^0.5.0".into())
    } else if specifier.starts_with("regenerator-runtime") {
      Some("^0.13.7".into())
    } else {
      None
    };
    dependency
  }

  /// A dependency on a Parcel runtime module the transformer inserted. Projects do not depend on
  /// these packages, so they are bundled even in libraries.
  pub(crate) fn runtime_dependency(&self, specifier: &str) -> Dependency {
    let mut dependency = self.helper_dependency(DependencyKind::Import, specifier);
    dependency.flags |= DependencyFlags::FORCE_BUNDLE;
    dependency
  }

  fn dependency_target(&self, kind: &DependencyKind, source_type: SourceType) -> Arc<Target> {
    let target = &self.target;
    match kind {
      DependencyKind::WebWorker => {
        // Use native ES module output if the worker was created with `type: 'module'` and all
        // targets support native module workers. Only do this if parent asset output format is
        // also esmodule so that assets can be shared between workers and the main thread in the
        // global output format.
        let output_format = if target.output_format == OutputFormat::Esmodule
          && source_type == SourceType::Module
          && self.supports_module_workers()
        {
          OutputFormat::Esmodule
        } else if target.output_format == OutputFormat::Commonjs {
          OutputFormat::Commonjs
        } else {
          OutputFormat::Global
        };

        Arc::new(Target {
          environment: Environment::WebWorker,
          source_type,
          output_format,
          ..(**target).clone()
        })
      }
      DependencyKind::ServiceWorker => Arc::new(Target {
        environment: Environment::ServiceWorker,
        source_type,
        output_format: OutputFormat::Global,
        ..(**target).clone()
      }),
      DependencyKind::Worklet => Arc::new(Target {
        environment: Environment::Worklet,
        source_type: SourceType::Module,
        output_format: OutputFormat::Esmodule,
        ..(**target).clone()
      }),
      DependencyKind::DynamicImport if target.source_type != SourceType::Module => {
        Arc::new(Target {
          source_type: SourceType::Module,
          ..(**target).clone()
        })
      }
      _ => target.clone(),
    }
  }

  /// The location of `span` in the module.
  pub(crate) fn loc(&self, source_map: &SourceMap, span: Span) -> parcel_core::SourceLocation {
    let (start, end) = span_location(source_map, span);
    parcel_core::SourceLocation {
      url: self.url.clone(),
      start,
      end,
    }
  }
}

/// The environment the `env` import attribute places the imported module in, e.g.
/// `import x from './x' with {env: 'react-client'}`.
fn dependency_environment(attributes: Option<&JsValue>) -> Option<Environment> {
  match import_attribute(attributes?, "env")? {
    JsValue::String(value) if value == "react-server" => Some(Environment::ReactServer),
    JsValue::String(value) if value == "react-client" => Some(Environment::ReactClient),
    JsValue::String(value) if value == "worklet" => Some(Environment::Worklet),
    _ => None,
  }
}

/// Maps the `type` import attribute to an ImportType, e.g. `import x from './x' with {type: 'url'}`.
/// Unrecognized values (including `json` and `macro`, which affect transformation rather than
/// evaluation) return None and fall back to the dependency kind's default.
fn dependency_import_type(attributes: Option<&JsValue>) -> Option<ImportType> {
  match import_attribute(attributes?, "type")? {
    JsValue::String(value) if value == "url" => Some(ImportType::Url),
    JsValue::String(value) if value == "text" => Some(ImportType::Text),
    JsValue::String(value) if value == "bytes" => Some(ImportType::Bytes),
    JsValue::String(value) if value == "css" => Some(ImportType::StyleSheet),
    _ => None,
  }
}

fn import_attribute<'a>(attributes: &'a JsValue, name: &str) -> Option<&'a JsValue> {
  let JsValue::Object(attributes) = attributes else {
    return None;
  };

  attributes.get(name).or_else(|| {
    let JsValue::Object(with) = attributes.get("with")? else {
      return None;
    };
    with.get(name)
  })
}

/// This pass collects dependencies in a module and compiles references as needed to work with Parcel's JSRuntime.
pub fn dependency_collector<'a>(
  module: Module,
  source_map: Lrc<SourceMap>,
  items: &'a mut Vec<Dependency>,
  ignore_mark: swc_core::common::Mark,
  unresolved_mark: swc_core::common::Mark,
  config: &'a Config,
  diagnostics: &'a mut Vec<Diagnostic>,
) -> Module {
  let mut collector = DependencyCollector {
    source_map,
    items,
    in_try: false,
    in_promise: false,
    concurrent_group: 0,
    concurrent_groups: 0,
    require_node: None,
    ignore_mark,
    unresolved_mark,
    config,
    diagnostics,
    import_meta: None,
  };

  module.fold_with(&mut collector)
}

struct DependencyCollector<'a> {
  source_map: Lrc<SourceMap>,
  items: &'a mut Vec<Dependency>,
  in_try: bool,
  in_promise: bool,
  /// The `Promise.all` array whose direct `import()` element is being folded, or zero.
  concurrent_group: u32,
  /// Arrays seen so far in this file; each gets its own group number.
  concurrent_groups: u32,
  require_node: Option<ast::CallExpr>,
  ignore_mark: swc_core::common::Mark,
  unresolved_mark: swc_core::common::Mark,
  config: &'a Config,
  diagnostics: &'a mut Vec<Diagnostic>,
  import_meta: Option<ast::VarDecl>,
}

impl<'a> DependencyCollector<'a> {
  fn add_dependency(
    &mut self,
    mut specifier: JsWord,
    span: swc_core::common::Span,
    kind: DependencyKind,
    attributes: Option<JsValue>,
    is_optional: bool,
    source_type: SourceType,
    needs_stable_name: bool,
  ) -> Option<JsWord> {
    // Rewrite SWC helpers from ESM to CJS for library output.
    let mut is_specifier_rewritten = false;
    if self.config.is_library() && !self.config.is_esm_output() {
      if let Some(rest) = specifier.strip_prefix("@swc/helpers/_/") {
        specifier = format!("@swc/helpers/cjs/{}.cjs", rest).into();
        is_specifier_rewritten = true;
      }
    }

    // Import attributes distinguish otherwise identical dependencies (e.g. the same
    // file imported with two different `type` attributes), so they are hashed into
    // the placeholder. `type: 'macro'` imports never reach here; the macros pass
    // evaluates and removes them first.
    let attributes_input = attributes
      .as_ref()
      .map(|attributes| format!("{:?}", attributes));

    // For ESM imports, the specifier will remain unchanged.
    // For other types of dependencies, the specifier will be changed to a hash
    // that also contains the dependency kind. This way, multiple kinds of dependencies
    // to the same specifier can be used within the same file.
    let placeholder = match kind {
      DependencyKind::Import | DependencyKind::Export => {
        if is_specifier_rewritten {
          Some(specifier.as_ref().to_owned())
        } else if let Some(attributes_input) = &attributes_input {
          Some(format!(
            "{:x}",
            hash!(format!(
              "{}:{}:{}:{}",
              self.get_project_relative_filename(),
              specifier,
              kind,
              attributes_input
            )),
          ))
        } else {
          None
        }
      }
      _ if !self.config.standalone => {
        let mut input = format!(
          "{}:{}:{}",
          self.get_project_relative_filename(),
          specifier,
          kind
        );
        if let Some(attributes_input) = &attributes_input {
          input.push(':');
          input.push_str(attributes_input);
        }
        Some(format!("{:x}", hash!(input)))
      }
      _ => None,
    };

    // Helpers inserted by other transforms have no location in the module. The JSX runtime is
    // resolved from the module like any other import.
    let is_helper = span.is_dummy()
      && kind != DependencyKind::Url
      && !(specifier.ends_with("/jsx-runtime") || specifier.ends_with("/jsx-dev-runtime"));
    let mut dependency = if is_helper {
      self.config.helper_dependency(kind.clone(), &specifier)
    } else {
      let loc = self.config.loc(&self.source_map, span);
      self
        .config
        .dependency(kind.clone(), &specifier, source_type, Some(loc))
    };
    dependency.placeholder = placeholder.as_deref().map(Into::into);
    dependency.flags.set(DependencyFlags::OPTIONAL, is_optional);
    if needs_stable_name {
      dependency.flags |= DependencyFlags::NEEDS_STABLE_NAME;
    }
    if kind == DependencyKind::DynamicImport {
      dependency.concurrent_group = self.concurrent_group;
    }
    match dependency_environment(attributes.as_ref()) {
      // The same target as `CSS.paintWorklet.addModule(new URL(...))`, e.g. for an audio worklet
      // imported with `{type: 'url', env: 'worklet'}`.
      Some(Environment::Worklet) => {
        dependency.target = self
          .config
          .dependency_target(&DependencyKind::Worklet, SourceType::Module);
      }
      Some(environment) => dependency.target = react_target(&self.config.target, environment),
      None => {}
    }
    if let Some(import_type) = dependency_import_type(attributes.as_ref()) {
      dependency.import_type = import_type;
      // A URL import resolves to a separate file; the others inline the bundle's content.
      dependency.bundle_behavior = if import_type == ImportType::Url {
        BundleBehavior::Isolated
      } else {
        BundleBehavior::Inline
      };
    }
    self.items.push(dependency);

    placeholder.map(|p| p.into())
  }

  fn add_url_dependency(
    &mut self,
    specifier: JsWord,
    span: swc_core::common::Span,
    kind: DependencyKind,
    source_type: SourceType,
    needs_stable_name: bool,
    optional: bool,
  ) -> ast::Expr {
    // If not a library, replace with a require call pointing to a runtime that will resolve the url dynamically.
    if !self.config.standalone {
      let placeholder = self.add_dependency(
        specifier.clone(),
        span,
        kind,
        None,
        optional,
        source_type,
        needs_stable_name,
      );
      // Resolution drops the fragment, e.g. `#icon` in `sprite.svg#icon`, and sometimes the
      // query, so append them to the bundle's URL.
      let fragment = self
        .items
        .last()
        .and_then(|dep| dep.url_suffix())
        .map(JsWord::from);
      let specifier = if let Some(placeholder) = placeholder {
        placeholder
      } else {
        specifier
      };
      let mut req = ast::Expr::Call(self.create_require(specifier));
      if let Some(fragment) = fragment {
        req = ast::Expr::Bin(ast::BinExpr {
          span: DUMMY_SP,
          op: ast::BinaryOp::Add,
          left: Box::new(req),
          right: Box::new(ast::Expr::Lit(ast::Lit::Str(fragment.into()))),
        });
      }
      if optional {
        return req;
      }
      return create_url_constructor(req, self.url_base(), optional);
    }

    // For library builds, we need to create something that can be statically analyzed by another bundler,
    // so rather than replacing with a require call that is resolved by a runtime, replace with a `new URL`
    // call with a placeholder for the relative path to be replaced during packaging.
    let loc = self.config.loc(&self.source_map, span);
    let mut dependency = self
      .config
      .dependency(kind, &specifier, source_type, Some(loc));
    dependency.placeholder = Some(specifier.as_ref().into());
    dependency
      .flags
      .set(DependencyFlags::OPTIONAL, optional || span.is_dummy());
    if needs_stable_name {
      dependency.flags |= DependencyFlags::NEEDS_STABLE_NAME;
    }
    self.items.push(dependency);

    create_url_constructor(
      ast::Expr::Lit(ast::Lit::Str(specifier.into())),
      self.url_base(),
      optional,
    )
  }

  fn create_require(&mut self, specifier: JsWord) -> ast::CallExpr {
    let mut res = create_require(specifier, self.unresolved_mark);

    // For scripts, we replace with __parcel__require__, which is later replaced
    // by a real parcelRequire of the resolved asset in the packager.
    if self.config.source_type() == SourceType::Script {
      res.callee = ast::Callee::Expr(Box::new(ast::Expr::Ident(ast::Ident::new_no_ctxt(
        "__parcel__require__".into(),
        DUMMY_SP,
      ))));
    }
    res
  }

  fn add_script_error(&mut self, span: Span) {
    let message = script_error(self.config.environment())
      .or(script_error(Environment::Browser))
      .unwrap()
      .0;
    // Only add the diagnostic for imports/exports in scripts once.
    if self.diagnostics.iter().any(|d| d.message == message) {
      return;
    }

    let diagnostic = Diagnostic {
      documentation_url: Some(String::from(
        "https://parceljs.org/languages/javascript/#classic-scripts",
      )),
      ..diagnostic(
        message,
        vec![highlight(&self.source_map, span)],
        DiagnosticSeverity::Error,
      )
    };
    self
      .diagnostics
      .push(self.with_environment_hint(diagnostic));
  }

  /// Adds a hint explaining how to make the environment's classic scripts modules, to a diagnostic
  /// about code that requires a module.
  fn with_environment_hint(&self, mut diagnostic: Diagnostic) -> Diagnostic {
    if let Some((_, hint)) = script_error(self.config.environment()) {
      diagnostic.hints.push(hint.into());
    }
    diagnostic
  }
}

/// Why a classic script in the environment cannot have imports or exports, and how to make it a
/// module.
fn script_error(environment: Environment) -> Option<(&'static str, &'static str)> {
  match environment {
    Environment::Browser => Some((
      "Browser scripts cannot have imports or exports.",
      "Add the type=\"module\" attribute to the <script> tag.",
    )),
    Environment::WebWorker => Some((
      "Web workers cannot have imports or exports without the `type: \"module\"` option.",
      "Add {type: 'module'} as a second argument to the Worker constructor.",
    )),
    Environment::ServiceWorker => Some((
      "Service workers cannot have imports or exports without the `type: \"module\"` option.",
      "Add {type: 'module'} as a second argument to the navigator.serviceWorker.register() call.",
    )),
    _ => None,
  }
}

impl<'a> DependencyCollector<'a> {
  /// `Promise.all([...])` with a single array literal argument.
  fn is_concurrent_group(&self, node: &ast::CallExpr) -> bool {
    let ast::Callee::Expr(callee) = &node.callee else {
      return false;
    };
    let ast::Expr::Member(member) = &**callee else {
      return false;
    };
    match_member_expr(member, vec!["Promise", "all"], self.unresolved_mark)
      && node.args.len() == 1
      && node.args[0].spread.is_none()
      && matches!(&*node.args[0].expr, ast::Expr::Array(_))
  }
}

impl<'a> Fold for DependencyCollector<'a> {
  fn fold_module(&mut self, node: ast::Module) -> ast::Module {
    let mut res = node.fold_children_with(self);
    if let Some(decl) = self.import_meta.take() {
      res.body.insert(
        0,
        ast::ModuleItem::Stmt(ast::Stmt::Decl(ast::Decl::Var(Box::new(decl)))),
      );
    }
    res
  }

  fn fold_module_decl(&mut self, node: ast::ModuleDecl) -> ast::ModuleDecl {
    // If an import or export is seen within a script, flag it to throw an error from JS.
    if self.config.source_type() == SourceType::Script {
      match node {
        ast::ModuleDecl::Import(ast::ImportDecl { span, .. })
        | ast::ModuleDecl::ExportAll(ast::ExportAll { span, .. })
        | ast::ModuleDecl::ExportDecl(ast::ExportDecl { span, .. })
        | ast::ModuleDecl::ExportDefaultDecl(ast::ExportDefaultDecl { span, .. })
        | ast::ModuleDecl::ExportDefaultExpr(ast::ExportDefaultExpr { span, .. })
        | ast::ModuleDecl::ExportNamed(ast::NamedExport { span, .. }) => {
          self.add_script_error(span)
        }
        _ => {}
      }
      return node;
    }

    node.fold_children_with(self)
  }

  fn fold_import_decl(&mut self, mut node: ast::ImportDecl) -> ast::ImportDecl {
    if node.type_only {
      return node;
    }

    let evaluator = Evaluator::new(&self.source_map);
    let attributes = node
      .with
      .as_ref()
      .and_then(|attrs| evaluator.eval_object(&*attrs).ok());

    let rewritten = self.add_dependency(
      node.src.value.to_string_lossy().into(),
      node.src.span,
      DependencyKind::Import,
      attributes,
      false,
      self.config.source_type(),
      false,
    );

    if let Some(rewritten) = rewritten {
      node.src.value = rewritten.into();
    }

    node
  }

  fn fold_named_export(&mut self, mut node: ast::NamedExport) -> ast::NamedExport {
    if let Some(src) = &mut node.src {
      if node.type_only {
        return node;
      }

      let evaluator = Evaluator::new(&self.source_map);
      let attributes = node
        .with
        .as_ref()
        .and_then(|attrs| evaluator.eval_object(&*attrs).ok());

      let rewritten = self.add_dependency(
        src.value.to_string_lossy().into(),
        src.span,
        DependencyKind::Export,
        attributes,
        false,
        self.config.source_type(),
        false,
      );

      if let Some(rewritten) = rewritten {
        src.value = rewritten.into();
      }
    }

    node
  }

  fn fold_export_all(&mut self, mut node: ast::ExportAll) -> ast::ExportAll {
    let evaluator = Evaluator::new(&self.source_map);
    let attributes = node
      .with
      .as_ref()
      .and_then(|attrs| evaluator.eval_object(&*attrs).ok());

    let rewritten = self.add_dependency(
      node.src.value.to_string_lossy().into(),
      node.src.span,
      DependencyKind::Export,
      attributes,
      false,
      self.config.source_type(),
      false,
    );

    if let Some(rewritten) = rewritten {
      node.src.value = rewritten.into();
    }

    node
  }

  fn fold_try_stmt(&mut self, node: ast::TryStmt) -> ast::TryStmt {
    // Track if we're inside a try block to mark dependencies as optional.
    self.in_try = true;
    let block = node.block.fold_with(self);
    self.in_try = false;

    let handler = node.handler.map(|handler| handler.fold_with(self));
    let finalizer = node.finalizer.map(|finalizer| finalizer.fold_with(self));

    ast::TryStmt {
      span: node.span,
      block,
      handler,
      finalizer,
    }
  }

  fn fold_call_expr(&mut self, node: ast::CallExpr) -> ast::CallExpr {
    use ast::Expr::*;

    // Dynamic imports awaited together, `Promise.all([import('a'), import('b')])`,
    // are one loading event: each array numbers a group for the bundler. Only
    // direct array elements qualify: an `import()` inside a callback in the
    // same array may never run. `allSettled` is left alone, since it exists so
    // that one import can succeed when another fails.
    if self.is_concurrent_group(&node) {
      let mut node = node;
      self.concurrent_groups += 1;
      let group = self.concurrent_groups;
      let ast::ExprOrSpread { spread, expr } = node.args.pop().unwrap();
      let Array(mut array) = *expr else {
        unreachable!()
      };
      array.elems = array
        .elems
        .into_iter()
        .map(|elem| {
          elem.map(|ast::ExprOrSpread { spread, expr }| {
            let was_concurrent_group = self.concurrent_group;
            self.concurrent_group = if matches!(&*expr, Call(call) if call.callee.is_import()) {
              group
            } else {
              0
            };
            let expr = expr.fold_with(self);
            self.concurrent_group = was_concurrent_group;
            ast::ExprOrSpread { spread, expr }
          })
        })
        .collect();
      node.args.push(ast::ExprOrSpread {
        spread,
        expr: Box::new(Array(array)),
      });
      return node;
    }

    let kind = match &node.callee {
      Callee::Import(_) => DependencyKind::DynamicImport,
      Callee::Expr(expr) => {
        match &**expr {
          Ident(ident) => {
            // Bail if defined in scope
            if !is_unresolved(&ident, self.unresolved_mark) {
              return node.fold_children_with(self);
            }

            match ident.sym.to_string().as_str() {
              "require" => {
                if self.in_promise {
                  DependencyKind::DynamicImport
                } else {
                  DependencyKind::Require
                }
              }
              "importScripts" => {
                if self.config.is_worker() {
                  let (msg, span) = if self.config.source_type() == SourceType::Script {
                    // Ignore if argument is not a string literal.
                    let span = if let Some(ast::ExprOrSpread { expr, .. }) = node.args.first() {
                      match &**expr {
                        Lit(ast::Lit::Str(ast::Str { value, span, .. })) => {
                          // Ignore absolute URLs.
                          if value.starts_with("http:")
                            || value.starts_with("https:")
                            || value.starts_with("//")
                          {
                            return node.fold_children_with(self);
                          }
                          span
                        }
                        _ => {
                          return node.fold_children_with(self);
                        }
                      }
                    } else {
                      return node.fold_children_with(self);
                    };

                    (
                      "Argument to importScripts() must be a fully qualified URL.",
                      *span,
                    )
                  } else {
                    (
                      "importScripts() is not supported in module workers.",
                      node.span,
                    )
                  };
                  let mut diagnostic = Diagnostic {
                    hints: vec![String::from(
                      "Use a static `import`, or dynamic `import()` instead.",
                    )],
                    documentation_url: Some(String::from(
                      "https://parceljs.org/languages/javascript/#classic-script-workers",
                    )),
                    ..diagnostic(
                      msg,
                      vec![highlight(&self.source_map, span)],
                      DiagnosticSeverity::Error,
                    )
                  };
                  if self.config.source_type() == SourceType::Script {
                    diagnostic = self.with_environment_hint(diagnostic);
                  }
                  self.diagnostics.push(diagnostic);
                }

                return node.fold_children_with(self);
              }
              "__parcel__require__" => {
                let mut call = node.fold_children_with(self);
                call.callee = ast::Callee::Expr(Box::new(ast::Expr::Member(member_expr!(
                  SyntaxContext::empty().apply_mark(self.unresolved_mark),
                  call.span,
                  module.require
                ))));

                return call;
              }
              "__parcel__import__" => {
                let mut call = node.fold_children_with(self);
                call.callee = ast::Callee::Expr(Box::new(ast::Expr::Ident(ast::Ident::new(
                  "import".into(),
                  DUMMY_SP,
                  SyntaxContext::empty().apply_mark(self.ignore_mark),
                ))));
                return call;
              }
              "__parcel__importScripts__" => {
                let mut call = node.fold_children_with(self);
                call.callee = ast::Callee::Expr(Box::new(ast::Expr::Ident(ast::Ident::new(
                  "importScripts".into(),
                  DUMMY_SP,
                  SyntaxContext::empty().apply_mark(self.ignore_mark),
                ))));
                return call;
              }
              "parcelRequire" => {
                if let Some(ast::ExprOrSpread { expr, .. }) = node.args.first() {
                  if let Some((id, span)) = match_str(expr) {
                    let loc = self.config.loc(&self.source_map, span);
                    self.items.push(self.config.dependency(
                      DependencyKind::Id,
                      &id,
                      self.config.source_type(),
                      Some(loc),
                    ));
                  }
                }
                let mut call = node.fold_children_with(self);
                call.callee = ast::Callee::Expr(Box::new(ast::Expr::Member(member_expr!(
                  SyntaxContext::empty().apply_mark(self.unresolved_mark),
                  call.span,
                  module.bundle.root
                ))));
                return call;
              }
              _ => return node.fold_children_with(self),
            }
          }
          Member(member) => {
            if match_member_expr(member, vec!["parcelRequire", "load"], self.unresolved_mark) {
              let mut call = node.fold_children_with(self);
              let callee = ast::Expr::Member(member_expr!(
                SyntaxContext::empty().apply_mark(self.unresolved_mark),
                call.span,
                module.bundle.load
              ));
              call.callee = ast::Callee::Expr(Box::new(callee));
              return call;
            } else if match_member_expr(
              member,
              vec!["parcelRequire", "resolve"],
              self.unresolved_mark,
            ) {
              let mut call = node.fold_children_with(self);
              let callee = ast::Expr::Member(member_expr!(
                SyntaxContext::empty().apply_mark(self.unresolved_mark),
                call.span,
                module.bundle.resolve
              ));
              call.callee = ast::Callee::Expr(Box::new(callee));
              return call;
            } else if match_member_expr(
              member,
              vec!["parcelRequire", "extendImportMap"],
              self.unresolved_mark,
            ) {
              let mut call = node.fold_children_with(self);
              let callee = ast::Expr::Member(member_expr!(
                SyntaxContext::empty().apply_mark(self.unresolved_mark),
                call.span,
                module.bundle.extendImportMap
              ));
              call.callee = ast::Callee::Expr(Box::new(callee));
              return call;
            } else if match_member_expr(member, vec!["module", "require"], self.unresolved_mark) {
              DependencyKind::Require
            } else if self.config.is_browser()
              && match_member_expr(
                member,
                vec!["navigator", "serviceWorker", "register"],
                self.unresolved_mark,
              )
            {
              DependencyKind::ServiceWorker
            } else if self.config.is_browser()
              && match_member_expr(
                member,
                vec!["CSS", "paintWorklet", "addModule"],
                self.unresolved_mark,
              )
            {
              DependencyKind::Worklet
            } else {
              let was_in_promise = self.in_promise;

              // Match compiled dynamic imports (Parcel)
              // Promise.resolve(require('foo'))
              if match_member_expr(member, vec!["Promise", "resolve"], self.unresolved_mark) {
                if let Some(expr) = node.args.first() {
                  if match_require(&expr.expr, self.unresolved_mark, Mark::fresh(Mark::root()))
                    .is_some()
                  {
                    self.in_promise = true;
                    let node = node.fold_children_with(self);
                    self.in_promise = was_in_promise;
                    return node;
                  }
                }
              }

              // Match compiled dynamic imports (TypeScript)
              // Promise.resolve().then(() => require('foo'))
              // Promise.resolve().then(() => { return require('foo') })
              // Promise.resolve().then(function () { return require('foo') })
              //   but not
              // Promise.resolve(require('foo'))
              if let Call(call) = &*member.obj {
                if let Callee::Expr(e) = &call.callee {
                  if let Member(m) = &**e {
                    if match_member_expr(m, vec!["Promise", "resolve"], self.unresolved_mark) &&
                        // Make sure the arglist is empty.
                        // I.e. do not proceed with the below unless Promise.resolve has an empty arglist
                        // because build_promise_chain() will not work in this case.
                        call.args.is_empty()
                    {
                      if let MemberProp::Ident(id) = &member.prop {
                        if id.sym.to_string().as_str() == "then" {
                          if let Some(arg) = node.args.first() {
                            match &*arg.expr {
                              Fn(_) | Arrow(_) => {
                                // Only a dynamic import within this callback belongs to the chain,
                                // not one from earlier in the module.
                                self.require_node = None;
                                self.in_promise = true;
                                let node = node.clone().fold_children_with(self);
                                self.in_promise = was_in_promise;

                                // Transform Promise.resolve().then(() => __importStar(require('foo')))
                                //   => Promise.resolve().then(() => require('foo')).then(res => __importStar(res))
                                if let Some(require_node) = self.require_node.clone() {
                                  self.require_node = None;
                                  return build_promise_chain(node, require_node);
                                }
                              }
                              _ => {}
                            }
                          }
                        }
                      }
                    }
                  }
                }
              }

              return node.fold_children_with(self);
            }
          }
          _ => return node.fold_children_with(self),
        }
      }
      _ => return node.fold_children_with(self),
    };

    // Convert import attributes for dynamic import
    let mut attributes = None;
    if kind == DependencyKind::DynamicImport {
      if let Some(arg) = node.args.get(1) {
        if let Object(_) = &*arg.expr {
          let evaluator = Evaluator::new(&self.source_map);
          attributes = evaluator.eval(&*arg.expr).ok();
        }
      }
    }

    let node = if let Some(arg) = node.args.first() {
      if kind == DependencyKind::ServiceWorker || kind == DependencyKind::Worklet {
        let (source_type, opts) = if kind == DependencyKind::ServiceWorker {
          match_worker_type(node.args.get(1))
        } else {
          // Worklets are always modules
          (SourceType::Module, None)
        };
        let mut node = node.clone();

        let (specifier, span, needs_stable_name, optional) =
          if let Some(s) = self.match_new_url(&arg.expr) {
            s
          } else if let Lit(ast::Lit::Str(str_)) = &*arg.expr {
            let (msg, docs) = if kind == DependencyKind::ServiceWorker {
              (
                "Registering service workers with a string literal is not supported.",
                "https://parceljs.org/languages/javascript/#service-workers",
              )
            } else {
              (
                "Registering worklets with a string literal is not supported.",
                "https://parceljs.org/languages/javascript/#worklets",
              )
            };
            self.diagnostics.push(Diagnostic {
              hints: vec![format!(
                "Replace with: new URL('{}', import.meta.url)",
                str_.value.to_string_lossy(),
              )],
              documentation_url: Some(String::from(docs)),
              ..diagnostic(
                msg.to_string(),
                vec![highlight(&self.source_map, str_.span)],
                DiagnosticSeverity::Error,
              )
            });
            return node;
          } else {
            return node;
          };

        node.args[0].expr = Box::new(self.add_url_dependency(
          specifier,
          span,
          kind,
          source_type,
          needs_stable_name,
          optional,
        ));

        match opts {
          Some(opts) => {
            node.args[1] = opts;
          }
          None => {
            node.args.truncate(1);
          }
        }
        return node;
      }

      if let Some((specifier, span)) = match_str(&arg.expr) {
        // require() calls aren't allowed in scripts, flag as an error.
        if kind == DependencyKind::Require && self.config.source_type() == SourceType::Script {
          self.add_script_error(node.span);
          return node;
        }

        let placeholder = self.add_dependency(
          specifier,
          span,
          kind.clone(),
          attributes,
          kind == DependencyKind::Require && self.in_try,
          self.config.source_type(),
          false,
        );

        if let Some(placeholder) = placeholder {
          let mut node = node.clone();
          node.args[0].expr = Box::new(ast::Expr::Lit(ast::Lit::Str(ast::Str {
            value: placeholder.into(),
            span,
            raw: None,
          })));
          node
        } else {
          node
        }
      } else {
        node
      }
    } else {
      node
    };

    // Replace import() with require()
    if kind == DependencyKind::DynamicImport {
      let mut call = node.fold_children_with(self);
      if !call.callee.is_import() {
        call.callee = ast::Callee::Import(ast::Import {
          span: call.callee.span(),
          phase: ast::ImportPhase::default(),
        })
      }

      // Drop import attributes
      call.args.truncate(1);

      // Track the returned require call to be replaced with a promise chain.
      self.require_node = Some(call.clone());
      call
    } else if kind == DependencyKind::Require {
      // Don't continue traversing so that the `require` isn't replaced with undefined
      node
    } else {
      node.fold_children_with(self)
    }
  }

  fn fold_unary_expr(&mut self, node: ast::UnaryExpr) -> ast::UnaryExpr {
    // Don't traverse `typeof require` further to not replace `require` with undefined
    if let ast::UnaryExpr {
      op: ast::UnaryOp::TypeOf,
      arg,
      ..
    } = &node
    {
      if let ast::Expr::Ident(ident) = &**arg {
        if ident.sym == "require" && is_unresolved(&ident, self.unresolved_mark) {
          return node;
        }
      }
    }

    node.fold_children_with(self)
  }

  fn fold_new_expr(&mut self, node: ast::NewExpr) -> ast::NewExpr {
    use ast::Expr::*;

    let matched = match &*node.callee {
      Ident(id) => {
        if id.sym == "Worker" || id.sym == "SharedWorker" {
          // Bail if defined in scope
          self.config.is_browser() && is_unresolved(&id, self.unresolved_mark)
        } else if id.sym == "Promise" {
          // Match requires inside promises (e.g. Rollup compiled dynamic imports)
          // new Promise(resolve => resolve(require('foo')))
          // new Promise(resolve => { resolve(require('foo')) })
          // new Promise(function (resolve) { resolve(require('foo')) })
          return self.fold_new_promise(node);
        } else {
          if id.sym == "__parcel__URL__" {
            // new __parcel__URL__(url) -> new URL(url, import.meta.url)
            if let Some(args) = &node.args {
              let base = self.url_base();
              if let ast::Expr::New(new) =
                create_url_constructor(*args[0].expr.clone().fold_with(self), base, false)
              {
                return new;
              }
            }
            unreachable!();
          }
          false
        }
      }
      _ => false,
    };

    if !matched {
      return node.fold_children_with(self);
    }

    if let Some(args) = &node.args {
      if !args.is_empty() {
        let (specifier, span, needs_stable_name, optional) =
          if let Some(s) = self.match_new_url(&args[0].expr) {
            s
          } else if let Lit(ast::Lit::Str(str_)) = &*args[0].expr {
            let constructor = match &*node.callee {
              Ident(id) => id.sym.to_string(),
              _ => "Worker".to_string(),
            };
            self.diagnostics.push(Diagnostic {
              hints: vec![format!(
                "Replace with: new URL('{}', import.meta.url)",
                str_.value.to_string_lossy()
              )],
              documentation_url: Some(String::from(
                "https://parceljs.org/languages/javascript/#web-workers",
              )),
              ..diagnostic(
                format!(
                  "Constructing a {} with a string literal is not supported.",
                  constructor
                ),
                vec![highlight(&self.source_map, str_.span)],
                DiagnosticSeverity::Error,
              )
            });
            return node;
          } else {
            return node;
          };

        let (source_type, opts) = match_worker_type(args.get(1));
        let placeholder = self.add_url_dependency(
          specifier,
          span,
          DependencyKind::WebWorker,
          source_type,
          needs_stable_name,
          optional,
        );

        // Replace argument with a require call to resolve the URL at runtime.
        let mut node = node.clone();
        if let Some(mut args) = node.args.clone() {
          args[0].expr = Box::new(placeholder);

          // If module workers aren't supported natively, remove the `type: 'module'` option.
          // If no other options are passed, remove the argument entirely.
          if !self.config.supports_module_workers() {
            match opts {
              None => {
                args.truncate(1);
              }
              Some(opts) => {
                args[1] = opts;
              }
            }
          }
          node.args = Some(args);
        }

        return node;
      }
    }

    node.fold_children_with(self)
  }

  fold_member_expr_skip_prop! {}

  fn fold_expr(&mut self, node: ast::Expr) -> ast::Expr {
    use ast::*;

    if self.is_import_meta(&node) {
      return self.get_import_meta();
    }

    if self.is_import_meta_url(&node) {
      return self.get_import_meta_url();
    }

    if let Some(expr) = self.match_import_meta_prop(&node) {
      return expr;
    }

    if let Some((specifier, span, needs_stable_name, optional)) = self.match_new_url(&node) {
      let url = self.add_url_dependency(
        specifier,
        span,
        DependencyKind::Url,
        self.config.source_type(),
        needs_stable_name,
        optional,
      );

      // If this is a library, we will already have a URL object. Otherwise, we need to
      // construct one from the string returned by the JSRuntime.
      if !self.config.is_library() && !self.config.standalone && !optional {
        return Expr::New(NewExpr {
          span: DUMMY_SP,
          callee: Box::new(Expr::Ident(Ident::new_no_ctxt("URL".into(), DUMMY_SP))),
          ctxt: SyntaxContext::empty(),
          args: Some(vec![ExprOrSpread {
            expr: Box::new(url),
            spread: None,
          }]),
          type_args: None,
        });
      }

      return url;
    }

    // `require.cache` is provided by the Parcel runtime (the module cache), so
    // unlike other free `require` properties it must not be replaced with
    // `undefined` (see parcel-bundler/parcel#4616). Parcel 1 created a shim
    // for it; here the runtime's cache is referenced directly. In ESM library
    // output there is no runtime to provide it, so stub it with an empty
    // object instead and the bundle still runs.
    if let Expr::Member(member) = &node {
      if let Expr::Ident(ident) = &*member.obj {
        if ident.sym == "require"
          && is_unresolved(ident, self.unresolved_mark)
          && matches!(match_property_name(member), Some((name, _)) if name == "cache")
        {
          if self.config.is_library() && self.config.is_esm_output() {
            return ast::Expr::Object(ast::ObjectLit {
              span: member.span,
              props: vec![],
            });
          }

          let cache = if self.config.is_library() {
            member_expr!(
              SyntaxContext::empty().apply_mark(self.unresolved_mark),
              member.span,
              parcelRequire.cache
            )
          } else {
            member_expr!(
              SyntaxContext::empty().apply_mark(self.unresolved_mark),
              member.span,
              module.bundle.cache
            )
          };
          return ast::Expr::Member(cache);
        }
      }
    }

    let is_require = match &node {
      Expr::Ident(ident) => {
        if ident.sym == "__parcel__import__" {
          return ast::Expr::Ident("import".into());
        }
        // Free `require` -> undefined
        ident.sym == "require" && is_unresolved(&ident, self.unresolved_mark)
      }
      Expr::Member(MemberExpr { obj: expr, .. }) => {
        // e.g. `require.extensions` -> undefined
        if let Expr::Ident(ident) = &**expr {
          ident.sym == "require" && is_unresolved(&ident, self.unresolved_mark)
        } else {
          false
        }
      }
      _ => false,
    };

    if is_require {
      return ast::Expr::Ident(get_undefined_ident(self.unresolved_mark));
    }

    maybe_grow_default(|| node.fold_children_with(self))
  }
}

impl<'a> DependencyCollector<'a> {
  fn fold_new_promise(&mut self, node: ast::NewExpr) -> ast::NewExpr {
    use ast::Expr::*;

    // Match requires inside promises (e.g. Rollup compiled dynamic imports)
    // new Promise(resolve => resolve(require('foo')))
    // new Promise(resolve => { resolve(require('foo')) })
    // new Promise(function (resolve) { resolve(require('foo')) })
    // new Promise(function (resolve) { return resolve(require('foo')) })
    if let Some(args) = &node.args {
      if let Some(arg) = args.first() {
        let (resolve, expr) = match &*arg.expr {
          Fn(f) => {
            let param = f.function.params.first().map(|param| &param.pat);
            let body = if let Some(body) = &f.function.body {
              self.match_block_stmt_expr(body)
            } else {
              None
            };
            (param, body)
          }
          Arrow(f) => {
            let param = f.params.first();
            let body = match &*f.body {
              ast::ArrowFunctionBody::Expr(expr) => Some(&**expr),
              ast::ArrowFunctionBody::FunctionBody(block) => self.match_block_stmt_expr(block),
            };
            (param, body)
          }
          _ => (None, None),
        };

        let resolve_id = match resolve {
          Some(ast::Pat::Ident(id)) => id.to_id(),
          _ => return node.fold_children_with(self),
        };

        if let Some(ast::Expr::Call(call)) = expr {
          if let ast::Callee::Expr(callee) = &call.callee {
            if let ast::Expr::Ident(id) = &**callee {
              if id.to_id() == resolve_id {
                if let Some(arg) = call.args.first() {
                  if match_require(&arg.expr, self.unresolved_mark, Mark::fresh(Mark::root()))
                    .is_some()
                  {
                    let was_in_promise = self.in_promise;
                    self.in_promise = true;
                    let node = node.fold_children_with(self);
                    self.in_promise = was_in_promise;
                    return node;
                  }
                }
              }
            }
          }
        }
      }
    }

    node.fold_children_with(self)
  }

  fn match_block_stmt_expr<'x>(&self, block: &'x ast::FunctionBody) -> Option<&'x ast::Expr> {
    match block.stmts.last() {
      Some(ast::Stmt::Expr(ast::ExprStmt { expr, .. })) => Some(&**expr),
      Some(ast::Stmt::Return(ast::ReturnStmt { arg, .. })) => {
        if let Some(arg) = arg {
          Some(&**arg)
        } else {
          None
        }
      }
      _ => None,
    }
  }
}

// If the `require` call is not immediately returned (e.g. wrapped in another function),
// then transform the AST to create a promise chain so that the require is by itself.
// This is because the require will return a promise rather than the module synchronously.
// For example, TypeScript generates the following with the esModuleInterop flag:
//   Promise.resolve().then(() => __importStar(require('./foo')));
// This is transformed into:
//   Promise.resolve().then(() => require('./foo')).then(res => __importStar(res));
fn build_promise_chain(node: ast::CallExpr, require_node: ast::CallExpr) -> ast::CallExpr {
  let mut transformer = PromiseTransformer {
    require_node: Some(require_node),
  };

  let node = node.fold_with(&mut transformer);

  if let Some(require_node) = &transformer.require_node {
    if let Some(f) = node.args.first() {
      // Add `res` as an argument to the original function
      let f = match &*f.expr {
        ast::Expr::Fn(f) => {
          let mut f = f.clone();
          f.function.params.insert(
            0,
            ast::Param {
              pat: ast::Pat::Ident(ast::BindingIdent::from(ast::Ident::new_no_ctxt(
                "res".into(),
                DUMMY_SP,
              ))),
              decorators: vec![],
              span: DUMMY_SP,
            },
          );
          ast::Expr::Fn(f)
        }
        ast::Expr::Arrow(f) => {
          let mut f = f.clone();
          f.params.insert(
            0,
            ast::Pat::Ident(ast::BindingIdent::from(ast::Ident::new_no_ctxt(
              "res".into(),
              DUMMY_SP,
            ))),
          );
          ast::Expr::Arrow(f)
        }
        _ => return node,
      };

      return ast::CallExpr {
        callee: ast::Callee::Expr(Box::new(ast::Expr::Member(ast::MemberExpr {
          span: DUMMY_SP,
          obj: (Box::new(ast::Expr::Call(ast::CallExpr {
            callee: node.callee,
            args: vec![ast::ExprOrSpread {
              expr: Box::new(ast::Expr::Fn(ast::FnExpr {
                ident: None,
                function: Box::new(ast::Function {
                  body: Some(ast::FunctionBody {
                    span: DUMMY_SP,
                    stmts: vec![ast::Stmt::Return(ast::ReturnStmt {
                      span: DUMMY_SP,
                      arg: Some(Box::new(ast::Expr::Call(require_node.clone()))),
                    })],
                  }),
                  params: vec![],
                  decorators: vec![],
                  is_async: false,
                  is_generator: false,
                  return_type: None,
                  type_params: None,
                  span: DUMMY_SP,
                  ctxt: SyntaxContext::empty(),
                  this_param: None,
                }),
              })),
              spread: None,
            }],
            span: DUMMY_SP,
            ctxt: SyntaxContext::empty(),
            type_args: None,
          }))),
          prop: MemberProp::Ident(ast::IdentName::new("then".into(), DUMMY_SP)),
        }))),
        args: vec![ast::ExprOrSpread {
          expr: Box::new(f),
          spread: None,
        }],
        span: DUMMY_SP,
        ctxt: SyntaxContext::empty(),
        type_args: None,
      };
    }
  }

  node
}

/// What a `new URL` for a dependency resolves its URL against.
enum UrlBase {
  /// `import.meta.url`, for ES module output.
  ImportMeta,
  /// `module.bundle.importMeta.url`, for ES module output with hot module replacement: hot updates
  /// are evaluated outside of an ES module. `module` has this context (the unresolved one).
  BundleImportMeta(SyntaxContext),
  /// `"file:" + __filename`, for CommonJS output.
  Filename,
}

fn create_url_constructor(url: ast::Expr, base: UrlBase, to_string: bool) -> ast::Expr {
  use ast::*;

  let import_meta = |obj: Expr| {
    Expr::Member(MemberExpr {
      span: DUMMY_SP,
      obj: Box::new(obj),
      prop: MemberProp::Ident(IdentName::new("url".into(), DUMMY_SP)),
    })
  };
  let expr = match base {
    UrlBase::ImportMeta => import_meta(Expr::MetaProp(MetaPropExpr {
      kind: MetaPropKind::ImportMeta,
      span: DUMMY_SP,
    })),
    UrlBase::BundleImportMeta(ctxt) => import_meta(Expr::Member(member_expr!(
      ctxt,
      DUMMY_SP,
      module.bundle.importMeta
    ))),
    UrlBase::Filename => Expr::Bin(BinExpr {
      span: DUMMY_SP,
      left: Box::new(Expr::Lit(Lit::Str("file:".into()))),
      op: BinaryOp::Add,
      right: Box::new(Expr::Ident(Ident::new_no_ctxt(
        "__filename".into(),
        DUMMY_SP,
      ))),
    }),
  };

  let mut url = Expr::New(NewExpr {
    span: DUMMY_SP,
    ctxt: SyntaxContext::empty(),
    callee: Box::new(Expr::Ident(Ident::new_no_ctxt("URL".into(), DUMMY_SP))),
    args: Some(vec![
      ExprOrSpread {
        expr: Box::new(url),
        spread: None,
      },
      ExprOrSpread {
        expr: Box::new(expr),
        spread: None,
      },
    ]),
    type_args: None,
  });

  // MDX needs strings not objects
  if to_string {
    url = quote!("$url.toString()" as Expr, url: Expr = url);
  }

  url
}

struct PromiseTransformer {
  require_node: Option<ast::CallExpr>,
}

impl Fold for PromiseTransformer {
  fn fold_return_stmt(&mut self, node: ast::ReturnStmt) -> ast::ReturnStmt {
    // If the require node is returned, no need to do any replacement.
    if let Some(arg) = &node.arg {
      if let ast::Expr::Call(call) = &**arg {
        if let Some(require_node) = &self.require_node {
          if require_node == call {
            self.require_node = None
          }
        }
      }
    }

    node.fold_children_with(self)
  }

  fn fold_arrow_expr(&mut self, node: ast::ArrowExpr) -> ast::ArrowExpr {
    if let ast::ArrowFunctionBody::Expr(expr) = &*node.body {
      if let ast::Expr::Call(call) = &**expr {
        if let Some(require_node) = &self.require_node {
          if require_node == call {
            self.require_node = None
          }
        }
      }
    }

    node.fold_children_with(self)
  }

  fn fold_expr(&mut self, node: ast::Expr) -> ast::Expr {
    let node = node.fold_children_with(self);

    // Replace the original require node with a reference to a variable `res`,
    // which will be added as a parameter to the parent function.
    if let ast::Expr::Call(call) = &node {
      if let Some(require_node) = &self.require_node {
        if require_node == call {
          return ast::Expr::Ident(ast::Ident::new_no_ctxt("res".into(), DUMMY_SP));
        }
      }
    }

    node
  }
}

impl<'a> DependencyCollector<'a> {
  fn match_new_url(
    &mut self,
    expr: &ast::Expr,
  ) -> Option<(JsWord, swc_core::common::Span, bool, bool)> {
    use ast::*;

    if let Expr::New(new) = expr {
      let is_url = match &*new.callee {
        Expr::Ident(id) => id.sym == "URL" && is_unresolved(&id, self.unresolved_mark),
        _ => false,
      };

      if !is_url {
        return None;
      }

      if let Some(args) = &new.args {
        let (specifier, span) = if let Some(arg) = args.first() {
          match_str(&arg.expr)?
        } else {
          return None;
        };

        if let Some(arg) = args.get(1) {
          if self.is_import_meta_url(&arg.expr) {
            return Some((specifier, span, false, false));
          }
        }
      }
    }

    if let Expr::Call(call) = expr {
      if let Callee::Expr(expr) = &call.callee {
        if matches!(&**expr, Expr::Ident(id) if id.sym == "__parcel_url_dep__") {
          let (specifier, span) = if let Some(arg) = call.args.first() {
            match_str(&arg.expr)?
          } else {
            return None;
          };

          let needs_stable_name = if let Some(arg) = call.args.get(1) {
            matches!(&*arg.expr, Expr::Lit(Lit::Bool(Bool { value: true, .. })))
          } else {
            false
          };

          return Some((specifier, span, needs_stable_name, true));
        }
      }
    }

    // self reference, e.g. new Worker(import.meta.url)
    if self.is_import_meta_url(expr) {
      let filename = self.config.filename.file_name();
      let specifier = format!("./{}", filename);
      let span = match expr {
        Expr::Member(member) => member.span,
        _ => unreachable!(),
      };
      return Some((specifier.into(), span, false, false));
    }

    None
  }

  #[allow(clippy::wrong_self_convention)]
  fn is_import_meta_url(&mut self, expr: &ast::Expr) -> bool {
    use ast::*;

    match expr {
      Expr::Member(member) => {
        if !self.is_import_meta(&member.obj) {
          return false;
        }

        let name = match_property_name(member);

        if let Some((name, _)) = name {
          name == "url"
        } else {
          false
        }
      }
      Expr::Bin(BinExpr {
        op: BinaryOp::Add,
        left,
        right,
        ..
      }) => {
        // Match "file:" + __filename
        let left = match_str(left);
        match (left, &**right) {
          (Some((left, _)), Expr::Ident(Ident { sym: right, .. })) => {
            &left == "file:" && right == "__filename"
          }
          _ => false,
        }
      }
      _ => false,
    }
  }

  #[allow(clippy::wrong_self_convention)]
  fn is_import_meta(&mut self, expr: &ast::Expr) -> bool {
    use ast::*;

    match &expr {
      ast::Expr::MetaProp(MetaPropExpr {
        kind: MetaPropKind::ImportMeta,
        span,
      }) => {
        if self.config.source_type() == SourceType::Script {
          let diagnostic = Diagnostic {
            documentation_url: Some(String::from(
              "https://parceljs.org/languages/javascript/#classic-scripts",
            )),
            ..diagnostic(
              "`import.meta` is not supported outside a module.",
              vec![highlight(&self.source_map, *span)],
              DiagnosticSeverity::Error,
            )
          };
          self
            .diagnostics
            .push(self.with_environment_hint(diagnostic));
        }
        true
      }
      Expr::Member(member) => {
        match_member_expr(member, vec!["parcelRequire", "meta"], self.unresolved_mark)
      }
      _ => false,
    }
  }

  fn match_import_meta_prop(&mut self, expr: &ast::Expr) -> Option<ast::Expr> {
    use ast::*;

    match expr {
      Expr::Member(member) => {
        if !self.is_import_meta(&member.obj) {
          return None;
        }

        let name = match_property_name(member);

        if let Some((name, span)) = name {
          match name.as_str() {
            "distDir" => {
              if self.config.is_library() {
                return if self.config.is_esm_output() {
                  Some(Expr::Member(member_expr!(
                    SyntaxContext::empty().apply_mark(self.unresolved_mark),
                    span,
                    import.meta.distDir
                  )))
                } else {
                  Some(Expr::Member(member_expr!(
                    SyntaxContext::empty().apply_mark(self.unresolved_mark),
                    span,
                    parcelRequire.meta.distDir
                  )))
                };
              }

              Some(Expr::Member(member_expr!(
                SyntaxContext::empty().apply_mark(self.unresolved_mark),
                span,
                module.bundle.distDir
              )))
            }
            "publicUrl" => {
              if self.config.is_library() {
                return if self.config.is_esm_output() {
                  Some(Expr::Member(member_expr!(
                    SyntaxContext::empty().apply_mark(self.unresolved_mark),
                    span,
                    import.meta.publicUrl
                  )))
                } else {
                  Some(Expr::Member(member_expr!(
                    SyntaxContext::empty().apply_mark(self.unresolved_mark),
                    span,
                    parcelRequire.meta.publicUrl
                  )))
                };
              }

              Some(Expr::Member(member_expr!(
                SyntaxContext::empty().apply_mark(self.unresolved_mark),
                span,
                module.bundle.publicUrl
              )))
            }
            "devServer" => {
              if self.config.is_library() {
                return if self.config.is_esm_output() {
                  Some(Expr::Member(member_expr!(
                    Default::default(),
                    span,
                    import.meta.devServer
                  )))
                } else {
                  Some(Expr::Member(member_expr!(
                    SyntaxContext::empty().apply_mark(self.unresolved_mark),
                    span,
                    parcelRequire.meta.devServer
                  )))
                };
              }

              Some(Expr::Member(member_expr!(
                SyntaxContext::empty().apply_mark(self.unresolved_mark),
                span,
                module.bundle.devServer
              )))
            }
            _ => None,
          }
        } else {
          None
        }
      }
      _ => None,
    }
  }

  /// What `new URL`s for this module's dependencies resolve against.
  fn url_base(&self) -> UrlBase {
    if !self.config.is_esm_output() {
      UrlBase::Filename
    } else if self.config.hmr && !self.config.is_library() && !self.config.minify() {
      // Only the dev runtime, in unoptimized output, provides the bundle's `import.meta`.
      UrlBase::BundleImportMeta(SyntaxContext::empty().apply_mark(self.unresolved_mark))
    } else {
      UrlBase::ImportMeta
    }
  }

  fn get_project_relative_filename(&self) -> String {
    self
      .config
      .filename
      .relative(&self.config.project_root)
      .to_slash_lossy()
  }

  fn get_import_meta_url(&mut self) -> ast::Expr {
    use ast::*;

    Expr::Lit(Lit::Str(
      format!("file:///{}", self.get_project_relative_filename()).into(),
    ))
  }

  fn get_import_meta(&mut self) -> ast::Expr {
    use ast::*;

    if let Some(decl) = &self.import_meta {
      if let Pat::Ident(name) = &decl.decls[0].name {
        Expr::Ident(name.id.clone())
      } else {
        unreachable!()
      }
    } else {
      // Declares a variable at the top of the module:
      // var import_meta = Object.assign(Object.create(null), {url: 'file:///src/foo.js'});
      let ident = Ident::new_private("$parcel$import_meta".into(), DUMMY_SP);
      self.import_meta = Some(VarDecl {
        kind: VarDeclKind::Var,
        declare: false,
        span: DUMMY_SP,
        decls: vec![VarDeclarator {
          name: Pat::Ident(BindingIdent::from(ident.clone())),
          init: Some(Box::new(Expr::Call(CallExpr {
            callee: Callee::Expr(Box::new(Expr::Member(MemberExpr {
              obj: Box::new(Expr::Ident(Ident::new_no_ctxt("Object".into(), DUMMY_SP))),
              prop: MemberProp::Ident(IdentName::new("assign".into(), DUMMY_SP)),
              span: DUMMY_SP,
            }))),
            args: vec![
              ExprOrSpread {
                expr: Box::new(Expr::Call(CallExpr {
                  callee: Callee::Expr(Box::new(Expr::Member(MemberExpr {
                    obj: (Box::new(Expr::Ident(Ident::new_no_ctxt("Object".into(), DUMMY_SP)))),
                    prop: MemberProp::Ident(IdentName::new("create".into(), DUMMY_SP)),
                    span: DUMMY_SP,
                  }))),
                  args: vec![ExprOrSpread {
                    expr: Box::new(Expr::Lit(Lit::Null(Null { span: DUMMY_SP }))),
                    spread: None,
                  }],
                  span: DUMMY_SP,
                  ctxt: SyntaxContext::empty(),
                  type_args: None,
                })),
                spread: None,
              },
              ExprOrSpread {
                expr: Box::new(Expr::Object(ObjectLit {
                  props: vec![PropOrSpread::Prop(Box::new(Prop::KeyValue(KeyValueProp {
                    key: PropName::Ident(IdentName::new("url".into(), DUMMY_SP)),
                    value: Box::new(self.get_import_meta_url()),
                  })))],
                  span: DUMMY_SP,
                })),
                spread: None,
              },
            ],
            span: DUMMY_SP,
            ctxt: SyntaxContext::empty(),
            type_args: None,
          }))),
          span: DUMMY_SP,
          definite: false,
        }],
        ctxt: SyntaxContext::empty(),
      });
      Expr::Ident(ident)
    }
  }
}

// matches the `type: 'module'` option of workers
fn match_worker_type(expr: Option<&ast::ExprOrSpread>) -> (SourceType, Option<ast::ExprOrSpread>) {
  use ast::*;

  if let Some(expr_or_spread) = expr {
    if let Expr::Object(obj) = &*expr_or_spread.expr {
      let mut source_type: Option<SourceType> = None;
      let props: Vec<PropOrSpread> = obj
        .props
        .iter()
        .filter(|key| {
          let prop = match key {
            PropOrSpread::Prop(prop) => prop,
            _ => return true,
          };

          let kv = match &**prop {
            Prop::KeyValue(kv) => kv,
            _ => return true,
          };

          match &kv.key {
            PropName::Ident(IdentName { sym, .. }) if sym == "type" => {}
            PropName::Str(Str { value, .. }) if value == "type" => {}
            _ => return true,
          };

          let v = if let Some((v, _)) = match_str(&kv.value) {
            v
          } else {
            return true;
          };

          source_type = Some(if v == "module" {
            SourceType::Module
          } else {
            SourceType::Script
          });

          false
        })
        .cloned()
        .collect();

      if let Some(source_type) = source_type {
        let e = if props.is_empty() {
          None
        } else {
          Some(ExprOrSpread {
            spread: None,
            expr: Box::new(Expr::Object(ObjectLit {
              props,
              span: obj.span,
            })),
          })
        };

        return (source_type, e);
      }
    }
  }

  (SourceType::Script, expr.cloned())
}

#[cfg(test)]
mod test {
  use super::*;
  use crate::transformer::test_utils::{RunTestContext, RunVisitResult, run_fold};
  use parcel_core::{Browsers, Engines, EnvironmentFlags};

  fn make_dependency_collector<'a>(
    context: RunTestContext,
    items: &'a mut Vec<Dependency>,
    diagnostics: &'a mut Vec<Diagnostic>,
    config: &'a Config,
  ) -> DependencyCollector<'a> {
    DependencyCollector {
      source_map: context.source_map.clone(),
      items,
      in_try: false,
      in_promise: false,
      concurrent_group: 0,
      concurrent_groups: 0,
      require_node: None,
      ignore_mark: Mark::new(),
      unresolved_mark: context.unresolved_mark,
      config,
      diagnostics,
      import_meta: None,
    }
  }

  fn make_config() -> Config {
    Config::default()
  }

  /// Asserts that `items` is a single dependency on `specifier`, loaded as `kind`.
  fn assert_dependency(
    items: &[Dependency],
    kind: DependencyKind,
    specifier: &str,
    placeholder: Option<&str>,
    flags: DependencyFlags,
  ) {
    assert_eq!(items.len(), 1, "{items:#?}");
    let dependency = &items[0];
    assert_eq!(&*dependency.specifier, specifier);
    assert_eq!(dependency.specifier_type, kind.specifier_type());
    assert_eq!(dependency.priority, kind.priority());
    assert_eq!(dependency.import_type, kind.import_type());
    assert_eq!(dependency.placeholder.as_deref(), placeholder);
    assert_eq!(dependency.flags.bits(), flags.bits());
  }

  fn make_placeholder_hash(specifier: &str, dependency_kind: DependencyKind) -> String {
    format!(
      "{:x}",
      hash!(format!("{}:{}:{}", "", specifier, dependency_kind))
    )
  }

  #[test]
  fn test_dynamic_import_dependency() {
    let mut items = vec![];
    let mut diagnostics = vec![];
    let config = Config::default();
    let input_code = r#"
      const { x } = await import('other');
    "#;

    let RunVisitResult { output_code, .. } = run_fold(input_code, |context| {
      make_dependency_collector(context, &mut items, &mut diagnostics, &config)
    });

    let hash = make_placeholder_hash("other", DependencyKind::DynamicImport);
    let expected_code = format!(
      r#"
      const {{ x }} = await import("{}");
    "#,
      hash
    );
    let expected_code = expected_code
      .trim_start()
      .trim_end_matches(|p: char| p == ' ');

    assert_eq!(output_code, expected_code);
    assert_eq!(diagnostics, []);
    assert_dependency(
      &items,
      DependencyKind::DynamicImport,
      "other",
      Some(&hash),
      DependencyFlags::empty(),
    );
  }

  #[test]
  fn test_concurrent_dynamic_imports() {
    let mut items = vec![];
    let mut diagnostics = vec![];
    let config = Config::default();
    let input_code = r#"
      const [a, b] = await Promise.all([import('a'), import('b'), load(() => import('c'))]);
      const d = await import('d');
      const e = await Promise.all(imports);
      const [f, g] = await Promise.all([import('f'), import('g')]);
      const h = await Promise.allSettled([import('h')]);
    "#;

    run_fold(input_code, |context| {
      make_dependency_collector(context, &mut items, &mut diagnostics, &config)
    });

    assert_eq!(diagnostics, []);
    let groups: Vec<_> = items
      .iter()
      .map(|item| {
        (
          item.specifier.to_string(),
          item.priority,
          item.concurrent_group,
        )
      })
      .collect();
    let dynamic = Priority::Lazy;
    assert_eq!(
      groups,
      [
        ("a".into(), dynamic, 1),
        ("b".into(), dynamic, 1),
        ("c".into(), dynamic, 0),
        ("d".into(), dynamic, 0),
        ("f".into(), dynamic, 2),
        ("g".into(), dynamic, 2),
        ("h".into(), dynamic, 0),
      ]
    );
  }

  #[test]
  fn test_import_dependency() {
    let mut items = vec![];
    let mut diagnostics = vec![];
    let config = Config::default();
    let input_code = r#"
      import { x } from 'other';
    "#;

    let RunVisitResult { output_code, .. } = run_fold(input_code, |context| {
      make_dependency_collector(context, &mut items, &mut diagnostics, &config)
    });

    let expected_code = r#"
      import { x } from 'other';
    "#
    .trim_start()
    .trim_end_matches(|p: char| p == ' ');

    assert_eq!(output_code, expected_code);
    assert_eq!(diagnostics, []);
    assert_dependency(
      &items,
      DependencyKind::Import,
      "other",
      None,
      DependencyFlags::empty(),
    );
  }

  #[test]
  fn test_export_dependency() {
    let mut items = vec![];
    let mut diagnostics = vec![];
    let config = Config::default();
    let input_code = r#"
      export { x } from 'other';
    "#;

    let RunVisitResult { output_code, .. } = run_fold(input_code, |context| {
      make_dependency_collector(context, &mut items, &mut diagnostics, &config)
    });

    let expected_code = r#"
      export { x } from 'other';
    "#
    .trim_start()
    .trim_end_matches(|p: char| p == ' ');

    assert_eq!(output_code, expected_code);
    assert_eq!(diagnostics, []);
    assert_dependency(
      &items,
      DependencyKind::Export,
      "other",
      None,
      DependencyFlags::empty(),
    );
  }

  #[test]
  fn test_export_star_dependency() {
    let mut items = vec![];
    let mut diagnostics = vec![];
    let config = Config::default();
    let input_code = r#"
      export * from 'other';
    "#;

    let RunVisitResult { output_code, .. } = run_fold(input_code, |context| {
      make_dependency_collector(context, &mut items, &mut diagnostics, &config)
    });

    let expected_code = r#"
      export * from 'other';
    "#
    .trim_start()
    .trim_end_matches(|p: char| p == ' ');

    assert_eq!(output_code, expected_code);
    assert_eq!(diagnostics, []);
    assert_dependency(
      &items,
      DependencyKind::Export,
      "other",
      None,
      DependencyFlags::empty(),
    );
  }

  #[test]
  fn test_require_dependency() {
    let mut items = vec![];
    let mut diagnostics = vec![];
    let config = make_config();
    let input_code = r#"
      const { x } = require('other');
    "#;

    let RunVisitResult { output_code, .. } = run_fold(input_code, |context| {
      make_dependency_collector(context, &mut items, &mut diagnostics, &config)
    });

    let hash = make_placeholder_hash("other", DependencyKind::Require);
    let expected_code = format!(
      r#"
      const {{ x }} = require("{}");
    "#,
      hash
    );
    let expected_code = expected_code
      .trim_start()
      .trim_end_matches(|p: char| p == ' ');

    assert_eq!(output_code, expected_code);
    assert_eq!(diagnostics, []);
    assert_dependency(
      &items,
      DependencyKind::Require,
      "other",
      Some(&hash),
      DependencyFlags::empty(),
    );
  }

  #[test]
  fn test_optional_require_dependency() {
    let mut items = vec![];
    let mut diagnostics = vec![];
    let config = make_config();
    let input_code = r#"
try {
    const { x } = require('other');
} catch (err) {}
    "#;

    let RunVisitResult { output_code, .. } = run_fold(input_code, |context| {
      make_dependency_collector(context, &mut items, &mut diagnostics, &config)
    });

    let hash = make_placeholder_hash("other", DependencyKind::Require);
    let expected_code = format!(
      r#"
try {{
    const {{ x }} = require("{}");
}} catch (err) {{}}
    "#,
      hash
    );
    let expected_code = expected_code
      .trim_start()
      .trim_end_matches(|p: char| p == ' ');

    assert_eq!(output_code, expected_code);
    assert_eq!(diagnostics, []);
    assert_dependency(
      &items,
      DependencyKind::Require,
      "other",
      Some(&hash),
      DependencyFlags::OPTIONAL,
    );
  }

  // Require is treated as dynamic import
  #[test]
  fn test_compiled_dynamic_imports() {
    let mut items = vec![];
    let mut diagnostics = vec![];
    let config = make_config();
    let input_code = r#"
Promise.resolve().then(() => require('other'));
    "#;

    let RunVisitResult { output_code, .. } = run_fold(input_code, |context| {
      make_dependency_collector(context, &mut items, &mut diagnostics, &config)
    });

    let hash = make_placeholder_hash("other", DependencyKind::DynamicImport);
    let expected_code = format!(
      r#"
Promise.resolve().then(()=>import("{}"));
    "#,
      hash
    );
    let expected_code = expected_code
      .trim_start()
      .trim_end_matches(|p: char| p == ' ');

    assert_eq!(output_code, expected_code);
    assert_eq!(diagnostics, []);
    assert_dependency(
      &items,
      DependencyKind::DynamicImport,
      "other",
      Some(&hash),
      DependencyFlags::empty(),
    );
  }

  #[test]
  fn test_promise_chain_after_dynamic_import() {
    let mut items = vec![];
    let mut diagnostics = vec![];
    let config = make_config();
    let input_code = r#"
import('other');
Promise.resolve().then(() => console.log('done'));
    "#;

    let RunVisitResult { output_code, .. } = run_fold(input_code, |context| {
      make_dependency_collector(context, &mut items, &mut diagnostics, &config)
    });

    let hash = make_placeholder_hash("other", DependencyKind::DynamicImport);
    let expected_code = format!(
      r#"
import("{}");
Promise.resolve().then(()=>console.log('done'));
    "#,
      hash
    );
    let expected_code = expected_code
      .trim_start()
      .trim_end_matches(|p: char| p == ' ');

    assert_eq!(output_code, expected_code);
    assert_eq!(diagnostics, []);
    assert_eq!(items.len(), 1);
  }

  // Require is treated as dynamic import
  #[test]
  fn test_compiled_dynamic_imports_with_chain() {
    let mut items = vec![];
    let mut diagnostics = vec![];
    let config = make_config();
    let input_code = r#"
Promise.resolve().then(() => doSomething(require('other')));
    "#;

    let RunVisitResult { output_code, .. } = run_fold(input_code, |context| {
      make_dependency_collector(context, &mut items, &mut diagnostics, &config)
    });

    let hash = make_placeholder_hash("other", DependencyKind::DynamicImport);
    let expected_code = format!(
      r#"
Promise.resolve().then(function() {{
    return import("{}");
}}).then((res)=>doSomething(res));
    "#,
      hash
    );
    let expected_code = expected_code
      .trim_start()
      .trim_end_matches(|p: char| p == ' ');

    assert_eq!(output_code, expected_code);
    assert_eq!(diagnostics, []);
    assert_dependency(
      &items,
      DependencyKind::DynamicImport,
      "other",
      Some(&hash),
      DependencyFlags::empty(),
    );
  }

  // Require is treated as dynamic import
  #[test]
  fn test_compiled_dynamic_imports_with_function_chain() {
    let mut items = vec![];
    let mut diagnostics = vec![];
    let config = make_config();
    let input_code = r#"
Promise.resolve().then(function() { return doSomething(require('other')); });
    "#;

    let RunVisitResult { output_code, .. } = run_fold(input_code, |context| {
      make_dependency_collector(context, &mut items, &mut diagnostics, &config)
    });

    let hash = make_placeholder_hash("other", DependencyKind::DynamicImport);
    let expected_code = format!(
      r#"
Promise.resolve().then(function() {{
    return import("{}");
}}).then(function(res) {{
    return doSomething(res);
}});
    "#,
      hash
    );
    let expected_code = expected_code
      .trim_start()
      .trim_end_matches(|p: char| p == ' ');

    assert_eq!(output_code, expected_code);
    assert_eq!(diagnostics, []);
    assert_dependency(
      &items,
      DependencyKind::DynamicImport,
      "other",
      Some(&hash),
      DependencyFlags::empty(),
    );
  }

  // Require is treated as dynamic import
  #[test]
  fn test_new_promise_require_imports() {
    let mut items = vec![];
    let mut diagnostics = vec![];
    let config = make_config();
    let input_code = r#"
new Promise((resolve) => resolve(require("other")));
    "#;

    let RunVisitResult { output_code, .. } = run_fold(input_code, |context| {
      make_dependency_collector(context, &mut items, &mut diagnostics, &config)
    });

    let hash = make_placeholder_hash("other", DependencyKind::DynamicImport);
    let expected_code = format!(
      r#"
new Promise((resolve)=>resolve(import("{}")));
    "#,
      hash
    );
    let expected_code = expected_code
      .trim_start()
      .trim_end_matches(|p: char| p == ' ');

    assert_eq!(output_code, expected_code);
    assert_eq!(diagnostics, []);
    assert_dependency(
      &items,
      DependencyKind::DynamicImport,
      "other",
      Some(&hash),
      DependencyFlags::empty(),
    );
  }

  // Require is treated as dynamic import
  #[test]
  fn test_new_promise_require_imports_with_function_expr() {
    let mut items = vec![];
    let mut diagnostics = vec![];
    let config = make_config();
    let input_code = r#"
new Promise(function(resolve) { return resolve(require("other")) });
    "#;

    let RunVisitResult { output_code, .. } = run_fold(input_code, |context| {
      make_dependency_collector(context, &mut items, &mut diagnostics, &config)
    });

    let hash = make_placeholder_hash("other", DependencyKind::DynamicImport);
    let expected_code = format!(
      r#"
new Promise(function(resolve) {{
    return resolve(import("{}"));
}});
    "#,
      hash
    );
    let expected_code = expected_code
      .trim_start()
      .trim_end_matches(|p: char| p == ' ');

    assert_eq!(output_code, expected_code);
    assert_eq!(diagnostics, []);
    assert_dependency(
      &items,
      DependencyKind::DynamicImport,
      "other",
      Some(&hash),
      DependencyFlags::empty(),
    );
  }

  // Require is treated as dynamic import
  #[test]
  fn test_promise_resolve_require_dynamic_import() {
    let mut items = vec![];
    let mut diagnostics = vec![];
    let config = make_config();
    let input_code = r#"
Promise.resolve(require("other"));
    "#;

    let RunVisitResult { output_code, .. } = run_fold(input_code, |context| {
      make_dependency_collector(context, &mut items, &mut diagnostics, &config)
    });

    let hash = make_placeholder_hash("other", DependencyKind::DynamicImport);
    let expected_code = format!(
      r#"
Promise.resolve(import("{}"));
    "#,
      hash
    );
    let expected_code = expected_code
      .trim_start()
      .trim_end_matches(|p: char| p == ' ');

    assert_eq!(output_code, expected_code);
    assert_eq!(diagnostics, []);
    assert_dependency(
      &items,
      DependencyKind::DynamicImport,
      "other",
      Some(&hash),
      DependencyFlags::empty(),
    );
  }

  #[test]
  fn test_worker_dependency() {
    let mut items = vec![];
    let mut diagnostics = vec![];
    // A browser without module workers, so the `type: 'module'` option is removed.
    let config = Config {
      target: Arc::new(Target {
        engines: Engines {
          browsers: Browsers {
            firefox: Some("100".parse().unwrap()),
            ..Default::default()
          },
          ..Default::default()
        },
        ..Default::default()
      }),
      ..make_config()
    };
    let input_code = r#"
      new Worker(new URL('other', import.meta.url), {type: 'module'});
    "#;

    let RunVisitResult { output_code, .. } = run_fold(input_code, |context| {
      make_dependency_collector(context, &mut items, &mut diagnostics, &config)
    });

    let hash = make_placeholder_hash("other", DependencyKind::WebWorker);
    let expected_code = format!(
      r#"
      new Worker(new URL(require("{}"), "file:" + __filename));
    "#,
      hash
    );
    let expected_code = expected_code
      .trim_start()
      .trim_end_matches(|p: char| p == ' ');

    assert_eq!(output_code, expected_code);
    assert_eq!(diagnostics, []);
    assert_dependency(
      &items,
      DependencyKind::WebWorker,
      "other",
      Some(&hash),
      DependencyFlags::IS_WEBWORKER,
    );
    assert_eq!(items[0].target.environment, Environment::WebWorker);
    assert_eq!(items[0].target.source_type, SourceType::Module);
  }

  #[test]
  fn test_service_worker_dependency() {
    let mut items = vec![];
    let mut diagnostics = vec![];
    let config = make_config();
    let input_code = r#"
      navigator.serviceWorker.register(new URL('other', import.meta.url), {type: 'module'});
    "#;

    let RunVisitResult { output_code, .. } = run_fold(input_code, |context| {
      make_dependency_collector(context, &mut items, &mut diagnostics, &config)
    });

    let hash = make_placeholder_hash("other", DependencyKind::ServiceWorker);
    let expected_code = format!(
      r#"
      navigator.serviceWorker.register(new URL(require("{}"), "file:" + __filename));
    "#,
      hash
    );
    let expected_code = expected_code
      .trim_start()
      .trim_end_matches(|p: char| p == ' ');

    assert_eq!(output_code, expected_code);
    assert_eq!(diagnostics, []);
    assert_dependency(
      &items,
      DependencyKind::ServiceWorker,
      "other",
      Some(&hash),
      DependencyFlags::NEEDS_STABLE_NAME,
    );
    assert_eq!(items[0].target.environment, Environment::ServiceWorker);
    assert_eq!(items[0].target.source_type, SourceType::Module);
  }

  #[test]
  fn test_worklet_dependency() {
    let mut items = vec![];
    let mut diagnostics = vec![];
    let config = make_config();
    let input_code = r#"
      CSS.paintWorklet.addModule(new URL('other', import.meta.url));
    "#;

    let RunVisitResult { output_code, .. } = run_fold(input_code, |context| {
      make_dependency_collector(context, &mut items, &mut diagnostics, &config)
    });

    let hash = make_placeholder_hash("other", DependencyKind::Worklet);
    let expected_code = format!(
      r#"
      CSS.paintWorklet.addModule(new URL(require("{}"), "file:" + __filename));
    "#,
      hash
    );
    let expected_code = expected_code
      .trim_start()
      .trim_end_matches(|p: char| p == ' ');

    assert_eq!(output_code, expected_code);
    assert_eq!(diagnostics, []);
    assert_dependency(
      &items,
      DependencyKind::Worklet,
      "other",
      Some(&hash),
      DependencyFlags::empty(),
    );
    assert_eq!(items[0].target.environment, Environment::Worklet);
  }

  #[test]
  fn test_url_dependency() {
    let mut items = vec![];
    let mut diagnostics = vec![];
    let config = make_config();
    let input_code = r#"
let img = document.createElement('img');
img.src = new URL('hero.jpg', import.meta.url);
document.body.appendChild(img);
    "#;

    let RunVisitResult { output_code, .. } = run_fold(input_code, |context| {
      make_dependency_collector(context, &mut items, &mut diagnostics, &config)
    });

    let hash = make_placeholder_hash("hero.jpg", DependencyKind::Url);
    // TODO
    let expected_code = format!(
      r#"
let img = document.createElement('img');
img.src = new URL(new URL(require("{}"), "file:" + __filename));
document.body.appendChild(img);
    "#,
      hash
    );
    let expected_code = expected_code
      .trim_start()
      .trim_end_matches(|p: char| p == ' ');

    assert_eq!(output_code, expected_code);
    assert_eq!(diagnostics, []);
    assert_dependency(
      &items,
      DependencyKind::Url,
      "hero.jpg",
      Some(&hash),
      DependencyFlags::empty(),
    );
  }

  #[test]
  fn test_require_cache_replaced_with_module_bundle_cache() {
    let mut items = vec![];
    let mut diagnostics = vec![];
    let config = make_config();
    let input_code = r#"
      Object.keys(require.cache);
    "#;

    let RunVisitResult { output_code, .. } = run_fold(input_code, |context| {
      make_dependency_collector(context, &mut items, &mut diagnostics, &config)
    });

    let expected_code = r#"
      Object.keys(module.bundle.cache);
    "#;
    let expected_code = expected_code
      .trim_start()
      .trim_end_matches(|p: char| p == ' ');
    assert_eq!(output_code, expected_code);
    assert_eq!(diagnostics, []);
    assert!(items.is_empty());
  }

  #[test]
  fn test_require_cache_library_replaced_with_parcel_require_cache() {
    let mut items = vec![];
    let mut diagnostics = vec![];
    let config = Config {
      target: Arc::new(Target {
        flags: EnvironmentFlags::IS_LIBRARY,
        ..Default::default()
      }),
      ..make_config()
    };
    let input_code = r#"
      Object.keys(require.cache);
    "#;

    let RunVisitResult { output_code, .. } = run_fold(input_code, |context| {
      make_dependency_collector(context, &mut items, &mut diagnostics, &config)
    });

    let expected_code = r#"
      Object.keys(parcelRequire.cache);
    "#;
    let expected_code = expected_code
      .trim_start()
      .trim_end_matches(|p: char| p == ' ');
    assert_eq!(output_code, expected_code);
    assert_eq!(diagnostics, []);
    assert!(items.is_empty());
  }

  #[test]
  fn test_require_cache_esm_library_stubbed_with_empty_object() {
    let mut items = vec![];
    let mut diagnostics = vec![];
    let config = Config {
      target: Arc::new(Target {
        flags: EnvironmentFlags::IS_LIBRARY,
        output_format: OutputFormat::Esmodule,
        ..Default::default()
      }),
      ..make_config()
    };
    let input_code = r#"
      Object.keys(require.cache);
    "#;

    let RunVisitResult { output_code, .. } = run_fold(input_code, |context| {
      make_dependency_collector(context, &mut items, &mut diagnostics, &config)
    });

    let expected_code = r#"
      Object.keys({});
    "#;
    let expected_code = expected_code
      .trim_start()
      .trim_end_matches(|p: char| p == ' ');
    assert_eq!(output_code, expected_code);
    assert_eq!(diagnostics, []);
    assert!(items.is_empty());
  }

  #[test]
  fn test_other_require_properties_still_replaced_with_undefined() {
    let mut items = vec![];
    let mut diagnostics = vec![];
    let config = make_config();
    let input_code = r#"
      require.extensions;
      require.resolve;
    "#;

    let RunVisitResult { output_code, .. } = run_fold(input_code, |context| {
      make_dependency_collector(context, &mut items, &mut diagnostics, &config)
    });

    let expected_code = r#"undefined;
undefined;
"#;
    let expected_code = expected_code
      .trim_start()
      .trim_end_matches(|p: char| p == ' ');
    assert_eq!(output_code, expected_code);
    assert_eq!(diagnostics, []);
    assert!(items.is_empty());
  }
}
