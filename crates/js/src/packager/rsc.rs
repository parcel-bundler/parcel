//! React Server Components support. This hooks into the packager at two points:
//! dependency resolution, where imports crossing the server/client boundary are
//! replaced with generated reference modules ([`resolve_dependency`]), and entry
//! emission, where server entry bundles get a setup module ([`server_entry`]).

use fixedbitset::FixedBitSet;
use indexmap::IndexMap;
use parcel_core::*;
use rustc_hash::FxHashMap;
use std::sync::OnceLock;

use super::{
  RUNTIME_REQUIRE,
  dependencies::{is_async_bundle_dependency, js_closure},
  runtime_name,
  synthetic::{AsyncRegistration, evaluate_async_expression, js_bundle_load_expression},
};
use crate::JsContent;

/// A packager-generated module implementing an RSC boundary or entry.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RscModule {
  /// Resolves a "use client-entry" import to an empty module so the client
  /// entry does not run on the server.
  Empty {
    importer: AssetIndex,
    dependency: u32,
  },
  /// Replaces a server dependency on a client component with a client
  /// reference for each export.
  ClientReference {
    importer: AssetIndex,
    dependency: u32,
    runtime: AssetIndex,
    exports: Vec<(SymbolName, SymbolResolution)>,
    bundles: Vec<String>,
    /// Final names of content hashed `bundles`, by stable key. The client adds them to its runtime's
    /// import map before loading the bundles.
    import_map: Vec<(String, String)>,
    /// Indices of `bundles` and the bundles of `css_resources` (see `client_reference_bundles`).
    bundle_indices: Vec<usize>,
    css_resources: Vec<String>,
    is_async: bool,
  },
  /// Replaces a "use server" import with a client proxy module that will call
  /// the server (on the client), or wraps the original module to register its
  /// functions as server references (on the server).
  ServerReference {
    importer: AssetIndex,
    dependency: u32,
    runtime: AssetIndex,
    original: AssetIndex,
    exports: Vec<(SymbolName, SymbolResolution)>,
    is_client: bool,
    is_async: bool,
  },
  /// Handles bundle group boundaries to automatically inject resources like CSS.
  /// This is normally handled by the JS runtime, but the resources also need to be
  /// attached to the React tree so they get loaded during SSR as well.
  Resources {
    importer: AssetIndex,
    dependency: u32,
    runtime: AssetIndex,
    bundle: u32,
    plan: RscResourcePlan,
    is_async: bool,
  },
  /// Server entry setup: initializes AsyncLocalStorage and registers server actions.
  ServerEntry {
    entry: AssetIndex,
    runtime: AssetIndex,
    actions: Vec<RscServerAction>,
  },
}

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

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct RscResource {
  kind: RscResourceKind,
  url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RscResourcePlan {
  original_asset: AssetIndex,
  resources: Vec<RscResource>,
  load_bundles: Vec<u32>,
  client_css: Vec<String>,
  client_entry: Option<AssetIndex>,
  bootstrap_modules: Vec<String>,
}

/// Determines whether a dependency crosses an RSC boundary, and if so, returns
/// the generated module that should replace its resolution.
pub(super) fn resolve_dependency(
  importer_index: AssetIndex,
  dependency_index: usize,
  importer: &Asset,
  dependency: &Dependency,
  resolved_index: AssetIndex,
  bundle_index: Option<u32>,
  bundle_graph: &BundleGraph,
  client_bundles: &ClientBundles,
) -> Result<Option<RscModule>, DiagnosticList> {
  if importer.target.flags.contains(EnvironmentFlags::IS_LIBRARY)
    || !matches!(
      importer.target.environment,
      Environment::ReactServer | Environment::ReactClient
    )
  {
    return Ok(None);
  }

  // URL and inline dependencies resolve to a URL string or embedded content,
  // so they must never be replaced with a synthetic RSC reference module.
  if dependency.specifier_type == SpecifierType::Url
    || dependency.bundle_behavior == BundleBehavior::Inline
    || bundle_index.is_some_and(|bundle_index| {
      bundle_graph.bundles[bundle_index as usize].bundle_behavior == BundleBehavior::Inline
    })
  {
    return Ok(None);
  }

  let resolved = &bundle_graph.asset_graph.asset(resolved_index);
  let directives = resolved
    .content
    .downcast_ref::<JsContent>()
    .map(|content| content.directives.as_slice())
    .unwrap_or_default();

  if importer.target.environment == Environment::ReactServer
    && directives
      .iter()
      .any(|directive| directive == "use client-entry")
  {
    return Ok(Some(RscModule::Empty {
      importer: importer_index,
      dependency: dependency_index as u32,
    }));
  }

  if importer.target.environment == Environment::ReactServer
    && resolved.target.environment == Environment::ReactClient
    && directives.iter().any(|directive| directive == "use client")
  {
    // React requires client components synchronously once their bundles load.
    if bundle_graph.is_async_asset(resolved_index) {
      return Err(async_boundary_diagnostic(
        "client components",
        resolved,
        dependency.loc.as_ref(),
      ));
    }
    let bundles =
      client_reference_bundles(bundle_graph, resolved_index, client_bundles, bundle_index)?;
    let is_async = dependency.priority == Priority::Lazy;
    // If this is an async boundary, inject CSS. JS for client components is
    // injected by prepareDestinationForModule in React.
    let css_resources = if is_async {
      bundles
        .iter()
        .map(|&bundle_index| &bundle_graph.bundles[bundle_index])
        .filter(|bundle| bundle.ty == AssetType::Css)
        .map(|bundle| bundle.absolute_url())
        .collect()
    } else {
      Vec::new()
    };
    let js_bundles: Vec<usize> = bundles
      .iter()
      .copied()
      .filter(|&bundle_index| bundle_graph.bundles[bundle_index].ty == AssetType::Js)
      .collect();
    return Ok(Some(RscModule::ClientReference {
      importer: importer_index,
      dependency: dependency_index as u32,
      runtime: runtime_asset(importer_index, importer, bundle_graph)?,
      exports: bundle_graph
        .asset_graph
        .get_exports(resolved_index, importer.target.environment),
      bundles: js_bundles
        .iter()
        .map(|&bundle_index| bundle_graph.bundles[bundle_index].name())
        .collect(),
      import_map: client_bundle_import_map(bundle_graph, &js_bundles),
      bundle_indices: bundles,
      css_resources,
      is_async,
    }));
  }

  if directives.iter().any(|directive| directive == "use server") {
    let is_client = importer.target.environment == Environment::ReactClient;
    return Ok(Some(RscModule::ServerReference {
      importer: importer_index,
      dependency: dependency_index as u32,
      runtime: runtime_asset(importer_index, importer, bundle_graph)?,
      original: resolved_index,
      exports: if is_client {
        // Only create server references for exports that were actually imported.
        let mut exports = bundle_graph
          .asset_graph
          .get_exports(resolved_index, importer.target.environment);
        exports.retain(|(_, resolution)| resolution.is_used(&bundle_graph.asset_graph));
        exports
      } else {
        Vec::new()
      },
      is_client,
      is_async: dependency.priority == Priority::Lazy,
    }));
  }

  if let Some(bundle_index) = bundle_index {
    let target_bundle = &bundle_graph.bundles[bundle_index as usize];
    let plan = resource_plan(importer, resolved_index, bundle_index, bundle_graph);
    let should_proxy = is_async_bundle_dependency(dependency, target_bundle)
      || !plan.resources.is_empty()
      || (dependency.priority != Priority::Lazy && plan.client_entry.is_some());
    if !should_proxy {
      return Ok(None);
    }

    return Ok(Some(RscModule::Resources {
      importer: importer_index,
      dependency: dependency_index as u32,
      runtime: runtime_asset(importer_index, importer, bundle_graph)?,
      bundle: bundle_index,
      plan,
      is_async: dependency.priority == Priority::Lazy,
    }));
  }

  Ok(None)
}

/// Bundles that `bundle`'s synchronous bundle group boundaries require their original module from
/// (see `write_resources`). Except in CommonJS, where the boundary loads the bundle itself, `bundle`
/// must load them before it runs.
pub(super) fn sync_boundary_bundles(bundle_graph: &BundleGraph, bundle: &Bundle) -> Vec<usize> {
  let mut bundles = Vec::new();
  if !matches!(
    bundle.target.environment,
    Environment::ReactServer | Environment::ReactClient
  ) {
    return bundles;
  }
  let client_bundles = ClientBundles::new(Some(bundle));
  for &asset_index in &bundle.assets {
    let asset = bundle_graph.asset_graph.asset(asset_index);
    for (dep_index, dep) in asset.dependencies.iter().enumerate() {
      let BundleGraphDependencyResolution::Bundle {
        bundle_index,
        asset_index: resolved,
      } = bundle_graph.dependency_resolution(asset_index, dep_index)
      else {
        continue;
      };
      if let Ok(Some(RscModule::Resources {
        bundle: target,
        is_async: false,
        ..
      })) = resolve_dependency(
        asset_index,
        dep_index,
        asset,
        dep,
        resolved,
        Some(bundle_index),
        bundle_graph,
        &client_bundles,
      ) {
        let target = target as usize;
        if bundle_graph.bundles[target].target.output_format != OutputFormat::Commonjs
          && !bundles.contains(&target)
        {
          bundles.push(target);
        }
      }
    }
  }
  bundles
}

/// Returns the setup module for a React server entry bundle, if this is one.
pub(super) fn server_entry(
  bundle: &Bundle,
  bundle_graph: &BundleGraph,
) -> Result<Option<RscModule>, DiagnosticList> {
  if bundle.flags.contains(BundleFlags::ENTRY)
    && bundle.target.environment == Environment::ReactServer
    && let Some(entry) = bundle.main_entry_asset
  {
    let asset = &bundle_graph.asset_graph.asset(entry);
    Ok(Some(RscModule::ServerEntry {
      entry: entry,
      runtime: runtime_asset(entry, asset, bundle_graph)?,
      actions: server_actions(bundle_graph)?,
    }))
  } else {
    Ok(None)
  }
}

fn resource_plan(
  importer: &Asset,
  original_asset: AssetIndex,
  bundle_index: u32,
  bundle_graph: &BundleGraph,
) -> RscResourcePlan {
  let mut plan = RscResourcePlan {
    original_asset,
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
      let url = bundle.absolute_url();
      plan.resources.push(RscResource {
        kind: RscResourceKind::Stylesheet,
        url: url.clone(),
      });
      if importer.target.environment == Environment::ReactClient {
        plan.client_css.push(url);
      }
    } else if bundle.ty == AssetType::Js {
      if bundle.target.environment == importer.target.environment {
        plan.load_bundles.push(bundle_index as u32);
      }
      if bundle.target.environment == Environment::ReactClient {
        let url = bundle.absolute_url();
        plan.bootstrap_modules.push(url.clone());
        if importer.target.environment == Environment::ReactClient {
          // Preload scripts for dynamic imports during SSR.
          // Can't use <script> because there might not be a prelude available yet.
          plan.resources.push(RscResource {
            kind: if bundle.target.output_format == OutputFormat::Esmodule {
              RscResourceKind::ModulePreload
            } else {
              RscResourceKind::ScriptPreload
            },
            url,
          });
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
/// bundles and runs the entry itself (see `write_resources`), so none of them is a context root,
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

/// All synchronous client references emitted by one server bundle use the
/// same placement. Build the asset lookup once, only for bundles that need it.
pub(super) struct ClientBundles<'a> {
  importer: Option<&'a Bundle>,
  owners: OnceLock<FxHashMap<AssetIndex, usize>>,
}

impl<'a> ClientBundles<'a> {
  pub(super) fn new(importer: Option<&'a Bundle>) -> Self {
    Self {
      importer,
      owners: OnceLock::new(),
    }
  }
}

fn client_bundle_owners(
  graph: &BundleGraph,
  candidates: impl IntoIterator<Item = usize>,
) -> FxHashMap<AssetIndex, usize> {
  let mut owners = FxHashMap::default();
  for i in candidates {
    let bundle = &graph.bundles[i];
    if bundle.ty == AssetType::Js
      && bundle.target.environment == Environment::ReactClient
      && bundle.bundle_behavior != BundleBehavior::Inline
    {
      for &asset in &bundle.assets {
        owners.entry(asset).or_insert(i);
      }
    }
  }
  owners
}

/// Prefer the copies that the bundler placed in this loading group. A shared server
/// bundle may have no references of its own. In that case prefer client bundles
/// common to the groups loading it, since it emits one reference for all of them.
fn client_bundle_candidates(graph: &BundleGraph, importer: Option<&Bundle>) -> Vec<usize> {
  let Some(importer) = importer else {
    return Vec::new();
  };
  let direct = js_closure(graph, importer);
  if importer.main_entry_asset.is_some()
    || direct
      .iter()
      .any(|&i| graph.bundles[i].target.environment == Environment::ReactClient)
  {
    return direct;
  }
  let mut counts = IndexMap::<usize, usize>::new();
  for group in &graph.bundles {
    if group.target.environment == Environment::ReactServer
      && group
        .referenced_bundles
        .iter()
        .any(|&i| graph.bundles[i].id == importer.id)
    {
      for i in js_closure(graph, group) {
        *counts.entry(i).or_default() += 1;
      }
    }
  }
  counts.sort_unstable_by_key(|&i, &count| (std::cmp::Reverse(count), graph.bundles[i].id));
  counts.into_keys().collect()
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
  client_bundles: &ClientBundles,
  target: Option<u32>,
) -> Result<Vec<usize>, DiagnosticList> {
  // Dynamic imports have their own group.
  let dynamic;
  let owners = if let Some(index) = target {
    dynamic = client_bundle_owners(
      bundle_graph,
      bundle_graph.referenced_bundles(index as usize),
    );
    &dynamic
  } else {
    client_bundles.owners.get_or_init(|| {
      client_bundle_owners(
        bundle_graph,
        client_bundle_candidates(bundle_graph, client_bundles.importer),
      )
    })
  };
  let asset_graph = &bundle_graph.asset_graph;
  let environment = asset_graph.asset(client_component).target.environment;
  let mut modules = FixedBitSet::with_capacity(asset_graph.assets.len());
  let mut stack = vec![client_component];
  let mut bundles = Vec::new();
  while let Some(asset_index) = stack.pop() {
    if modules.put(asset_index.index()) {
      continue;
    }

    // CSS and assets outside the group (e.g. available from an ancestor)
    // still need to be included for independent client-side navigation.
    let Some(bundle_index) = owners
      .get(&asset_index)
      .copied()
      .or_else(|| bundle_graph.first_bundle_containing(asset_index))
    else {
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

/// Final names of content hashed client bundles by stable key: the JS bundles a client reference
/// loads, and everything they may load in turn (e.g. lazy components), which no client page or root
/// maps. React also emits the bundles' final names as script and preload URLs while server
/// rendering, without applying the import map, so they can't be stable keys. Server bundles aren't
/// content hashed, so naming them doesn't cascade.
fn client_bundle_import_map(
  bundle_graph: &BundleGraph,
  bundles: &[usize],
) -> Vec<(String, String)> {
  let mut entries: Vec<(String, String)> =
    import_map_dependencies(bundle_graph, bundles.iter().copied())
      .into_iter()
      .map(|index| &bundle_graph.bundles[index])
      .filter(|bundle| bundle.has_final_path())
      .map(|bundle| (bundle.stable_key(), bundle.name()))
      .filter(|(stable_key, name)| stable_key != name)
      .collect();
  entries.sort_unstable();
  entries.dedup();
  entries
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

/// Bundles whose names the client references in `bundle` embed: the bundles they load (see
/// `client_reference_bundles`) and the names in their import maps.
pub(super) fn client_reference_dependencies(
  bundle_graph: &BundleGraph,
  bundle: &Bundle,
) -> Vec<usize> {
  let mut dependencies = Vec::new();
  let client_bundles = ClientBundles::new(Some(bundle));
  for &asset_index in &bundle.assets {
    let asset = bundle_graph.asset_graph.asset(asset_index);
    for (dep_index, dep) in asset.dependencies.iter().enumerate() {
      let (resolved, bundle_index) =
        match bundle_graph.dependency_resolution(asset_index, dep_index) {
          BundleGraphDependencyResolution::Asset(asset_index) => (asset_index, None),
          BundleGraphDependencyResolution::Bundle {
            bundle_index,
            asset_index,
          } => (asset_index, Some(bundle_index)),
          _ => continue,
        };
      // Errors are reported when the bundle is packaged.
      if let Ok(Some(RscModule::ClientReference { bundle_indices, .. })) = resolve_dependency(
        asset_index,
        dep_index,
        asset,
        dep,
        resolved,
        bundle_index,
        bundle_graph,
        &client_bundles,
      ) {
        dependencies.extend(import_map_dependencies(
          bundle_graph,
          bundle_indices.iter().copied(),
        ));
        dependencies.extend(bundle_indices);
      }
    }
  }
  dependencies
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

impl RscModule {
  /// The asset this module requires by id, if any.
  pub(super) fn required_asset(&self) -> Option<AssetIndex> {
    match self {
      RscModule::Resources { plan, .. } => Some(plan.original_asset),
      RscModule::ServerReference {
        original,
        is_client: false,
        ..
      } => Some(*original),
      _ => None,
    }
  }

  /// For a module that requires an async module synchronously, how the async module evaluator runs
  /// it (see `tla-runtime.js`).
  pub(super) fn async_registration(&self, bundle_graph: &BundleGraph) -> Option<AsyncRegistration> {
    let RscModule::Resources {
      bundle: target_bundle,
      plan,
      is_async: false,
      ..
    } = self
    else {
      return None;
    };
    if !bundle_graph.is_async_asset(plan.original_asset) {
      return None;
    }
    // The proxy wraps the original's exports, which it defines (dynamic names included) when it's
    // entered. Importers wait for its evaluation through this module.
    let target_bundle = &bundle_graph.bundles[*target_bundle as usize];
    let link = if target_bundle.target.output_format == OutputFormat::Commonjs {
      // Loading a CommonJS bundle registers the original. The evaluator defers the bundle's own
      // evaluation of its entry, and enters the original from here instead.
      format!(
        "module.bundle.nodeRequire({}).catch(()=>{{}});",
        serde_json::to_string(&target_bundle.name()).unwrap()
      )
    } else {
      String::new()
    };
    Some(AsyncRegistration {
      imports: vec![bundle_graph.asset_id(plan.original_asset).into()],
      link,
    })
  }

  /// Whether this module evaluates an async module itself, so needs the evaluator.
  pub(super) fn needs_async_evaluator(&self, bundle_graph: &BundleGraph) -> bool {
    matches!(
      self,
      RscModule::Resources { plan, is_async: true, .. }
        if bundle_graph.is_async_asset(plan.original_asset)
    )
  }

  /// A stable id: the importer's asset id (from its path) and the dependency's index within it.
  /// Asset indices aren't stable between builds.
  pub fn id(&self, bundle_graph: &BundleGraph) -> String {
    let asset_id = |asset| bundle_graph.asset_id(asset);
    match self {
      RscModule::Empty {
        importer,
        dependency,
      } => format!("rsc_e_{}_{}", asset_id(*importer), dependency),
      RscModule::ClientReference {
        importer,
        dependency,
        ..
      } => format!("rsc_c_{}_{}", asset_id(*importer), dependency),
      RscModule::ServerReference {
        importer,
        dependency,
        is_client,
        ..
      } => format!(
        "rsc_s{}_{}_{}",
        if *is_client { "c" } else { "s" },
        asset_id(*importer),
        dependency
      ),
      RscModule::Resources {
        importer,
        dependency,
        ..
      } => format!("rsc_r_{}_{}", asset_id(*importer), dependency),
      RscModule::ServerEntry { entry, .. } => format!("rsc_entry_{}", asset_id(*entry)),
    }
  }

  pub(super) fn write<W: std::fmt::Write>(
    &self,
    dest: &mut W,
    should_optimize: bool,
    bundle_graph: &BundleGraph,
  ) -> Result<(), DiagnosticList> {
    match self {
      RscModule::Empty { .. } => Ok(()),
      RscModule::ClientReference {
        runtime,
        exports,
        bundles,
        import_map,
        css_resources,
        is_async,
        ..
      } => write_client_reference(
        dest,
        should_optimize,
        bundle_graph,
        *runtime,
        exports,
        bundles,
        import_map,
        css_resources,
        *is_async,
      ),
      RscModule::ServerReference {
        runtime,
        original,
        exports,
        is_client,
        is_async,
        ..
      } => write_server_reference(
        dest,
        should_optimize,
        bundle_graph,
        *runtime,
        *original,
        exports,
        *is_client,
        *is_async,
      ),
      RscModule::Resources {
        importer,
        dependency,
        runtime,
        bundle: target_bundle,
        plan,
        is_async,
      } => write_resources(
        dest,
        should_optimize,
        bundle_graph,
        *importer,
        *dependency,
        *runtime,
        *target_bundle,
        plan,
        *is_async,
      ),
      RscModule::ServerEntry {
        runtime, actions, ..
      } => write_server_entry(dest, should_optimize, bundle_graph, *runtime, actions),
    }
  }
}

fn write_client_reference<W: std::fmt::Write>(
  dest: &mut W,
  should_optimize: bool,
  bundle_graph: &BundleGraph,
  runtime: AssetIndex,
  exports: &[(SymbolName, SymbolResolution)],
  bundles: &[String],
  import_map: &[(String, String)],
  css_resources: &[String],
  is_async: bool,
) -> Result<(), DiagnosticList> {
  write_preamble(dest, should_optimize, bundle_graph, runtime)?;
  let mut bundles = serde_json::to_string(bundles)?;
  if !import_map.is_empty() {
    let import_map: serde_json::Map<String, serde_json::Value> = import_map
      .iter()
      .map(|(stable_key, name)| (stable_key.clone(), name.clone().into()))
      .collect();
    bundles.push(',');
    bundles.push_str(&serde_json::to_string(&import_map)?);
  }
  if !css_resources.is_empty() {
    write!(dest, "let $resources=[")?;
    for resource in css_resources {
      write!(
        dest,
        "$rsc.stylesheetResource({}),",
        serde_json::to_string(resource)?
      )?;
    }
    write!(dest, "];\n")?;
  }
  for (export_as, referenced_asset, export_name) in resolved_exports(exports) {
    let export_as = serde_json::to_string(export_as.as_str())?;
    write!(dest, "exports[{}]=", export_as)?;
    if !css_resources.is_empty() {
      write!(dest, "$rsc.wrapClientReferenceWithResources(")?;
    }
    write!(
      dest,
      "$rsc.createClientReference({},{},{})",
      serde_json::to_string(&bundle_graph.asset_id(referenced_asset))?,
      serde_json::to_string(export_name.as_str())?,
      bundles,
    )?;
    if !css_resources.is_empty() {
      write!(dest, ",$resources)")?;
    }
    write!(dest, ";\n")?;
  }
  write!(dest, "exports.__esModule=true;\n")?;
  if is_async {
    write!(dest, "module.exports=Promise.resolve(exports);\n")?;
  }
  Ok(())
}

fn write_server_reference<W: std::fmt::Write>(
  dest: &mut W,
  should_optimize: bool,
  bundle_graph: &BundleGraph,
  runtime: AssetIndex,
  original: AssetIndex,
  exports: &[(SymbolName, SymbolResolution)],
  is_client: bool,
  is_async: bool,
) -> Result<(), DiagnosticList> {
  let require = write_preamble(dest, should_optimize, bundle_graph, runtime)?;
  if is_client {
    // Dependency on a "use server" module from a client environment.
    // Create a client proxy module that will call the server.
    for (export_as, referenced_asset, export_name) in resolved_exports(exports) {
      write!(
        dest,
        "exports[{}]=$rsc.createServerReference({},{});\n",
        serde_json::to_string(export_as.as_str())?,
        serde_json::to_string(&bundle_graph.asset_id(referenced_asset))?,
        serde_json::to_string(export_name.as_str())?,
      )?;
    }
  } else {
    // Dependency on a "use server" module from a server environment.
    // Mark each export as a server reference that can be passed to a client component as a prop.
    let original_id = serde_json::to_string(&bundle_graph.asset_id(original))?;
    write!(dest, "let $original={}({});\n", require, original_id)?;
    write!(dest, "for(let key in $original){{\n")?;
    write!(
      dest,
      "Object.defineProperty(exports,key,{{enumerable:true,get:()=>{{\n"
    )?;
    write!(dest, "let value=$original[key];\n")?;
    write!(
      dest,
      "if(typeof value==='function'&&!value.$$typeof){{$rsc.registerServerReference(value,{},key);}}\n",
      original_id,
    )?;
    write!(dest, "return value;}}}});\n}}\n")?;
  }
  write!(dest, "exports.__esModule=true;\n")?;
  if is_async {
    write!(dest, "module.exports=Promise.resolve(exports);\n")?;
  }
  Ok(())
}

fn write_resources<W: std::fmt::Write>(
  dest: &mut W,
  should_optimize: bool,
  bundle_graph: &BundleGraph,
  importer: AssetIndex,
  dependency: u32,
  runtime: AssetIndex,
  target_bundle_index: u32,
  plan: &RscResourcePlan,
  is_async: bool,
) -> Result<(), DiagnosticList> {
  let importer_asset = &bundle_graph.asset_graph.asset(importer);
  let dependency = &importer_asset.dependencies[dependency as usize];
  let target_bundle = &bundle_graph.bundles[target_bundle_index as usize];
  let original_asset = &bundle_graph.asset_graph.asset(plan.original_asset);
  let original_id = serde_json::to_string(&bundle_graph.asset_id(plan.original_asset))?;

  let require = write_preamble(dest, should_optimize, bundle_graph, runtime)?;

  write!(dest, "let $resources=[")?;
  for resource in &plan.resources {
    let helper = match resource.kind {
      RscResourceKind::Stylesheet => "stylesheetResource",
      RscResourceKind::ModulePreload => "modulePreloadResource",
      RscResourceKind::ScriptPreload => "scriptPreloadResource",
    };
    write!(
      dest,
      "$rsc.{}({}),",
      helper,
      serde_json::to_string(&resource.url)?
    )?;
  }
  write!(dest, "];\n")?;

  // A bootstrap script that loads the client entry, which will be injected into
  // the initial HTML. Only applies to sync bundle group boundaries, i.e. the page.
  let bootstrap_script = plan.client_entry.map(|client_entry| {
    let imports = plan
      .bootstrap_modules
      .iter()
      .map(|url| format!("import({})", serde_json::to_string(url).unwrap()))
      .collect::<Vec<_>>()
      .join(",");
    let entry = bundle_graph.asset_id(client_entry);
    format!(
      "Promise.all([{}]).then(()=>parcelRequire({}))",
      imports,
      serde_json::to_string(&entry).unwrap()
    )
  });
  if let Some(bootstrap_script) = &bootstrap_script {
    write!(
      dest,
      "let $bootstrapScript={};\n",
      serde_json::to_string(bootstrap_script)?
    )?;
  }

  // Use a proxy to attach resources to all exports. This will be used by the JSX
  // runtime to automatically render CSS at bundle group boundaries.
  if is_async {
    let mut loads = Vec::new();
    let mut css = Vec::new();
    for bundle_index in &plan.load_bundles {
      let load_bundle = &bundle_graph.bundles[*bundle_index as usize];
      loads.push(js_bundle_load_expression(load_bundle));
    }
    for url in &plan.client_css {
      // Start preloading CSS via React.
      write!(
        dest,
        "$rsc.preinit({},{{as:'style',precedence:'default'}});\n",
        serde_json::to_string(url)?
      )?;
      // If the promise is not being loaded by React.lazy, wait for CSS to load.
      // Otherwise, React will suspend on the rendered <link> element in the resources.
      // This allows React to start rendering earlier if the CSS takes longer to load.
      if !dependency.flags.contains(DependencyFlags::REACT_LAZY) {
        css.push(format!("$rsc.waitForCSS({})", serde_json::to_string(url)?));
      }
    }
    write!(dest, "let $promise=Promise.all([{}])", loads.join(","))?;
    if !css.is_empty() {
      write!(dest, ".then(()=>Promise.all([{}]))", css.join(","))?;
    }
    if bundle_graph.is_async_asset(plan.original_asset) {
      write!(
        dest,
        ".then(()=>{}).then($original=>{{return $rsc.createResourcesProxy($original,{},$resources",
        evaluate_async_expression(require, &bundle_graph.asset_id(plan.original_asset)),
        original_asset.flags.contains(AssetFlags::IS_ESM)
      )?;
    } else {
      write!(
        dest,
        ".then(()=>{{let $original={}({});return $rsc.createResourcesProxy($original,{},$resources",
        require,
        original_id,
        original_asset.flags.contains(AssetFlags::IS_ESM)
      )?;
    }
    if bootstrap_script.is_some() {
      write!(dest, ",$bootstrapScript")?;
    }
    write!(dest, ");}});\nmodule.exports=$promise;\n")?;
  } else {
    // A CommonJS target bundle is required by its path relative to this bundle, with this bundle's
    // own Node require.
    // An async original has already been loaded and entered (see `RscModule::async_registration`).
    let original = if target_bundle.target.output_format == OutputFormat::Commonjs
      && !bundle_graph.is_async_asset(plan.original_asset)
    {
      format!(
        "module.bundle.nodeRequire({})",
        serde_json::to_string(&target_bundle.name())?
      )
    } else {
      format!("{}({})", require, original_id)
    };
    write!(
      dest,
      "let $original={};\nmodule.exports=$rsc.createResourcesProxy($original,{},$resources",
      original,
      original_asset.flags.contains(AssetFlags::IS_ESM)
    )?;
    if bootstrap_script.is_some() {
      write!(dest, ",$bootstrapScript")?;
    }
    write!(dest, ");\n")?;
  }
  Ok(())
}

fn write_server_entry<W: std::fmt::Write>(
  dest: &mut W,
  should_optimize: bool,
  bundle_graph: &BundleGraph,
  runtime: AssetIndex,
  actions: &[RscServerAction],
) -> Result<(), DiagnosticList> {
  write_preamble(dest, should_optimize, bundle_graph, runtime)?;
  // React needs AsyncLocalStorage defined as a global for the edge environment.
  // Without this, preinit scripts won't be inserted during SSR.
  write!(dest, "$rsc.ensureAsyncLocalStorage();\n")?;
  // Register server actions in the server entry point.
  if !actions.is_empty() {
    write!(dest, "$rsc.registerServerActions({{")?;
    for action in actions {
      write!(
        dest,
        "{}:{},",
        serde_json::to_string(&bundle_graph.asset_id(action.asset_index))?,
        serde_json::to_string(&action.bundles)?
      )?;
    }
    write!(dest, "}});\n")?;
  }
  Ok(())
}

/// Requires the RSC runtime module into `$rsc`, returning the require name.
fn write_preamble<W: std::fmt::Write>(
  dest: &mut W,
  should_optimize: bool,
  bundle_graph: &BundleGraph,
  runtime: AssetIndex,
) -> Result<&'static str, DiagnosticList> {
  let require = runtime_name(should_optimize, "require", RUNTIME_REQUIRE);
  write!(
    dest,
    "let $rsc={}({});\n",
    require,
    serde_json::to_string(&bundle_graph.asset_id(runtime))?
  )?;
  Ok(require)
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
