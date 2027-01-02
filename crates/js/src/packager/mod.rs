use std::{collections::HashSet, fmt::Write, sync::Arc};

use crate::transformer::{
  Ast,
  async_module::wrap_async_module,
  node_replacer,
  refresh::{react_refresh_text, unused_name},
};
use indexmap::{IndexMap, IndexSet};
use parcel_core::*;
use rayon::iter::{IndexedParallelIterator, IntoParallelRefIterator, ParallelIterator};
use swc_core::{
  common::{DUMMY_SP, SyntaxContext},
  ecma::ast::{
    Decl, Expr, Id, Ident, ImportDecl, ImportSpecifier, ImportStarAsSpecifier, ModuleDecl,
    ModuleItem, Pat, Stmt,
  },
  quote, quote_expr,
};

mod assets;
mod dependencies;
mod local_modules;
mod printer;
mod rsc;
mod script;
mod synthetic;
pub mod tree_shake;

pub use dependencies::asset_dependencies;
use dependencies::{awaited_bundles, manifest_entries, static_import_ids, static_imports};
pub(crate) use dependencies::{bundle_dependencies, embedded_assets, embedded_css_modules};
pub use local_modules::LocalModules;
pub use rsc::RscLinker;
use synthetic::AsyncRegistration;
pub use synthetic::{BundleShim, SyntheticAsset};
pub use tree_shake::{ModuleId, Resolution, tree_shake};

use crate::{
  GeneratedCode, JsContent,
  runtime_modules::{APP_ESM_HELPERS, EsmHelpers},
};
use printer::Printer;
pub(crate) use printer::{MapJson, SectionMap, SourceMapSection, source_map_index};
use script::{link_script, minify_script};

const RUNTIME_MODULES: &str = "m";
const RUNTIME_PARCEL_REQUIRE_NAME: &str = "p";
const RUNTIME_EXTERNALS: &str = "x";
const RUNTIME_MANIFEST: &str = "k";
const RUNTIME_ENTRIES: &str = "e";
const RUNTIME_MAIN_ENTRY: &str = "n";
const RUNTIME_AWAITED_BUNDLES: &str = "b";
const RUNTIME_REQUIRE: &str = "r";
const RUNTIME_DIST_DIR: &str = "d";
const RUNTIME_PUBLIC_URL: &str = "u";
const RUNTIME_BUNDLE_URL: &str = "l";
/// The bundle's CommonJS `module`, or `undefined` in other output formats.
const RUNTIME_COMMONJS_MODULE: &str = "c";
/// The table of a bundle's modules numbered within it (see `LocalModules`).
const RUNTIME_LOCAL_MODULES: &str = "h";
const NODE_PATH: &str = "$parcel$path";
const BUNDLE_DIR: &str = "$parcel$bundleDir";
const IMPORT_META: &str = "$parcel$importMeta";
const RUNTIME_NODE_PATH: &str = "v";
const RUNTIME_BUNDLE_DIR: &str = "w";

fn runtime_name(
  should_optimize: bool,
  dev_name: &'static str,
  optimized_name: &'static str,
) -> &'static str {
  if should_optimize {
    optimized_name
  } else {
    dev_name
  }
}

impl JsContent {
  pub(crate) fn package_app(
    &self,
    bundle_graph: &BundleGraph,
    bundle: &Bundle,
    get_inline_bundle_content: &dyn Fn(usize) -> Result<Arc<dyn Content>, DiagnosticList>,
    options: &ParcelOptions,
  ) -> Result<Arc<dyn Content>, DiagnosticList> {
    const RUNTIME: &str = include_str!(concat!(env!("OUT_DIR"), "/runtime.min.js"));
    const DEV_RUNTIME: &str = include_str!("../dev-runtime.js");
    // The functions modules converted from ESM call (see `EsmHelpers`). Optimized bundles define
    // those their modules call, by their minified names (see `APP_ESM_HELPERS`). The dev runtime
    // passes them to every module, including hot updates of modules that didn't call them before,
    // so development bundles always define them all.
    const DEV_ESM_HELPER_FUNCTIONS: &str = concat!(
      include_str!("../esm-helpers.js"),
      include_str!("../esm-export-all.js")
    );

    let should_build_source_map = bundle.target.source_map.is_some();
    let should_optimize = bundle
      .target
      .flags
      .contains(EnvironmentFlags::SHOULD_OPTIMIZE);

    // A classic script's only asset runs unwrapped, so its top-level declarations are globals (see
    // `package_script`). What its dependencies resolve to goes in the module table before it.
    let script = if bundle.target.source_type == SourceType::Script {
      assert_eq!(bundle.assets.len(), 1);
      Some(bundle.assets[0])
    } else {
      None
    };

    // Resolve dependencies before writing the bundle preamble. Some dependency
    // resolutions, such as synchronous bundles in ESM output, must be emitted
    // as top-level imports before the module table.
    let mut synthetic_assets = IndexSet::new();
    let local_modules = LocalModules::new(
      bundle_graph,
      bundle,
      script.is_some(),
      should_optimize,
      options,
    );
    // Optimized modules skip interop for modules with the `__esModule` flag, and drop the flags
    // nothing else reads (see `Interop`). Hot updates may replace a module with one without it.
    let skips_interop = should_optimize && options.hmr.is_none();
    let script_dependencies = match script {
      Some(asset_index) => asset_dependencies(
        asset_index,
        bundle_graph.asset_graph.asset(asset_index),
        bundle_graph,
        Some(bundle),
        &mut synthetic_assets,
        None,
        &local_modules,
        skips_interop,
        &options.project_root,
      )?,
      None => IndexMap::new(),
    };

    // Each module's dependencies are resolved, and the module generated (tree shaken, minified and
    // printed), independently of the others, so do both in parallel. Each collects the synthetic
    // assets it needs, which are merged in bundle order, as if resolved one after the other.
    let source_root: Option<Arc<str>> =
      bundle_source_root(bundle, &options.project_root).map(Into::into);
    let render = |asset_index: AssetIndex| -> Result<_, DiagnosticList> {
      let asset = bundle_graph.asset_graph.asset(asset_index);
      let mut synthetic = IndexSet::new();
      let dependencies = asset_dependencies(
        asset_index,
        asset,
        bundle_graph,
        Some(bundle),
        &mut synthetic,
        None,
        &local_modules,
        skips_interop,
        &options.project_root,
      )?;
      let module = render_asset_module(
        asset,
        local_modules.id(bundle_graph, asset_index),
        bundle,
        bundle_graph.is_async_asset(asset_index),
        dependencies,
        skips_interop && !asset.symbols.exports_object_used,
        source_root.as_ref(),
        should_build_source_map,
        should_optimize,
      )?;
      Ok((synthetic, module))
    };
    // Start with the largest modules, so that one big module (e.g. react-dom) isn't picked up
    // last and left to finish alone while the rest of the pool is idle. The results are put back
    // in bundle order below.
    let mut order: Vec<(usize, AssetIndex)> = bundle
      .assets
      .iter()
      .copied()
      .filter(|&asset_index| script != Some(asset_index))
      .enumerate()
      .collect();
    order.sort_by_cached_key(|&(_, asset_index)| {
      std::cmp::Reverse(
        bundle_graph
          .asset_graph
          .asset(asset_index)
          .content
          .estimate_size()
          .unwrap_or(0),
      )
    });
    // One module per task: rayon otherwise hands each thread a contiguous chunk to render
    // sequentially, which after sorting would put all the largest modules on one thread.
    let mut rendered = order
      .par_iter()
      .with_max_len(1)
      .map(|&(position, asset_index)| (position, render(asset_index)))
      .collect::<Vec<_>>();
    rendered.sort_unstable_by_key(|&(position, _)| position);
    let rendered = rendered.into_iter().map(|(_, result)| result);
    let mut modules = Vec::with_capacity(order.len());
    for result in rendered {
      let (synthetic, module) = result?;
      synthetic_assets.extend(synthetic);
      modules.push(module);
    }
    // The helpers the bundle defines: those its modules still call after packaging removed some
    // calls, e.g. of unused exports or interop, and those a classic script called when transformed.
    let mut used_helpers = modules
      .iter()
      .fold(EsmHelpers::empty(), |used, module| used | module.helpers);
    if let Some(asset_index) = script
      && let Some(content) = bundle_graph
        .asset_graph
        .asset(asset_index)
        .content
        .downcast_ref::<JsContent>()
    {
      used_helpers |= content.used_esm_helpers;
    }

    let setup_modules = bundle_graph.links().for_bundle(bundle.id);
    let script = match script {
      Some(asset_index) => {
        let asset = bundle_graph.asset_graph.asset(asset_index);
        let Some(content) = asset.content.downcast_ref::<JsContent>() else {
          return Ok(asset.content.clone());
        };
        let script = package_script(content, asset, bundle, script_dependencies, options)?;
        // Without a module table, the script is the whole bundle.
        if synthetic_assets.is_empty() && setup_modules.is_empty() {
          return Ok(match script.1 {
            Some(map) => Arc::new(ContentWithSourceMap::new(script.0, map.into_bytes())),
            None => Arc::new(BufferContent::new(script.0)),
          });
        }
        Some(script)
      }
      None => None,
    };

    // Async modules are entered through the runtime's module evaluator, and async entries evaluated
    // by it (see `tla-runtime.js`).
    if bundle
      .assets
      .iter()
      .any(|asset| bundle_graph.is_async_asset(*asset))
    {
      synthetic_assets.insert(SyntheticAsset::AsyncEvaluator);
    }
    for entry in &bundle.entry_assets {
      if bundle_graph.is_async_asset(*entry) {
        synthetic_assets.insert(SyntheticAsset::AsyncEntry(*entry));
      }
    }

    // Linked modules that run before the bundle's entries (see `Linker::link_entry`).
    for (index, module) in setup_modules.iter().enumerate() {
      if module.evaluates_async() {
        synthetic_assets.insert(SyntheticAsset::AsyncEvaluator);
      }
      synthetic_assets.insert(SyntheticAsset::Link {
        key: LinkKey::Entry {
          bundle: bundle.id,
          index: index as u32,
        },
        interop_flag: false,
      });
    }

    let mut printer = Printer::new(should_build_source_map, should_optimize);
    if let Some(main) = bundle.main_entry_asset {
      let asset = &bundle_graph.asset_graph.asset(main);
      if let Some(content) = asset.content.downcast_ref::<JsContent>() {
        if let Some(shebang) = &content.shebang {
          write!(printer, "#!{}\n", shebang)?;
        }
      }
    }

    // A script declares its own (see `package_script`).
    if script.is_none() {
      write_node_replacement_helpers(&mut printer, bundle_graph, bundle, options)?;
    }
    let externals = write_externals(&mut printer, bundle_graph, bundle)?;
    let sync_bundles =
      write_sync_bundle_imports(&mut printer, bundle_graph, bundle, &synthetic_assets)?;
    write_bundle_references(&mut printer, bundle_graph, bundle)?;

    // Classic scripts share one global scope (a page's, or a worker's with its `importScripts`), so
    // each keeps its module table and runtime to itself. Bundles link through `globalThis`.
    let is_global = bundle.target.output_format == OutputFormat::Global;
    // Modules numbered within the bundle go in an array of their own, in order (see `LocalModules`).
    let (local_modules, modules): (Vec<_>, Vec<_>) = modules
      .into_iter()
      .partition(|module| matches!(module.id, ModuleId::Local(_)));
    if is_global {
      printer.write_str("(function(){")?;
    }

    printer.write_var(
      runtime_name(should_optimize, "modules", RUNTIME_MODULES),
      "{",
      false,
    )?;

    // Hot updates may add the first one.
    let has_file_urls = (options.hmr.is_some() && dependencies::has_file_urls(&bundle.target))
      || synthetic_assets.iter().any(|asset| {
        matches!(
          asset,
          SyntheticAsset::Bundle {
            kind: BundleShim::FileUrl,
            ..
          }
        )
      });
    let mut first = !write_modules(&mut printer, modules)?;
    for synthetic_asset in synthetic_assets {
      if bundle.target.output_format == OutputFormat::Esmodule
        && matches!(
          &synthetic_asset,
          SyntheticAsset::Bundle {
            kind: BundleShim::Sync,
            ..
          }
        )
      {
        continue;
      }

      if !first {
        printer.write_char(',')?;
      }
      first = false;

      write_synthetic_module(
        &mut printer,
        &synthetic_asset,
        bundle_graph,
        bundle,
        get_inline_bundle_content,
        &options.project_root,
        should_optimize,
      )?;
    }

    printer.write_str("};")?;
    printer.newline()?;
    if should_optimize {
      printer.write_var(RUNTIME_LOCAL_MODULES, "[", false)?;
      write_modules(&mut printer, local_modules)?;
      printer.write_str("];")?;
      printer.newline()?;
    }
    printer.newline()?;

    if should_optimize {
      for (function, code) in APP_ESM_HELPERS {
        if EsmHelpers::from_function(function)
          .is_some_and(|(helper, _)| used_helpers.contains(helper))
        {
          printer.write_str(code)?;
        }
      }
    } else {
      printer.write_str(DEV_ESM_HELPER_FUNCTIONS)?;
    }

    write_runtime_globals(
      &mut printer,
      bundle_graph,
      bundle,
      setup_modules,
      &externals,
      &sync_bundles,
      has_file_urls,
      &options.project_root,
      should_optimize,
      options,
    )?;

    if !should_optimize {
      printer.write_str(DEV_RUNTIME)?;
    } else if bundle.is_context_root() || rsc::hosts_client_runtime(bundle_graph, bundle) {
      printer.write_str(RUNTIME)?;
    } else {
      write!(
        printer,
        "var {RUNTIME_REQUIRE};(globalThis[{RUNTIME_PARCEL_REQUIRE_NAME}]=globalThis[{RUNTIME_PARCEL_REQUIRE_NAME}]||[]).push(g=>{{{RUNTIME_REQUIRE}=g({RUNTIME_MODULES},{RUNTIME_LOCAL_MODULES},{RUNTIME_EXTERNALS},{RUNTIME_MANIFEST})"
      )?;
      // Bundles without their own runtime register immediately or queue until a root loads.
      // Run setup inside the callback, once this bundle's require is available.
      for module in setup_modules {
        write!(
          printer,
          ";{RUNTIME_REQUIRE}({})",
          serde_json::to_string(&module.id)?
        )?;
      }
      printer.write_str("})")?;
    }
    if is_global {
      printer.write_str("\n})();")?;
    }
    if bundle.target.output_format == OutputFormat::Esmodule
      && bundle.target.source_type != SourceType::Script
    {
      write_entry_exports(&mut printer, bundle_graph, bundle, should_optimize, options)?;
    }
    if let Some((code, map)) = script {
      printer.newline()?;
      printer.add_source_map(map.map(SectionMap::new));
      printer.write_str(std::str::from_utf8(&code).unwrap())?;
    }
    printer.end_source_map();
    printer.into_content()
  }
}

/// Generates a classic script, linking its dependencies through the global require of the module
/// table before it, and minified without renaming its top-level declarations, which are globals.
fn package_script(
  content: &JsContent,
  asset: &Asset,
  bundle: &Bundle,
  dependencies: IndexMap<String, Resolution<'_>>,
  options: &ParcelOptions,
) -> Result<(Vec<u8>, Option<String>), DiagnosticList> {
  let should_optimize = bundle
    .target
    .flags
    .contains(EnvironmentFlags::SHOULD_OPTIMIZE);
  let mut ast = content.ast()?.clone();
  insert_node_replacements(&mut ast, content, asset, bundle, should_optimize);
  insert_node_replacement_helpers(&mut ast, content, &bundle.target, should_optimize);
  if !dependencies.is_empty() {
    link_script(&mut ast, dependencies, "parcelRequire".into());
  }
  if should_optimize {
    minify_script(&mut ast);
  }
  content.to_code(
    &ast,
    bundle.target.source_map.is_some(),
    bundle_source_root(bundle, &options.project_root).as_deref(),
    should_optimize,
  )
}

fn sync_bundle_binding(bundle: &Bundle) -> String {
  format!("__parcelSyncBundle{:x}", bundle.id)
}

/// Hoists synchronous bundle dependencies in ESM output. They are registered
/// in the runtime's external value map under the synthetic bundle id, allowing
/// transformed `require` calls to resolve them without a nested shim module.
fn write_sync_bundle_imports(
  printer: &mut Printer,
  bundle_graph: &BundleGraph,
  bundle: &Bundle,
  synthetic_assets: &IndexSet<SyntheticAsset>,
) -> Result<IndexSet<u32>, DiagnosticList> {
  let mut sync_bundles = IndexSet::new();
  if bundle.target.output_format != OutputFormat::Esmodule {
    return Ok(sync_bundles);
  }

  for synthetic_asset in synthetic_assets {
    let SyntheticAsset::Bundle {
      bundle: bundle_index,
      kind: BundleShim::Sync,
    } = synthetic_asset
    else {
      continue;
    };

    let resolved_bundle = &bundle_graph.bundles[*bundle_index as usize];
    let specifier = resolved_bundle.relative_specifier(bundle).unwrap();
    write!(
      printer,
      "import {} from {}",
      sync_bundle_binding(resolved_bundle),
      serde_json::to_string(&specifier)?,
    )?;
    if resolved_bundle.ty == AssetType::Json {
      printer.write_str(" with {type:\"json\"};")?;
    } else {
      printer.write_char(';')?;
    }
    printer.newline()?;
    sync_bundles.insert(*bundle_index);
  }

  Ok(sync_bundles)
}

/// The external modules the bundle requires. ESM output imports them up front, because `require` is
/// unavailable, while CommonJS output requires each when it's used (see `write_runtime_globals`).
/// Either way, the runtime finds them in the bundle's own `externals` rather than asking the other
/// bundles, which may not be able to require them: a CommonJS server also loads ESM client bundles.
fn write_externals(
  printer: &mut Printer,
  bundle_graph: &BundleGraph,
  bundle: &Bundle,
) -> Result<IndexSet<String>, DiagnosticList> {
  let mut externals = IndexSet::new();
  let is_esm = bundle.target.output_format == OutputFormat::Esmodule;
  if !is_esm && bundle.target.output_format != OutputFormat::Commonjs {
    return Ok(externals);
  }

  for asset_index in &bundle.assets {
    let asset = &bundle_graph.asset_graph.asset(*asset_index);
    for (dependency_index, dependency) in asset.dependencies.iter().enumerate() {
      // An import of a missing module can't be caught.
      if !(is_esm && dependency.flags.contains(DependencyFlags::OPTIONAL))
        && bundle_graph.dependency_resolution(*asset_index, dependency_index)
          == BundleGraphDependencyResolution::External
      {
        externals.insert(
          dependencies::external_specifier(&dependency.specifier, &bundle.target).into_owned(),
        );
      }
    }
  }

  if !is_esm {
    return Ok(externals);
  }

  for (index, external) in externals.iter().enumerate() {
    write!(
      printer,
      "import * as __parcelExternal{} from {};",
      index,
      serde_json::to_string(external)?
    )?;
    printer.newline()?;
  }

  Ok(externals)
}

/// Writes imports for the bundles this one needs loaded first (see `static_imports`).
fn write_bundle_references(
  printer: &mut Printer,
  bundle_graph: &BundleGraph,
  bundle: &Bundle,
) -> Result<(), DiagnosticList> {
  for b in static_imports(bundle_graph, bundle) {
    let referenced = &bundle_graph.bundles[b];
    let specifier = referenced.relative_specifier(bundle).unwrap();
    if bundle.target.output_format == OutputFormat::Commonjs {
      write!(printer, "require({});", serde_json::to_string(&specifier)?)?;
    } else if bundle.target.output_format == OutputFormat::Global
      && bundle.target.environment.is_worker()
    {
      // Classic workers can't `import`, but load scripts synchronously, relative to their own URL.
      write!(
        printer,
        "importScripts({});",
        serde_json::to_string(&specifier)?
      )?;
    } else {
      write!(printer, "import {};", serde_json::to_string(&specifier)?)?;
    }
    printer.newline()?;
  }

  Ok(())
}

/// A module of the bundle's module table, generated independently of the others.
struct RenderedModule<'a> {
  id: ModuleId<'a>,
  /// Code written before the module's own, outside of its source map.
  prefix: String,
  code: ModuleCode,
  /// Code written after the module's own.
  suffix: String,
  map: Option<SectionMap>,
  /// The serialized dependencies written after an unoptimized module, or `None` for an optimized
  /// JS module, which is written as an expression.
  trailer: Option<String>,
  /// The ESM helpers an optimized module calls, which its bundle defines.
  helpers: EsmHelpers,
}

enum ModuleCode {
  Owned(Vec<u8>),
  /// Code generated when the module was transformed, which the bundle references rather than
  /// copies, with text inserted at an offset (where an async module waits for its imports).
  Shared {
    code: Arc<str>,
    insert: Option<(usize, String)>,
  },
}

impl<'a> RenderedModule<'a> {
  fn new(id: ModuleId<'a>, code: Vec<u8>, map: Option<String>, trailer: Option<String>) -> Self {
    RenderedModule {
      id,
      prefix: String::new(),
      code: ModuleCode::Owned(code),
      suffix: String::new(),
      map: map.map(SectionMap::new),
      trailer,
      helpers: EsmHelpers::empty(),
    }
  }

  fn write(self, printer: &mut Printer) -> Result<(), DiagnosticList> {
    printer.write_module_header(&self.id)?;
    printer.write_str(&self.prefix)?;
    printer.add_source_map(self.map);
    match (self.trailer, self.code) {
      (None, ModuleCode::Owned(code)) => printer.write_expression_code(code)?,
      (None, ModuleCode::Shared { .. }) => {
        unreachable!("optimized bundles render modules from their AST")
      }
      (Some(deps), code) => {
        match code {
          ModuleCode::Owned(code) => printer.write_owned(
            String::from_utf8(code).map_err(|e| Diagnostic::from_message(e.to_string()))?,
          ),
          ModuleCode::Shared { code, insert: None } => printer.write_shared(&code, 0..code.len()),
          ModuleCode::Shared {
            code,
            insert: Some((at, text)),
          } => {
            printer.write_shared(&code, 0..at);
            printer.write_str(&text)?;
            printer.write_shared(&code, at..code.len());
          }
        }
        printer.write_str(&self.suffix)?;
        printer.write_module_trailer(deps)?;
      }
    }
    printer.end_source_map();
    Ok(())
  }
}

/// Replaces the initializers of variables that only unrequested exports use with undefined, e.g.
/// `once(() => 1)` in `export const a = /* @__PURE__ */ once(() => 1)`. What they import may have been
/// removed already, so they can't be left to run if the minifier doesn't remove them, e.g. because
/// they refer to each other.
fn remove_unused_initializers(ast: &mut Ast, content: &JsContent, asset: &Asset) {
  let unused: HashSet<&Id> = (content.pure_initializers.iter())
    .filter(|initializer| {
      !(initializer.owners.iter()).any(|&owner| asset.symbols.is_owner_requested(owner))
    })
    .map(|initializer| &initializer.binding)
    .collect();
  if unused.is_empty() {
    return;
  }
  for item in &mut ast.program.body {
    let ModuleItem::Stmt(Stmt::Decl(Decl::Var(var))) = item else {
      continue;
    };
    for decl in &mut var.decls {
      if let Pat::Ident(name) = &decl.name
        && unused.contains(&name.to_id())
      {
        decl.init = Some(Expr::undefined(DUMMY_SP));
      }
    }
  }
}

fn render_asset_module<'a>(
  asset: &Asset,
  id: ModuleId<'a>,
  bundle: &Bundle,
  is_async: bool,
  dependencies: IndexMap<String, Resolution<'a>>,
  unused_interop_flag: bool,
  source_root: Option<&Arc<str>>,
  should_build_source_map: bool,
  should_optimize: bool,
) -> Result<RenderedModule<'a>, DiagnosticList> {
  let Some(content) = asset.content.downcast_ref::<JsContent>() else {
    return Ok(RenderedModule::new(
      id,
      asset.content.read()?,
      None,
      Some(serde_json::to_string(&dependencies)?),
    ));
  };

  // Unoptimized output wraps the module's generated code as text, optimized output is tree shaken
  // and minified from its AST.
  if !should_optimize {
    let generated = content.generated_code(should_build_source_map)?;
    return render_generated_module(
      asset,
      content,
      &generated,
      id,
      bundle,
      is_async,
      dependencies,
      source_root.filter(|_| should_build_source_map),
      should_build_source_map,
    );
  }

  let mut ast = content.ast()?.clone();
  remove_unused_initializers(&mut ast, content, asset);
  if is_async {
    // The runtime's module evaluator runs it (see `tla-runtime.js`).
    wrap_async_module(
      &mut ast,
      content.esm_prologue_len,
      &static_import_ids(asset, &dependencies),
      asset.flags.contains(AssetFlags::HAS_TOP_LEVEL_AWAIT),
    );
  }
  insert_node_replacements(&mut ast, content, asset, bundle, true);

  let used_symbols = asset
    .symbols
    .exports
    .iter()
    .filter(|e| e.requested)
    .map(|e| e.exported.as_str().into())
    .chain(
      asset
        .symbols
        .indirect
        .iter()
        .filter(|e| e.requested)
        .map(|e| e.exported.as_str().into()),
    )
    .collect();
  let helpers = tree_shake(
    &mut ast,
    used_symbols,
    dependencies,
    true,
    false,
    RUNTIME_REQUIRE.into(),
    match id {
      ModuleId::Local(index) => Some(index),
      ModuleId::Global(_) => None,
    },
    unused_interop_flag,
    bundle.target.supports(EnvironmentFeature::ArrowFunctions),
  );
  ast.finalize();
  let (code, map) = content.to_code(
    &ast,
    should_build_source_map,
    source_root.map(|root| &**root),
    true,
  )?;
  // Optimized modules are written as expressions, without their dependencies.
  Ok(RenderedModule {
    helpers,
    ..RenderedModule::new(id, code, map, None)
  })
}

/// Renders a module from the code generated when it was transformed, applying what packaging adds
/// to it as text (see `wrap_generated_code`).
fn render_generated_module<'a>(
  asset: &Asset,
  content: &JsContent,
  generated: &GeneratedCode,
  id: ModuleId<'a>,
  bundle: &Bundle,
  is_async: bool,
  dependencies: IndexMap<String, Resolution<'a>>,
  source_root: Option<&Arc<str>>,
  should_build_source_map: bool,
) -> Result<RenderedModule<'a>, DiagnosticList> {
  let bundle_dir = bundle
    .dist_path()
    .parent()
    .unwrap_or(bundle.target.dist_dir);
  let async_imports = is_async
    .then(|| serde_json::to_string(&static_import_ids(asset, &dependencies)))
    .transpose()?;
  let wrapper = wrap_generated_code(
    asset,
    content,
    generated,
    bundle_dir,
    |value| {
      format!(
        "{}.resolve({}, {value})",
        runtime_name(false, NODE_PATH, RUNTIME_NODE_PATH),
        runtime_name(false, BUNDLE_DIR, RUNTIME_BUNDLE_DIR)
      )
    },
    async_imports.as_deref(),
  );

  Ok(RenderedModule {
    id,
    prefix: wrapper.prefix,
    code: ModuleCode::Shared {
      code: generated.code.clone(),
      insert: wrapper.insert,
    },
    suffix: wrapper.suffix,
    map: generated_section_map(generated, should_build_source_map, source_root.cloned()),
    trailer: Some(serde_json::to_string(&dependencies)?),
    helpers: content.used_esm_helpers,
  })
}

/// What the packager writes around a module's generated code, as text, outside of its lines, so
/// that its source map applies as is (see `wrap_generated_code`).
pub(crate) struct TextWrapper {
  pub(crate) prefix: String,
  /// Text to write at an offset in the code, on the empty line after the module's prologue, which
  /// has no mappings.
  pub(crate) insert: Option<(usize, String)>,
  pub(crate) suffix: String,
}

/// What packaging adds to a module's `generated` code as text: the declarations of its Node
/// replacements, resolved with `resolve_node_replacement` from `node_replacements_from`, and the
/// async module wrapper (as `wrap_async_module` does to an AST), if `async_imports` gives the JSON
/// array of the module's static imports, around the React Refresh one (see `refresh`), which goes
/// around the code. Used for modules in bundles and in hot updates, which aren't async.
pub(crate) fn wrap_generated_code(
  asset: &Asset,
  content: &JsContent,
  generated: &GeneratedCode,
  node_replacements_from: PathId,
  resolve_node_replacement: impl Fn(&str) -> String,
  async_imports: Option<&str>,
) -> TextWrapper {
  let source = &*generated.code;
  let mut prefix = String::new();
  write_node_replacement_decls(
    &mut prefix,
    content,
    asset,
    node_replacements_from,
    resolve_node_replacement,
  );

  let refresh = content.react_refresh.then(|| react_refresh_text(source));
  if let Some(refresh) = &refresh {
    prefix.push_str(&refresh.outer);
  }

  let mut wait_for_imports = None;
  let mut async_suffix = None;
  if let Some(imports) = async_imports {
    // The runtime's module evaluator runs it (see `tla-runtime.js`).
    let gate = unused_name(source, "$parcel$tla");
    let wait = unused_name(source, "$parcel$wait");
    let error = unused_name(source, "$parcel$error");
    let has_top_level_await = u8::from(asset.flags.contains(AssetFlags::HAS_TOP_LEVEL_AWAIT));
    prefix.push_str(&format!(
      "require(\"_tla\").enter(module, {imports}, {has_top_level_await}, async function({gate}) {{\ntry {{\n"
    ));
    wait_for_imports = Some(format!(
      "var {wait} = {gate}(); if ({wait}) (await {wait})();"
    ));
    async_suffix = Some(format!(
      "{gate}.d();\n}} catch ({error}) {{\n{gate}.c({error});\n}}\n}});"
    ));
  }

  if let Some(refresh) = &refresh {
    prefix.push_str(&refresh.inner);
  }

  let mut insert = None;
  if let Some(wait_for_imports) = wait_for_imports {
    match generated.prologue_end {
      Some(at) => insert = Some((at, wait_for_imports)),
      None => {
        prefix.push_str(&wait_for_imports);
        prefix.push('\n');
      }
    }
  }

  let mut suffix = String::new();
  if (async_suffix.is_some() || refresh.is_some()) && !source.ends_with('\n') {
    suffix.push('\n');
  }
  if let Some(refresh) = refresh {
    suffix.push_str(&refresh.suffix);
  }
  suffix.extend(async_suffix);

  TextWrapper {
    prefix,
    insert,
    suffix,
  }
}

/// The source map of `generated` code, as a section of a bundle's or hot update's map, if one is
/// being built.
pub(crate) fn generated_section_map(
  generated: &GeneratedCode,
  should_build_source_map: bool,
  source_root: Option<Arc<str>>,
) -> Option<SectionMap> {
  generated
    .map
    .as_ref()
    .filter(|_| should_build_source_map)
    .map(|json| SectionMap {
      json: MapJson::Shared(json.clone()),
      source_root,
    })
}

/// Writes the declarations of the `__filename` and `__dirname` that a Node module uses, one per
/// line, with values that `resolve` creates from their paths (as JS strings) relative to `from`.
/// Like `insert_node_replacement_decls`, for generated code.
fn write_node_replacement_decls(
  out: &mut String,
  content: &JsContent,
  asset: &Asset,
  from: PathId,
  resolve: impl Fn(&str) -> String,
) {
  if !content.needs_filename && !content.needs_dirname {
    return;
  }

  let (filename, dirname) = node_replacement_paths(asset, from);
  for (needed, name, value) in [
    (content.needs_filename, node_replacer::FILENAME, filename),
    (content.needs_dirname, node_replacer::DIRNAME, dirname),
  ] {
    if needed {
      let value = serde_json::to_string(&value).unwrap();
      out.push_str(&format!("var {name} = {};\n", resolve(&value)));
    }
  }
}

fn write_node_replacement_helpers(
  printer: &mut Printer,
  bundle_graph: &BundleGraph,
  bundle: &Bundle,
  options: &ParcelOptions,
) -> Result<(), DiagnosticList> {
  let should_optimize = bundle
    .target
    .flags
    .contains(EnvironmentFlags::SHOULD_OPTIMIZE);
  // Hot updates may add modules that need the helpers (see `hmr::hot_update_code`). workerd reloads
  // the whole worker instead, and may not support Node's modules.
  let hot_updates_need_helpers = options.hmr.is_some()
    && !should_optimize
    && bundle.target.environment.is_node()
    && bundle.target.environment != Environment::Workerd;
  if !hot_updates_need_helpers
    && !bundle.assets.iter().any(|asset_index| {
      bundle_graph
        .asset_graph
        .asset(*asset_index)
        .flags
        .contains(AssetFlags::HAS_NODE_REPLACEMENTS)
    })
  {
    return Ok(());
  }

  let path = runtime_name(should_optimize, NODE_PATH, RUNTIME_NODE_PATH);
  let bundle_dir = runtime_name(should_optimize, BUNDLE_DIR, RUNTIME_BUNDLE_DIR);
  if bundle.target.output_format == OutputFormat::Esmodule {
    let specifier = dependencies::external_specifier("path", &bundle.target);
    writeln!(printer, "import * as {path} from '{specifier}';")?;
    printer.write_var(bundle_dir, "import.meta.dirname", true)?;
  } else {
    printer.write_var(path, "module.require('path')", true)?;
    printer.write_var(bundle_dir, "__dirname", true)?;
  }

  Ok(())
}

pub(super) fn insert_node_replacements(
  ast: &mut Ast,
  content: &JsContent,
  asset: &Asset,
  bundle: &Bundle,
  should_optimize: bool,
) {
  let bundle_dir = bundle
    .dist_path()
    .parent()
    .unwrap_or(bundle.target.dist_dir);
  insert_node_replacement_decls(ast, content, asset, bundle_dir, |ctxt, value| {
    let path = Ident::new(
      runtime_name(should_optimize, NODE_PATH, RUNTIME_NODE_PATH).into(),
      DUMMY_SP,
      ctxt,
    );
    let bundle_dir = Ident::new(
      runtime_name(should_optimize, BUNDLE_DIR, RUNTIME_BUNDLE_DIR).into(),
      DUMMY_SP,
      ctxt,
    );
    quote_expr!(
      "$path.resolve($bundle_dir, $value)",
      path: Ident = path,
      bundle_dir: Ident = bundle_dir,
      value: Expr = value.into()
    )
  });
}

/// Declares the `__filename` and `__dirname` that a Node module uses, with values that `resolve`
/// creates from their paths relative to `from`.
fn insert_node_replacement_decls(
  ast: &mut Ast,
  content: &JsContent,
  asset: &Asset,
  from: PathId,
  resolve: impl Fn(SyntaxContext, String) -> Box<Expr>,
) {
  if !content.needs_filename && !content.needs_dirname {
    return;
  }

  let globals = ast.globals.clone();
  swc_core::common::GLOBALS.set(&globals, || {
    let ctxt = SyntaxContext::empty().apply_mark(ast.unresolved_mark);
    let (filename, dirname) = node_replacement_paths(asset, from);
    let mut items = Vec::with_capacity(2);

    if content.needs_filename {
      let name = Ident::new(node_replacer::FILENAME.into(), DUMMY_SP, ctxt);
      items.push(quote!(
        "var $name = $value" as ModuleItem,
        name: Ident = name,
        value: Expr = *resolve(ctxt, filename)
      ));
    }

    if content.needs_dirname {
      let name = Ident::new(node_replacer::DIRNAME.into(), DUMMY_SP, ctxt);
      items.push(quote!(
        "var $name = $value" as ModuleItem,
        name: Ident = name,
        value: Expr = *resolve(ctxt, dirname)
      ));
    }

    ast.program.body.splice(0..0, items);
  });
}

pub(super) fn insert_node_replacement_helpers(
  ast: &mut Ast,
  content: &JsContent,
  target: &Target,
  should_optimize: bool,
) {
  if !content.needs_filename && !content.needs_dirname {
    return;
  }

  let globals = ast.globals.clone();
  swc_core::common::GLOBALS.set(&globals, || {
    let ctxt = SyntaxContext::empty().apply_mark(ast.unresolved_mark);
    let path = Ident::new(
      runtime_name(should_optimize, NODE_PATH, RUNTIME_NODE_PATH).into(),
      DUMMY_SP,
      ctxt,
    );
    let bundle_dir = Ident::new(
      runtime_name(should_optimize, BUNDLE_DIR, RUNTIME_BUNDLE_DIR).into(),
      DUMMY_SP,
      ctxt,
    );
    let mut items = Vec::new();

    if target.output_format == OutputFormat::Esmodule {
      let specifier = dependencies::external_specifier("path", target);
      items.push(ModuleItem::ModuleDecl(ModuleDecl::Import(ImportDecl {
        src: Box::new(specifier.as_ref().into()),
        phase: Default::default(),
        span: DUMMY_SP,
        specifiers: vec![ImportSpecifier::Namespace(ImportStarAsSpecifier {
          span: DUMMY_SP,
          local: path.clone(),
        })],
        type_only: false,
        with: None,
      })));
      items.push(quote!(
        "var $bundle_dir = import.meta.dirname" as ModuleItem,
        bundle_dir: Ident = bundle_dir,
      ));
    } else {
      let require = Ident::new("require".into(), DUMMY_SP, ctxt);
      items.push(quote!(
        "var $path = $require($value)" as ModuleItem,
        path: Ident = path,
        require: Ident = require,
        value: Expr = "path".into()
      ));
      let dirname = Ident::new("__dirname".into(), DUMMY_SP, ctxt);
      items.push(quote!(
        "var $bundle_dir = $dirname" as ModuleItem,
        bundle_dir: Ident = bundle_dir,
        dirname: Ident = dirname
      ));
    }

    ast.program.body.splice(0..0, items);
  });
}

/// The paths of `asset`'s file and directory relative to the directory `from`.
fn node_replacement_paths(asset: &Asset, from: PathId) -> (String, String) {
  let from = SourceUrl::from_directory_path(&from);

  if let Ok(filename) = asset.loc.url.to_file_path() {
    let dirname = filename.parent().unwrap_or(filename);
    let filename = SourceUrl::from_path(&filename)
      .relative(&from)
      .unwrap_or_else(|| filename.to_path_buf().to_string_lossy().into_owned());
    let dirname = SourceUrl::from_directory_path(&dirname)
      .relative(&from)
      .unwrap_or_else(|| dirname.to_path_buf().to_string_lossy().into_owned());
    (filename, dirname)
  } else {
    let filename = asset
      .loc
      .url
      .relative(&from)
      .unwrap_or_else(|| asset.loc.url.to_string());
    (filename.clone(), filename)
  }
}

fn write_synthetic_module(
  printer: &mut Printer,
  synthetic_asset: &SyntheticAsset,
  bundle_graph: &BundleGraph,
  bundle: &Bundle,
  get_inline_bundle_content: &dyn Fn(usize) -> Result<Arc<dyn Content>, DiagnosticList>,
  project_root: &PathId,
  should_optimize: bool,
) -> Result<(), DiagnosticList> {
  let id = synthetic_asset.id(bundle_graph, project_root);
  let registration = synthetic_asset.async_registration(bundle_graph, bundle)?;
  printer.write_module_header(&id.into())?;
  if should_optimize {
    printer.write_str("function(module,exports){")?;
  }
  if let Some(registration) = &registration {
    printer.write_str(&async_module_header(
      registration,
      runtime_name(should_optimize, "require", RUNTIME_REQUIRE),
    )?)?;
  }
  synthetic_asset.write_content(
    printer,
    should_optimize,
    bundle_graph,
    bundle,
    get_inline_bundle_content,
    project_root,
  )?;
  let deps = serde_json::to_string(&synthetic_asset.dependencies(bundle_graph))?;
  if let Some(registration) = &registration {
    if !registration.waits_first {
      printer.write_str(ASYNC_MODULE_WAIT)?;
    }
    printer.write_str(ASYNC_MODULE_FOOTER)?;
  }
  if should_optimize {
    printer.write_char('}')?;
  } else {
    printer.write_module_trailer(deps)?;
  }

  Ok(())
}

/// Writes modules of a module table, separated by commas, returning whether it wrote any.
fn write_modules(
  printer: &mut Printer,
  modules: Vec<RenderedModule>,
) -> Result<bool, DiagnosticList> {
  let mut first = true;
  for module in modules {
    if !first {
      printer.write_char(',')?;
    }
    first = false;
    module.write(printer)?;
  }
  Ok(!first)
}

fn write_runtime_globals(
  printer: &mut Printer,
  bundle_graph: &BundleGraph,
  bundle: &Bundle,
  setup_modules: &[Arc<GeneratedModule>],
  externals: &IndexSet<String>,
  sync_bundles: &IndexSet<u32>,
  has_file_urls: bool,
  project_root: &PathId,
  should_optimize: bool,
  options: &ParcelOptions,
) -> Result<(), DiagnosticList> {
  printer.write_var(
    runtime_name(
      should_optimize,
      "parcelRequireName",
      RUNTIME_PARCEL_REQUIRE_NAME,
    ),
    "'parcelRequire'",
    true,
  )?;
  printer.write_var(
    runtime_name(should_optimize, "externals", RUNTIME_EXTERNALS),
    "{",
    false,
  )?;
  for (index, external) in externals.iter().enumerate() {
    let name = serde_json::to_string(external)?;
    if bundle.target.output_format == OutputFormat::Esmodule {
      write!(printer, "{name}:__parcelExternal{index},")?;
    } else {
      // A getter, so it's only required once the code that needs it runs.
      write!(printer, "get {name}(){{return module.require({name})}},")?;
    }
  }
  for bundle_index in sync_bundles {
    write!(
      printer,
      "{:?}:{},",
      BundleShim::Sync.id(*bundle_index, bundle_graph),
      sync_bundle_binding(&bundle_graph.bundles[*bundle_index as usize]),
    )?;
  }
  printer.write_str("};")?;
  printer.newline()?;

  printer.write_var(
    runtime_name(should_optimize, "manifest", RUNTIME_MANIFEST),
    "{",
    false,
  )?;
  for (stable_key, name) in manifest_entries(bundle_graph, bundle) {
    write!(
      printer,
      "{}:{},",
      serde_json::to_string(&stable_key)?,
      serde_json::to_string(&name)?
    )?;
  }
  printer.write_str("};")?;
  printer.newline()?;

  // Whether this bundle includes the runtime, which reads the globals below.
  let has_runtime =
    !should_optimize || bundle.is_context_root() || rsc::hosts_client_runtime(bundle_graph, bundle);

  if has_runtime {
    // The path from this bundle's directory back to the dist root. Bundle ids passed to
    // parcelLoadJS are dist-root-relative, so the runtime resolves them against this prefix.
    let dist_dir_prefix = dist_dir_prefix(
      &bundle.target.dist_dir,
      &bundle.dist_path().parent().unwrap(),
    );
    printer.write_var(
      runtime_name(should_optimize, "distDir", RUNTIME_DIST_DIR),
      &serde_json::to_string(&dist_dir_prefix)?,
      true,
    )?;

    printer.write_var(
      runtime_name(should_optimize, "publicUrl", RUNTIME_PUBLIC_URL),
      &serde_json::to_string(&bundle.target.base_url())?,
      true,
    )?;
  }

  // What `new URL('./file.txt', import.meta.url)` resolves against on servers (see
  // `BundleShim::FileUrl`).
  if has_file_urls {
    let bundle_url = if bundle.target.output_format == OutputFormat::Esmodule {
      "import.meta.url"
    } else {
      "module.require('url').pathToFileURL(__filename).href"
    };
    printer.write_var(
      runtime_name(should_optimize, "bundleUrl", RUNTIME_BUNDLE_URL),
      bundle_url,
      true,
    )?;
  }

  if has_runtime {
    // The runtime reads `module` through this rather than by name, since Bun runs a file that
    // mentions a free `module` as CommonJS, even with `import` statements. Browser bundles that
    // servers render with are ES modules that CommonJS servers require too, though: Node runs those
    // that don't import anything as CommonJS, and the first bundle's runtime is the one that
    // requires built-in modules for all of them.
    let commonjs_module =
      if bundle.target.output_format == OutputFormat::Esmodule && !bundle.target.is_isomorphic() {
        "undefined"
      } else {
        "typeof module==='undefined'?undefined:module"
      };
    printer.write_var(
      runtime_name(should_optimize, "commonjsModule", RUNTIME_COMMONJS_MODULE),
      commonjs_module,
      true,
    )?;

    printer.write_var(
      runtime_name(should_optimize, "entries", RUNTIME_ENTRIES),
      "[",
      false,
    )?;
    for module in setup_modules {
      write!(printer, "{},", serde_json::to_string(&module.id)?)?;
    }
    // A classic script's entry runs after the module table rather than from it.
    let is_script = bundle.target.source_type == SourceType::Script;
    for entry in bundle.entry_assets.iter().filter(|_| !is_script) {
      write!(
        printer,
        "'{}',",
        entry_id(bundle_graph, *entry, project_root)
      )?;
    }

    printer.write_str("];")?;
    printer.newline()?;

    printer.write_var(
      runtime_name(should_optimize, "awaitedBundles", RUNTIME_AWAITED_BUNDLES),
      "[",
      false,
    )?;
    for index in awaited_bundles(bundle_graph, bundle) {
      let stable_key = bundle_graph.bundles[index].stable_key();
      write!(printer, "{},", serde_json::to_string(&stable_key)?)?;
    }
    printer.write_str("];")?;
    printer.newline()?;

    // The runtime runs its main entry on load, to expose its exports. Only bundles that execute on
    // load may do that: a bundle loaded by Parcel's loader runs once every bundle it depends on has
    // loaded, which the loader waits for, and it doesn't import them itself.
    let runtime_main_entry = runtime_name(should_optimize, "mainEntry", RUNTIME_MAIN_ENTRY);
    if let Some(main) = bundle
      .main_entry_asset
      .as_ref()
      .filter(|_| !bundle.entry_assets.is_empty() && !is_script)
    {
      printer.write_var(
        runtime_main_entry,
        &format!("'{}'", entry_id(bundle_graph, *main, project_root)),
        true,
      )?;
    } else {
      printer.write_var(runtime_main_entry, "null", true)?;
    }
  }

  if !should_optimize {
    printer.write_var(
      "HMR_ENABLED",
      if options.hmr.is_some() {
        "true"
      } else {
        "false"
      },
      true,
    )?;
    // Hot updates are evaluated outside of the bundle, so the runtime exposes its `import.meta` to
    // them, as `module.bundle.importMeta` (see the transformer's `UrlBase`).
    if options.hmr.is_some() && bundle.target.output_format == OutputFormat::Esmodule {
      printer.write_var(IMPORT_META, "import.meta", true)?;
    }
    if let Some(hmr) = &options.hmr {
      // A wildcard address such as 0.0.0.0 is where the server listens, not an address clients can
      // connect to (Safari refuses to), so the runtime uses the page's host instead.
      let is_wildcard = hmr
        .host
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_unspecified());
      let host = if is_wildcard {
        "null".into()
      } else {
        serde_json::to_string(&hmr.host)?
      };
      printer.write_var("HMR_HOST", &host, true)?;
      printer.write_var("HMR_PORT", &serde_json::to_string(&hmr.port)?, true)?;
    } else {
      printer.write_var("HMR_HOST", "null", true)?;
      printer.write_var("HMR_PORT", "null", true)?;
    }
  }

  Ok(())
}

/// Writes ES module exports from bundles with a main entry asset, e.g. a server's `export default {fetch}`.
/// They're a snapshot: assignments to a `let` export after it runs aren't seen.
fn write_entry_exports(
  printer: &mut Printer,
  bundle_graph: &BundleGraph,
  bundle: &Bundle,
  should_optimize: bool,
  options: &ParcelOptions,
) -> Result<(), DiagnosticList> {
  let Some(main) = bundle.main_entry_asset else {
    return Ok(());
  };
  let exported = if bundle.target.environment.is_browser() {
    !bundle_graph.is_page_hosted(bundle)
  } else {
    bundle.target.exports_entry() && bundle.flags.contains(BundleFlags::ENTRY)
  };
  if !exported
    || bundle.target.flags.contains(EnvironmentFlags::IS_LIBRARY)
    || bundle.entry_assets.is_empty()
  {
    return Ok(());
  }
  let names = bundle_graph
    .asset_graph
    .get_exports(main, bundle.target.environment);
  if names.is_empty() {
    return Ok(());
  }
  let require = runtime_name(should_optimize, "parcelRequire", RUNTIME_REQUIRE);
  // An async entry's id is a shim exposing a promise for its exports.
  let wait = if bundle_graph.is_async_asset(main) {
    "await "
  } else {
    ""
  };
  printer.newline()?;
  write!(
    printer,
    ";var $parcel$entry={wait}{require}('{}');",
    entry_id(bundle_graph, main, &options.project_root)
  )?;
  let mut specifiers = Vec::new();
  for (i, (name, _)) in names.iter().enumerate() {
    write!(
      printer,
      "var $parcel$export{i}=$parcel$entry[{}];",
      serde_json::to_string(name.as_str())?
    )?;
    specifiers.push(format!(
      "$parcel$export{i} as {}",
      export_name(name.as_str())?
    ));
  }
  write!(printer, "export{{{}}};", specifiers.join(","))?;
  Ok(())
}

/// `name` as the exported name in an `export {local as name}` specifier: an identifier, or a string.
fn export_name(name: &str) -> Result<String, DiagnosticList> {
  let is_identifier = name
    .chars()
    .enumerate()
    .all(|(i, c)| c == '_' || c == '$' || c.is_alphabetic() || (i > 0 && c.is_alphanumeric()));
  Ok(if is_identifier && !name.is_empty() {
    name.to_owned()
  } else {
    serde_json::to_string(name)?
  })
}

/// Starts the content of a synthetic module that the runtime's async module evaluator runs, like an
/// asset module wrapped by `wrap_async_module`. Its link code runs first, then the evaluator enters
/// its imports, then its content runs, before `ASYNC_MODULE_WAIT` waits for them, or after if it
/// `waits_first`. `ASYNC_MODULE_FOOTER` ends it.
fn async_module_header(
  registration: &AsyncRegistration,
  require: &str,
) -> Result<String, DiagnosticList> {
  Ok(format!(
    "{require}(\"_tla\").enter(module,{},0,async function($parcel$tla){{try{{{}var $parcel$wait=$parcel$tla();{}\n",
    serde_json::to_string(&registration.imports)?,
    registration.link,
    if registration.waits_first {
      ASYNC_MODULE_WAIT
    } else {
      ""
    },
  ))
}

const ASYNC_MODULE_WAIT: &str = "\n;if($parcel$wait)(await $parcel$wait)();";

const ASYNC_MODULE_FOOTER: &str =
  "\n;$parcel$tla.d()}catch($parcel$error){$parcel$tla.c($parcel$error)}});";

/// The id the runtime requires to run an entry. For an async entry, that's a shim evaluating it,
/// which exposes a promise for its exports.
fn entry_id(bundle_graph: &BundleGraph, entry: AssetIndex, project_root: &PathId) -> String {
  if bundle_graph.is_async_asset(entry) {
    SyntheticAsset::AsyncEntry(entry).id(bundle_graph, project_root)
  } else {
    bundle_graph.asset_id(entry).into()
  }
}

fn dist_dir_prefix(dist_dir: &PathId, bundle_dir: &PathId) -> String {
  let mut prefix = SourceUrl::from_directory_path(dist_dir)
    .relative(&SourceUrl::from_directory_path(bundle_dir))
    .unwrap();
  if !prefix.starts_with('.') {
    prefix.insert_str(0, "./");
  }
  if !prefix.ends_with('/') {
    prefix.push('/');
  }
  prefix
}

#[cfg(test)]
mod tests {
  use super::*;
  #[test]
  fn dist_dir_prefix_is_directory_relative_and_ends_in_slash() {
    let dist_dir = PathId::new(&std::env::current_dir().unwrap().join("dist"));

    assert_eq!(dist_dir_prefix(&dist_dir, &dist_dir), "./");
    assert_eq!(dist_dir_prefix(&dist_dir, &dist_dir.child("client")), "../");
    assert_eq!(
      dist_dir_prefix(
        &dist_dir,
        &dist_dir.child("client").child("routes").child("nested")
      ),
      "../../../"
    );
  }
}
