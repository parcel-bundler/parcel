//! React Server Components support. Dependencies that cross an RSC boundary, or a bundle group
//! boundary within a React environment, are linked to generated modules before packaging, and
//! server entry bundles get a setup module that runs before their entries ([`RscLinker`]).

use std::fmt::Write;

use fixedbitset::FixedBitSet;
use indexmap::IndexMap;
use parcel_core::*;

use super::dependencies::is_async_bundle_dependency;
use crate::JsContent;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RscServerAction {
  asset_index: AssetIndex,
  bundles: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum RscResourceKind {
  Stylesheet,
  ModulePreload,
  ScriptPreload,
}

/// What a bundle group boundary attaches to the React tree (see `link_resources`). Bundles are
/// referred to by index, since their final names aren't known until packaging.
struct RscResourcePlan {
  resources: Vec<(RscResourceKind, usize)>,
  load_bundles: Vec<usize>,
  client_css: Vec<usize>,
  client_entry: Option<AssetIndex>,
  bootstrap_modules: Vec<usize>,
}

/// Whether a dependency may cross an RSC boundary: one from a React environment that resolves to a
/// module, rather than to a URL string or embedded content.
fn is_rsc_boundary_candidate(
  importer: &Asset,
  dependency: &Dependency,
  bundle_index: Option<u32>,
  bundle_graph: &BundleGraph,
) -> bool {
  !importer.target.flags.contains(EnvironmentFlags::IS_LIBRARY)
    && matches!(
      importer.target.environment,
      Environment::ReactServer | Environment::ReactClient
    )
    && dependency.specifier_type != SpecifierType::Url
    && dependency.bundle_behavior != BundleBehavior::Inline
    && !bundle_index.is_some_and(|bundle_index| {
      bundle_graph.bundles[bundle_index as usize].bundle_behavior == BundleBehavior::Inline
    })
}

fn resource_plan(
  importer: &Asset,
  bundle_index: u32,
  bundle_graph: &BundleGraph,
) -> RscResourcePlan {
  let mut plan = RscResourcePlan {
    resources: Vec::new(),
    load_bundles: Vec::new(),
    client_css: Vec::new(),
    client_entry: None,
    bootstrap_modules: Vec::new(),
  };

  for bundle_index in bundle_graph.referenced_bundles(bundle_index as usize) {
    let bundle = &bundle_graph.bundles[bundle_index];
    if bundle.bundle_behavior == BundleBehavior::Inline {
      continue;
    }

    if bundle.ty == AssetType::Css {
      plan
        .resources
        .push((RscResourceKind::Stylesheet, bundle_index));
      if importer.target.environment == Environment::ReactClient {
        plan.client_css.push(bundle_index);
      }
    } else if bundle.ty == AssetType::Js {
      if bundle.target.environment == importer.target.environment {
        plan.load_bundles.push(bundle_index);
      }
      if bundle.target.environment == Environment::ReactClient {
        plan.bootstrap_modules.push(bundle_index);
        if importer.target.environment == Environment::ReactClient {
          // Preload scripts for dynamic imports during SSR.
          // Can't use <script> because there might not be a prelude available yet.
          plan.resources.push((
            if bundle.target.output_format == OutputFormat::Esmodule {
              RscResourceKind::ModulePreload
            } else {
              RscResourceKind::ScriptPreload
            },
            bundle_index,
          ));
        }

        // Find the client entry in this bundle group if any.
        if importer.target.environment == Environment::ReactServer && plan.client_entry.is_none() {
          plan.client_entry = client_entry(bundle_graph, bundle);
        }
      }
    }
  }

  plan
}

/// The RSC client entry (a `"use client-entry"` module) in `bundle`, if any.
fn client_entry(bundle_graph: &BundleGraph, bundle: &Bundle) -> Option<AssetIndex> {
  bundle.assets.iter().find_map(|asset_index| {
    let asset = &bundle_graph.asset_graph.asset(*asset_index);
    asset
      .content
      .downcast_ref::<JsContent>()
      .is_some_and(|content| {
        content
          .directives
          .iter()
          .any(|directive| directive == "use client-entry")
      })
      .then_some(*asset_index)
  })
}

/// Whether `bundle` holds a page's RSC client entry. The page's bootstrap script loads the client
/// bundles and runs the entry itself (see `link_resources`), so none of them is a context root,
/// and this one brings the runtime for them instead.
pub(super) fn hosts_client_runtime(bundle_graph: &BundleGraph, bundle: &Bundle) -> bool {
  bundle.ty == AssetType::Js
    && bundle.target.environment == Environment::ReactClient
    && client_entry(bundle_graph, bundle).is_some()
}

/// Resolves the RSC runtime module injected by the transformer for this asset.
fn runtime_asset(
  importer_index: AssetIndex,
  importer: &Asset,
  bundle_graph: &BundleGraph,
) -> Result<AssetIndex, DiagnosticList> {
  let resolution = importer
    .content
    .downcast_ref::<JsContent>()
    .and_then(|content| content.rsc_runtime_dep)
    .map(|dependency_index| {
      bundle_graph.dependency_resolution(importer_index, dependency_index as usize)
    })
    .unwrap_or(BundleGraphDependencyResolution::None);

  match resolution {
    BundleGraphDependencyResolution::Asset(asset_index) => Ok(asset_index),
    BundleGraphDependencyResolution::Bundle { asset_index, .. } => Ok(asset_index),
    _ => Err(Diagnostic::from_message("Could not resolve RSC runtime asset".into()).into()),
  }
}

/// The bundles a client reference loads: the client JS bundles holding the client component and
/// everything it synchronously imports, and the CSS bundles of the stylesheets they import. React
/// requires the component as soon as these load, wherever the reference is rendered, e.g. after a
/// client side navigation from a page that loaded none of them. The bundle graph doesn't record
/// them: a client component imported by server code isn't a bundle root, so its bundles are only
/// referenced by the server bundle groups that render it, and not by each other.
fn client_reference_bundles(
  bundle_graph: &BundleGraph,
  client_component: AssetIndex,
) -> Result<Vec<usize>, DiagnosticList> {
  let asset_graph = &bundle_graph.asset_graph;
  let environment = asset_graph.asset(client_component).target.environment;
  let mut modules = FixedBitSet::with_capacity(asset_graph.assets.len());
  let mut stack = vec![client_component];
  let mut bundles = Vec::new();
  while let Some(asset_index) = stack.pop() {
    if modules.put(asset_index.index()) {
      continue;
    }

    let Some(bundle_index) = bundle_graph.first_bundle_containing(asset_index) else {
      return Err(DiagnosticList::from(Diagnostic::from_message(
        "React client reference asset was not included in a bundle".into(),
      )));
    };
    let bundle = &bundle_graph.bundles[bundle_index];
    if bundle.bundle_behavior != BundleBehavior::Inline
      && (bundle.ty == AssetType::Css
        || (bundle.ty == AssetType::Js && bundle.target.environment == Environment::ReactClient))
      && !bundles.contains(&bundle_index)
    {
      bundles.push(bundle_index);
    }

    let asset = asset_graph.asset(asset_index);
    for (dep_index, resolved) in asset_graph.resolved_dependencies_with_indices(asset) {
      let dep = &asset.dependencies[dep_index];
      let resolved_asset = asset_graph.asset(resolved);
      if dep.priority == Priority::Sync
        && dep.bundle_behavior == BundleBehavior::None
        && resolved_asset.bundle_behavior == BundleBehavior::None
        && resolved_asset.target.environment == environment
      {
        stack.push(resolved);
      }
    }
  }
  Ok(bundles)
}

/// The client JS `bundles`, and the bundles they may load in turn.
fn import_map_dependencies(
  bundle_graph: &BundleGraph,
  bundles: impl IntoIterator<Item = usize>,
) -> Vec<usize> {
  let mut dependencies = Vec::new();
  for index in bundles {
    let bundle = &bundle_graph.bundles[index];
    if bundle.ty == AssetType::Js
      && bundle.target.environment == Environment::ReactClient
      && bundle.bundle_behavior != BundleBehavior::Inline
    {
      dependencies.push(index);
      dependencies.extend(bundle_graph.context_closure(bundle));
    }
  }
  dependencies
}

/// The client JS bundles `bundle_index` references, and the bundles they may load in turn.
pub(super) fn client_bundle_import_map_dependencies(
  bundle_graph: &BundleGraph,
  bundle_index: u32,
) -> Vec<usize> {
  import_map_dependencies(
    bundle_graph,
    bundle_graph.referenced_bundles(bundle_index as usize),
  )
}

fn server_actions(bundle_graph: &BundleGraph) -> Result<Vec<RscServerAction>, DiagnosticList> {
  let mut actions: IndexMap<&str, RscServerAction> = IndexMap::new();
  for (asset_index, asset) in bundle_graph.asset_graph.assets.iter().enumerate() {
    let asset_index = AssetIndex(asset_index as u32);
    let is_server_action = asset
      .content
      .downcast_ref::<JsContent>()
      .is_some_and(|content| {
        content
          .directives
          .iter()
          .any(|directive| directive == "use server")
      });
    if !is_server_action {
      continue;
    }
    // React requires server actions synchronously once their bundles load.
    if bundle_graph.is_async_asset(asset_index) {
      return Err(async_boundary_diagnostic(
        "'use server' modules",
        asset,
        None,
      ));
    }

    let Some(bundle_index) = bundle_graph.first_bundle_containing(asset_index) else {
      continue;
    };
    let names = bundle_graph
      .referenced_bundles(bundle_index)
      .filter_map(|bundle_index| {
        let bundle = &bundle_graph.bundles[bundle_index];
        (bundle.ty == AssetType::Js && bundle.target.environment == Environment::ReactServer)
          .then(|| bundle.stable_key())
      })
      .collect::<Vec<_>>();
    let id = bundle_graph.asset_id(asset_index);
    if let Some(action) = actions.get_mut(id) {
      for name in names {
        if !action.bundles.contains(&name) {
          action.bundles.push(name);
        }
      }
    } else {
      actions.insert(
        id,
        RscServerAction {
          asset_index: asset_index,
          bundles: names,
        },
      );
    }
  }
  Ok(actions.into_values().collect())
}

fn async_boundary_diagnostic(
  kind: &str,
  asset: &Asset,
  loc: Option<&SourceLocation>,
) -> DiagnosticList {
  let code_frame = match loc {
    Some(loc) => CodeFrame {
      url: Some(loc.url.clone()),
      code: None,
      language: None,
      code_highlights: vec![CodeHighlight {
        message: None,
        start: loc.start.clone(),
        end: loc.end.clone(),
      }],
    },
    None => CodeFrame {
      url: Some(asset.loc.url.clone()),
      code: None,
      language: Some(asset.ty.clone()),
      code_highlights: vec![],
    },
  };
  DiagnosticList(vec![Diagnostic {
    origin: Some("@parcel/packager-js".into()),
    message: format!(
      "Top-level await is not supported in {kind} or the modules they import, because React loads them synchronously."
    ),
    code_frames: vec![code_frame],
    hints: vec![],
    severity: DiagnosticSeverity::Error,
    documentation_url: None,
  }])
}

/// Links the dependencies that cross an RSC boundary to a generated module (see `Linker`):
///
/// - Client components imported from the server resolve to client references, which tell React the
///   bundles that load each export.
/// - "use server" modules imported from the client resolve to a proxy that calls the server for
///   each export the importer uses. From the server, they resolve to a wrapper that registers the
///   original module's functions as server references, so they can be passed to client components
///   as props.
/// - Client entries imported from the server resolve to an empty module, so they don't run there.
/// - Other dependencies on another bundle group resolve to a proxy that attaches the group's
///   resources (e.g. CSS) to the React tree, so they're loaded during SSR too (see
///   `link_resources`).
///
/// Server entry bundles also start with a setup module (see `link_server_entry`).
pub struct RscLinker;

impl Linker for RscLinker {
  fn link(
    &self,
    dependency: &LinkDependency,
    bundle_graph: &BundleGraph,
    options: &ParcelOptions,
  ) -> Result<Option<LinkedModule>, DiagnosticList> {
    let LinkDependency {
      importer,
      dependency: dep,
      target,
      bundle_index,
      ..
    } = *dependency;
    if !is_rsc_boundary_candidate(importer, dep, bundle_index, bundle_graph) {
      return Ok(None);
    }

    let directives = target
      .content
      .downcast_ref::<JsContent>()
      .map(|content| content.directives.as_slice())
      .unwrap_or_default();
    let has_directive = |name: &str| directives.iter().any(|directive| directive == name);
    let is_server = importer.target.environment == Environment::ReactServer;
    // Client entries don't run on the server.
    if is_server && has_directive("use client-entry") {
      return Ok(Some(LinkedModule {
        id: format!(
          "rsc_e_{}_{}",
          bundle_graph.asset_id(dependency.importer_index),
          dependency.dependency_index
        ),
        ..Default::default()
      }));
    }
    if is_server
      && target.target.environment == Environment::ReactClient
      && has_directive("use client")
    {
      return link_client_reference(dependency, bundle_graph, options).map(Some);
    }
    if has_directive("use server") {
      return link_server_reference(dependency, bundle_graph).map(Some);
    }
    if let Some(bundle_index) = bundle_index {
      return link_resources(dependency, bundle_index, bundle_graph);
    }
    Ok(None)
  }

  fn link_entry(
    &self,
    bundle_index: usize,
    bundle_graph: &BundleGraph,
    _options: &ParcelOptions,
  ) -> Result<Option<LinkedModule>, DiagnosticList> {
    let bundle = &bundle_graph.bundles[bundle_index];
    if bundle.flags.contains(BundleFlags::ENTRY)
      && bundle.target.environment == Environment::ReactServer
      && let Some(entry) = bundle.main_entry_asset
    {
      link_server_entry(entry, bundle_graph).map(Some)
    } else {
      Ok(None)
    }
  }
}

/// The setup module of a React server entry bundle. It runs before the bundle's entries, and so
/// before React's server modules first evaluate in most apps, which is when they check for
/// `AsyncLocalStorage`. It also registers every server action, so `loadServerAction` finds them
/// wherever the app calls it from.
fn link_server_entry(
  entry: AssetIndex,
  bundle_graph: &BundleGraph,
) -> Result<LinkedModule, DiagnosticList> {
  let actions = server_actions(bundle_graph)?;
  let mut code = LinkedCode::default();
  // React needs AsyncLocalStorage defined as a global for the edge environment.
  // Without this, preinit scripts won't be inserted during SSR.
  code.push_str("$rsc.ensureAsyncLocalStorage();\n");
  // Register server actions, with the stable keys of the bundles that load them.
  if !actions.is_empty() {
    code.push_str("$rsc.registerServerActions({");
    for action in &actions {
      code.push(LinkCode::AssetId(action.asset_index));
      write!(code, ":{},", serde_json::to_string(&action.bundles)?)?;
    }
    code.push_str("});\n");
  }
  Ok(LinkedModule {
    id: format!("rsc_entry_{}", bundle_graph.asset_id(entry)),
    imports: vec![LinkImport {
      local: "$rsc".into(),
      asset: runtime_asset(entry, bundle_graph.asset_graph.asset(entry), bundle_graph)?,
    }],
    code,
    ..Default::default()
  })
}

/// A client reference for each export of a client component imported from the server.
fn link_client_reference(
  dependency: &LinkDependency,
  bundle_graph: &BundleGraph,
  options: &ParcelOptions,
) -> Result<LinkedModule, DiagnosticList> {
  let LinkDependency {
    importer_index,
    importer,
    dependency_index,
    dependency: dep,
    target_index,
    target,
    ..
  } = *dependency;
  // React requires client components synchronously once their bundles load.
  if bundle_graph.is_async_asset(target_index) {
    return Err(async_boundary_diagnostic(
      "client components",
      target,
      dep.loc.as_ref(),
    ));
  }
  let bundles = client_reference_bundles(bundle_graph, target_index)?;
  let is_async = dep.priority == Priority::Lazy;
  let js_bundles: Vec<usize> = bundles
    .iter()
    .copied()
    .filter(|&bundle_index| bundle_graph.bundles[bundle_index].ty == AssetType::Js)
    .collect();

  // The bundles that load the component, and the final names of content hashed client bundles by
  // stable key: those it loads, and everything they may load in turn (e.g. lazy components), which
  // no client page or root maps. React also emits the bundles' final names as script and preload
  // URLs while server rendering, without applying the import map, so they can't be stable keys.
  // Server bundles aren't content hashed, so naming them doesn't cascade.
  let mut bundles_arg = LinkedCode::default();
  bundles_arg.push_str("[");
  for (i, &bundle_index) in js_bundles.iter().enumerate() {
    if i > 0 {
      bundles_arg.push_str(",");
    }
    bundles_arg.push(LinkCode::BundleName(bundle_index));
  }
  bundles_arg.push_str("]");
  let mut import_map = import_map_dependencies(bundle_graph, js_bundles.iter().copied());
  // Large apps can load thousands of bundles from each component, none of them hashed in
  // development.
  import_map.retain(|&index| bundle_graph.bundles[index].is_content_hashed(options));
  import_map.sort_unstable();
  import_map.dedup();
  bundles_arg.push(LinkCode::ImportMap {
    bundles: import_map.into(),
    omit_empty_after: Some(",".into()),
  });

  let mut code = LinkedCode::default();
  // If this is an async boundary, inject CSS. JS for client components is injected by
  // prepareDestinationForModule in React.
  let css_bundles: Vec<usize> = if is_async {
    bundles
      .iter()
      .copied()
      .filter(|&bundle_index| bundle_graph.bundles[bundle_index].ty == AssetType::Css)
      .collect()
  } else {
    Vec::new()
  };
  if !css_bundles.is_empty() {
    code.push_str("let $resources=[");
    for bundle_index in &css_bundles {
      code.push_str("$rsc.stylesheetResource(");
      code.push(LinkCode::BundleUrl(*bundle_index));
      code.push_str("),");
    }
    code.push_str("];\n");
  }
  let exports = bundle_graph
    .asset_graph
    .get_exports(target_index, importer.target.environment);
  let exports: Vec<_> = resolved_exports(&exports).collect();
  // Modules can have hundreds of exports, e.g. icons, and be loaded by many bundles, so the
  // arguments naming them are only written once.
  let shares_bundles = exports.len() > 1;
  if shares_bundles {
    code.push_str("let $bundles=[");
    code.extend(&bundles_arg);
    code.push_str("];\n");
  }
  for (export_as, referenced_asset, export_name) in exports {
    write!(
      code,
      "exports[{}]=",
      serde_json::to_string(export_as.as_str())?
    )?;
    if !css_bundles.is_empty() {
      code.push_str("$rsc.wrapClientReferenceWithResources(");
    }
    write!(
      code,
      "$rsc.createClientReference({},{},",
      serde_json::to_string(&bundle_graph.asset_id(referenced_asset))?,
      serde_json::to_string(export_name.as_str())?,
    )?;
    if shares_bundles {
      code.push_str("...$bundles");
    } else {
      code.extend(&bundles_arg);
    }
    code.push_str(")");
    if !css_bundles.is_empty() {
      code.push_str(",$resources)");
    }
    code.push_str(";\n");
  }
  code.push_str("exports.__esModule=true;\n");
  if is_async {
    code.push_str("module.exports=Promise.resolve(exports);\n");
  }

  Ok(LinkedModule {
    id: format!(
      "rsc_c_{}_{}",
      bundle_graph.asset_id(importer_index),
      dependency_index
    ),
    imports: vec![LinkImport {
      local: "$rsc".into(),
      asset: runtime_asset(importer_index, importer, bundle_graph)?,
    }],
    code,
    ..Default::default()
  })
}

/// A proxy for, or wrapper around, a "use server" module.
fn link_server_reference(
  dependency: &LinkDependency,
  bundle_graph: &BundleGraph,
) -> Result<LinkedModule, DiagnosticList> {
  let LinkDependency {
    importer_index,
    importer,
    dependency_index,
    dependency: dep,
    target_index,
    ..
  } = *dependency;
  let is_server = importer.target.environment == Environment::ReactServer;
  let mut imports = vec![LinkImport {
    local: "$rsc".into(),
    asset: runtime_asset(importer_index, importer, bundle_graph)?,
  }];
  let mut code = LinkedCode::default();
  if is_server {
    // Mark each export as a server reference that can be passed to a client component as a prop.
    imports.push(LinkImport {
      local: "$original".into(),
      asset: target_index,
    });
    let original_id = serde_json::to_string(&bundle_graph.asset_id(target_index))?;
    code.push_str("for(let key in $original){\n");
    code.push_str("Object.defineProperty(exports,key,{enumerable:true,get:()=>{\n");
    code.push_str("let value=$original[key];\n");
    write!(
      code,
      "if(typeof value==='function'&&!value.$$typeof){{$rsc.registerServerReference(value,{},key);}}\n",
      original_id,
    )?;
    code.push_str("return value;}});\n}\n");
  } else {
    // A client proxy that calls the server, for each export that was actually imported.
    let mut exports = bundle_graph
      .asset_graph
      .get_exports(target_index, importer.target.environment);
    exports.retain(|(_, resolution)| resolution.is_used(&bundle_graph.asset_graph));
    for (export_as, referenced_asset, export_name) in resolved_exports(&exports) {
      write!(
        code,
        "exports[{}]=$rsc.createServerReference({},{});\n",
        serde_json::to_string(export_as.as_str())?,
        serde_json::to_string(&bundle_graph.asset_id(referenced_asset))?,
        serde_json::to_string(export_name.as_str())?,
      )?;
    }
  }
  code.push_str("exports.__esModule=true;\n");
  if dep.priority == Priority::Lazy {
    code.push_str("module.exports=Promise.resolve(exports);\n");
  }

  Ok(LinkedModule {
    id: format!(
      "rsc_s{}_{}_{}",
      if is_server { "s" } else { "c" },
      bundle_graph.asset_id(importer_index),
      dependency_index
    ),
    imports,
    code,
    ..Default::default()
  })
}

/// A proxy for a dependency on another bundle group that attaches the group's resources to all of
/// the original module's exports. The JSX runtime renders them, e.g. CSS, at bundle group
/// boundaries. The JS runtime normally loads them, but they also need to be attached to the React
/// tree so they get loaded during SSR as well. A sync boundary from the server, i.e. a page, also
/// gets a bootstrap script that loads its client entry, which is injected into the initial HTML.
fn link_resources(
  dependency: &LinkDependency,
  bundle_index: u32,
  bundle_graph: &BundleGraph,
) -> Result<Option<LinkedModule>, DiagnosticList> {
  let LinkDependency {
    importer_index,
    importer,
    dependency_index,
    dependency: dep,
    target_index: original,
    target: original_asset,
    ..
  } = *dependency;
  let target_bundle = &bundle_graph.bundles[bundle_index as usize];
  let plan = resource_plan(importer, bundle_index, bundle_graph);
  let is_async = dep.priority == Priority::Lazy;
  if !is_async_bundle_dependency(dep, target_bundle)
    && plan.resources.is_empty()
    && (is_async || plan.client_entry.is_none())
  {
    return Ok(None);
  }

  let is_async_original = bundle_graph.is_async_asset(original);
  let is_esm = original_asset.flags.contains(AssetFlags::IS_ESM);
  let mut module = LinkedModule {
    id: format!(
      "rsc_r_{}_{}",
      bundle_graph.asset_id(importer_index),
      dependency_index
    ),
    imports: vec![LinkImport {
      local: "$rsc".into(),
      asset: runtime_asset(importer_index, importer, bundle_graph)?,
    }],
    ..Default::default()
  };
  let code = &mut module.code;

  code.push_str("let $resources=[");
  for &(kind, bundle) in &plan.resources {
    let helper = match kind {
      RscResourceKind::Stylesheet => "stylesheetResource",
      RscResourceKind::ModulePreload => "modulePreloadResource",
      RscResourceKind::ScriptPreload => "scriptPreloadResource",
    };
    write!(code, "$rsc.{}(", helper)?;
    code.push(LinkCode::BundleUrl(bundle));
    code.push_str("),");
  }
  code.push_str("];\n");

  // A bootstrap script that loads the client entry, which will be injected into the initial HTML.
  // Only applies to sync bundle group boundaries, i.e. the page.
  let has_bootstrap_script = if let Some(client_entry) = plan.client_entry {
    let mut script = LinkedCode::default();
    script.push_str("Promise.all([");
    for (i, &bundle) in plan.bootstrap_modules.iter().enumerate() {
      if i > 0 {
        script.push_str(",");
      }
      script.push_str("import(");
      script.push(LinkCode::BundleUrl(bundle));
      script.push_str(")");
    }
    write!(
      script,
      "]).then(()=>parcelRequire({}))",
      serde_json::to_string(&bundle_graph.asset_id(client_entry))?
    )?;
    code.push_str("let $bootstrapScript=");
    code.push(LinkCode::Quoted(script));
    code.push_str(";\n");
    true
  } else {
    false
  };

  if is_async {
    // Load the bundle group, then attach the resources to the original's exports.
    for &bundle in &plan.client_css {
      // Start preloading CSS via React.
      code.push_str("$rsc.preinit(");
      code.push(LinkCode::BundleUrl(bundle));
      code.push_str(",{as:'style',precedence:'default'});\n");
    }
    code.push_str("let $promise=Promise.all([");
    for (i, &bundle) in plan.load_bundles.iter().enumerate() {
      if i > 0 {
        code.push_str(",");
      }
      let load_bundle = &bundle_graph.bundles[bundle];
      if load_bundle.target.output_format == OutputFormat::Commonjs {
        // The path is relative to this bundle, so require it with its own Node require.
        code.push_str("Promise.resolve(module.bundle.nodeRequire(");
        code.push(LinkCode::BundleName(bundle));
        code.push_str("))");
      } else {
        // Loaded by stable key, which the runtime resolves to the final name.
        write!(
          code,
          "module.bundle.loadJS({})",
          serde_json::to_string(&load_bundle.stable_key())?
        )?;
      }
    }
    code.push_str("])");
    // If the promise is not being loaded by React.lazy, wait for CSS to load. Otherwise, React will
    // suspend on the rendered <link> element in the resources. This allows React to start rendering
    // earlier if the CSS takes longer to load.
    if !plan.client_css.is_empty() && !dep.flags.contains(DependencyFlags::REACT_LAZY) {
      code.push_str(".then(()=>Promise.all([");
      for (i, &bundle) in plan.client_css.iter().enumerate() {
        if i > 0 {
          code.push_str(",");
        }
        code.push_str("$rsc.waitForCSS(");
        code.push(LinkCode::BundleUrl(bundle));
        code.push_str(")");
      }
      code.push_str("]))");
    }
    if is_async_original {
      code.push_str(".then(()=>");
      code.push(LinkCode::EvaluateAsync(original));
      code.push_str(").then($original=>{return ");
    } else {
      code.push_str(".then(()=>{let $original=");
      code.push(LinkCode::Require(original));
      code.push_str(";return ");
    }
    write!(
      code,
      "$rsc.createResourcesProxy($original,{},$resources",
      is_esm
    )?;
    if has_bootstrap_script {
      code.push_str(",$bootstrapScript");
    }
    code.push_str(");});\nmodule.exports=$promise;\n");
  } else {
    code.push_str("let $original=");
    if target_bundle.target.output_format == OutputFormat::Commonjs && !is_async_original {
      // A CommonJS target bundle is required by its path relative to this bundle, with this
      // bundle's own Node require, which loads it.
      code.push_str("module.bundle.nodeRequire(");
      code.push(LinkCode::BundleName(bundle_index as usize));
      code.push_str(")");
    } else {
      // The target bundle is loaded before this one runs, or by `async_link` if the original is
      // async, and the original then entered.
      code.push(LinkCode::Require(original));
    }
    write!(
      code,
      ";\nmodule.exports=$rsc.createResourcesProxy($original,{},$resources",
      is_esm
    )?;
    if has_bootstrap_script {
      code.push_str(",$bootstrapScript");
    }
    code.push_str(");\n");

    if target_bundle.target.output_format == OutputFormat::Commonjs {
      if is_async_original {
        // Loading a CommonJS bundle registers the original. The evaluator defers the bundle's own
        // evaluation of its entry, and enters the original from here instead.
        module.async_link.push_str("module.bundle.nodeRequire(");
        module
          .async_link
          .push(LinkCode::BundleName(bundle_index as usize));
        module.async_link.push_str(").catch(()=>{});");
      }
    } else {
      module.requires_bundles.push(bundle_index as usize);
    }
  }

  Ok(Some(module))
}

fn resolved_exports(
  exports: &[(SymbolName, SymbolResolution)],
) -> impl Iterator<Item = (&SymbolName, AssetIndex, SymbolName)> {
  exports.iter().filter_map(|(export_as, resolution)| {
    Some((
      export_as,
      resolution.asset_index()?,
      resolution.name()?.clone(),
    ))
  })
}
