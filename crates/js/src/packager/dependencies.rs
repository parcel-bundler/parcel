use std::{borrow::Cow, sync::Arc};

use indexmap::{IndexMap, IndexSet};
use parcel_core::*;
use parcel_css::{css_module_export_sources, resolve_css_module_export};

use super::{
  LocalModules, ModuleId, Resolution,
  assets::{assets_bundle, assets_bundle_dependencies},
  synthetic::{BundleShim, InlineType, SyntheticAsset},
};
use crate::{JsContent, packager::tree_shake::ResolvedSymbol, runtime_modules::EsmHelpers};

/// The specifier a bundle imports an external module by: with the `node:` scheme for a Node
/// built-in when the target's environment requires it (Deno and workerd).
pub(super) fn external_specifier<'a>(specifier: &'a str, target: &Target) -> Cow<'a, str> {
  if target.environment.requires_node_scheme() && parcel_resolver::is_bare_builtin(specifier) {
    Cow::Owned(format!("node:{specifier}"))
  } else {
    Cow::Borrowed(specifier)
  }
}

pub(super) fn is_inline_bundle_dependency(dependency: &Dependency, bundle: &Bundle) -> bool {
  dependency.bundle_behavior == BundleBehavior::Inline
    || bundle.bundle_behavior == BundleBehavior::Inline
}

pub(super) fn is_async_bundle_dependency(dependency: &Dependency, bundle: &Bundle) -> bool {
  dependency.priority == Priority::Lazy
    && dependency.specifier_type != SpecifierType::Url
    && !is_inline_bundle_dependency(dependency, bundle)
}

/// Bundles whose names or inline content packaging `bundle` may access. This must cover every
/// `relative_url`/`relative_specifier`/`absolute_url` call and inline content read made by the JS
/// packagers (see `Content::bundle_dependencies`), and mirrors the classification in
/// `asset_dependencies` and the synthetic modules it creates.
pub(crate) fn bundle_dependencies(bundle_graph: &BundleGraph, bundle: &Bundle) -> Vec<usize> {
  if bundle.target.flags.contains(EnvironmentFlags::IS_LIBRARY) {
    // Library bundles embed a relative path or the inline content for every bundle reference.
    return bundle_graph.bundle_dependency_targets(bundle).collect();
  }

  let mut dependencies = Vec::new();

  // A root's runtime maps the stable keys of everything its context loads to final names.
  if holds_manifest(bundle_graph, bundle) {
    dependencies.extend(bundle_graph.context_closure(bundle));
  }
  // Statically imported bundles are imported by relative path.
  dependencies.extend(static_imports(bundle_graph, bundle));

  // Linked modules embed the names of the bundles they refer to.
  for module in bundle_graph.links().for_bundle(bundle.id) {
    dependencies.extend(module.bundle_refs());
    dependencies.extend(node_required_bundles(bundle_graph, bundle, module));
  }
  for &asset_index in &bundle.assets {
    for (_, module) in bundle_graph.links().for_asset(asset_index) {
      dependencies.extend(module.bundle_refs());
      dependencies.extend(node_required_bundles(bundle_graph, bundle, module));
    }

    let asset = bundle_graph.asset_graph.asset(asset_index);
    for (dep_index, dep) in asset.dependencies.iter().enumerate() {
      // Assets imports embed the URLs of the files they list.
      if dep.import_type == ImportType::Assets {
        if let Some(bundle_index) = assets_bundle(bundle_graph, asset_index, dep_index) {
          dependencies.extend(assets_bundle_dependencies(bundle_graph, bundle_index));
        }
        continue;
      }
      let BundleGraphDependencyResolution::Bundle { bundle_index, .. } =
        bundle_graph.dependency_resolution(asset_index, dep_index)
      else {
        continue;
      };
      let bundle_index = bundle_index as usize;
      let resolved_bundle = &bundle_graph.bundles[bundle_index];

      if is_inline_bundle_dependency(dep, resolved_bundle) {
        dependencies.push(bundle_index);
      } else if is_async_bundle_dependency(dep, resolved_bundle) {
        // CommonJS bundles are loaded by relative path; others by stable key.
        dependencies.extend(
          bundle_graph
            .referenced_bundles(bundle_index)
            .filter(|&index| is_loaded_by_path(&bundle_graph.bundles[index])),
        );
      } else if is_sync_bundle_dependency(dep, resolved_bundle) {
        dependencies.push(bundle_index);
      }
    }
  }

  dependencies
}

/// CSS modules outside `bundle` whose class names packaging it embeds, and the modules they
/// compose from (see `Content::embedded_assets`).
pub(crate) fn embedded_assets(bundle_graph: &BundleGraph, bundle: &Bundle) -> Vec<AssetIndex> {
  let mut assets = Vec::new();
  for css_module in embedded_css_modules(bundle_graph, bundle) {
    for source in css_module_export_sources(&bundle_graph.asset_graph, css_module) {
      if !assets.contains(&source) {
        assets.push(source);
      }
    }
  }
  assets
}

/// CSS modules outside `bundle` whose class names packaging it embeds. Mirrors where
/// `asset_dependencies` creates `SyntheticAsset::CssModuleExports` and `Resolution::CssModule`.
pub(crate) fn embedded_css_modules(bundle_graph: &BundleGraph, bundle: &Bundle) -> Vec<AssetIndex> {
  let is_library = bundle.target.flags.contains(EnvironmentFlags::IS_LIBRARY);
  let mut css_modules = Vec::new();
  for &asset_index in &bundle.assets {
    let asset = bundle_graph.asset_graph.asset(asset_index);
    for dep_index in 0..asset.dependencies.len() {
      let css_module = match bundle_graph.dependency_resolution(asset_index, dep_index) {
        // A side-effect import doesn't embed the CSS module's class names.
        BundleGraphDependencyResolution::Asset(resolved)
          if bundle_graph.asset_graph.asset(resolved).ty != AssetType::Js
            && asset
              .symbols
              .imports
              .iter()
              .any(|import| import.dep_index == dep_index as u32) =>
        {
          resolved
        }
        BundleGraphDependencyResolution::Bundle {
          bundle_index,
          asset_index: resolved,
        } if is_library && bundle_graph.bundles[bundle_index as usize].ty != AssetType::Js => {
          resolved
        }
        _ => continue,
      };
      if !css_modules.contains(&css_module) {
        css_modules.push(css_module);
      }
    }
  }
  css_modules
}

/// Whether `bundle`'s runtime holds its context's manifest. Roots that are only loaded by pages get
/// it from the page instead, so they don't depend on their whole context.
fn holds_manifest(bundle_graph: &BundleGraph, bundle: &Bundle) -> bool {
  bundle.is_context_root() && !bundle_graph.is_page_hosted(bundle)
}

/// JS bundles `bundle` imports so they're loaded before it runs. Roots that nothing else loads
/// the closure for import all of them. Parcel's loader, pages and RSC load a bundle's static closure
/// within its environment, so other bundles only import the bundles they reference in other
/// environments whose code runs in theirs (e.g. server code importing modules
/// `with {env: 'react-client'}`, see `Target::runs_in`). Code in other environments, e.g.
/// browser code imported from a server, runs elsewhere, and is never imported. Bundles also
/// import the bundles their linked modules require modules from synchronously, which are outside
/// their static closure (see `GeneratedModule::requires_bundles`), except in CommonJS output (see
/// `node_required_bundles`).
pub(super) fn static_imports(bundle_graph: &BundleGraph, bundle: &Bundle) -> Vec<usize> {
  let is_root = holds_manifest(bundle_graph, bundle);
  let mut imports: Vec<usize> = js_closure(bundle_graph, bundle)
    .into_iter()
    .filter(|&index| {
      let target = &bundle_graph.bundles[index].target;
      target.runs_in(bundle.target.environment)
        && (is_root || target.environment != bundle.target.environment)
    })
    .collect();
  let links = bundle_graph.links();
  let modules = links.for_bundle(bundle.id).iter().chain(
    bundle
      .assets
      .iter()
      .flat_map(|&asset| links.for_asset(asset).iter().map(|(_, module)| module)),
  );
  for module in modules {
    for &index in &module.requires_bundles {
      // A module may require assets from the bundle it's packaged in, which needn't import itself.
      let required = &bundle_graph.bundles[index];
      if required.target.output_format != OutputFormat::Commonjs
        && required.id != bundle.id
        && !imports.contains(&index)
      {
        imports.push(index);
      }
    }
  }
  imports
}

/// The CommonJS bundles a generated module in `bundle` loads itself when it runs, with Node's
/// require. Unlike ES modules, they can't be loaded before `bundle`: loading one runs its entry,
/// which may require modules `bundle` hasn't defined yet.
pub(super) fn node_required_bundles<'a>(
  bundle_graph: &'a BundleGraph,
  bundle: &'a Bundle,
  module: &'a GeneratedModule,
) -> impl Iterator<Item = usize> + 'a {
  module.requires_bundles.iter().copied().filter(|&index| {
    let required = &bundle_graph.bundles[index];
    required.target.output_format == OutputFormat::Commonjs && required.id != bundle.id
  })
}

/// JS bundles a root loads before running its entries (see `runtime.js`). A page runs an isolated
/// root (e.g. `<script type="module" async>`) as soon as it has loaded, possibly before the page's
/// tags for the bundles in its closure, which it doesn't import (see `static_imports`). Waiting
/// for them by stable key keeps it from depending on their names.
pub(super) fn awaited_bundles(bundle_graph: &BundleGraph, bundle: &Bundle) -> Vec<usize> {
  if bundle.bundle_behavior != BundleBehavior::Isolated
    || !bundle.is_context_root()
    || !bundle_graph.is_page_hosted(bundle)
  {
    return Vec::new();
  }
  js_closure(bundle_graph, bundle)
    .into_iter()
    .filter(|&index| bundle_graph.bundles[index].target.environment == bundle.target.environment)
    .collect()
}

/// The other JS bundles in `bundle`'s static closure.
fn js_closure(bundle_graph: &BundleGraph, bundle: &Bundle) -> Vec<usize> {
  let mut closure: Vec<usize> = Vec::new();
  for &referenced in &bundle.referenced_bundles {
    for index in bundle_graph.referenced_bundles(referenced) {
      let target = &bundle_graph.bundles[index];
      if target.ty == AssetType::Js && target.id != bundle.id && !closure.contains(&index) {
        closure.push(index);
      }
    }
  }
  closure
}

/// The manifest a context root's runtime starts with: the names its context loads by stable key,
/// both relative to each bundle's own dist directory.
/// Sorted by key, so the output is deterministic.
pub(super) fn manifest_entries(
  bundle_graph: &BundleGraph,
  bundle: &Bundle,
) -> Vec<(String, String)> {
  if !holds_manifest(bundle_graph, bundle) {
    return Vec::new();
  }
  let mut entries: Vec<(String, String)> = bundle_graph
    .context_closure(bundle)
    .iter()
    .filter_map(|&index| {
      let referenced = &bundle_graph.bundles[index];
      referenced
        .has_final_path()
        .then(|| (referenced.stable_key(), referenced.name()))
    })
    .filter(|(stable_key, name)| stable_key != name)
    .collect();
  entries.sort_unstable();
  entries
}

/// Whether code with this target runs from files next to those it refers to with
/// `new URL('./file.txt', import.meta.url)`: on servers, and in Electron's main process.
pub(super) fn has_file_urls(target: &Target) -> bool {
  target.environment.is_server() || target.environment == Environment::ElectronMain
}

/// Whether the async loader references `bundle` by relative path rather than by stable key.
fn is_loaded_by_path(bundle: &Bundle) -> bool {
  bundle.ty == AssetType::Js && bundle.target.output_format == OutputFormat::Commonjs
}

/// A JSON bundle imported as JavaScript, which is imported or required synchronously by path.
fn is_sync_bundle_dependency(dependency: &Dependency, bundle: &Bundle) -> bool {
  bundle.ty == AssetType::Json && dependency.import_type == ImportType::JavaScript
}

/// Resolves each dependency of an asset for packaging, collecting any synthetic
/// assets that must be emitted alongside it.
pub fn asset_dependencies<'a>(
  asset_index: AssetIndex,
  asset: &'a Asset,
  bundle_graph: &'a BundleGraph,
  bundle: Option<&'a Bundle>,
  additional_assets: &mut IndexSet<SyntheticAsset>,
  // Only library builds embed inline bundles' content in their dependencies' resolutions.
  get_inline_bundle_content: Option<&dyn Fn(usize) -> Result<Arc<dyn Content>, DiagnosticList>>,
  local_modules: &LocalModules,
  // Whether to skip interop for modules with the `__esModule` flag (see `has_interop_flag`).
  skips_interop: bool,
  project_root: &PathId,
) -> Result<IndexMap<String, Resolution<'a>>, DiagnosticList> {
  let mut dependencies = IndexMap::new();
  let module_id = |asset_index| local_modules.id(bundle_graph, asset_index);
  let flagged =
    |asset_index| skips_interop && has_interop_flag(bundle_graph.asset_graph.asset(asset_index));
  let namespace_symbol = |asset_index: AssetIndex, import: &ImportedSymbol| {
    let asset = bundle_graph.asset_graph.asset(asset_index);
    // Non-static `require()` adds a namespace import with no owners so every export
    // could be read; those still need the module's exports object, not a wrapped namespace.
    let needs_namespace_object =
      import.symbol != SymbolName::Namespace || !import.owners.is_empty();
    if needs_namespace_object && !asset.flags.contains(AssetFlags::IS_ESM) && !flagged(asset_index)
    {
      ResolvedSymbol::CjsNamespace
    } else {
      ResolvedSymbol::Symbol("*")
    }
  };

  let used_deps: Vec<AssetIndex> = bundle_graph
    .asset_graph
    .resolved_dependencies(asset)
    .collect();

  for (dep_index, dep) in asset.dependencies.iter().enumerate() {
    let placeholder = dep.placeholder.as_ref().unwrap_or(&dep.specifier);
    // The importer doesn't load it, so it evaluates to nothing.
    if dep.import_type == ImportType::None {
      dependencies.insert((&**placeholder).into(), Resolution::Excluded);
      continue;
    }
    // The files that load it in a page, which a library's consumer's bundler names.
    if dep.import_type == ImportType::Assets {
      if asset.target.flags.contains(EnvironmentFlags::IS_LIBRARY) {
        return Err(assets_in_library_diagnostic(asset, dep));
      }
      if let Some(bundle_index) = assets_bundle(bundle_graph, asset_index, dep_index) {
        let shim = BundleShim::Assets;
        dependencies.insert(
          (&**placeholder).into(),
          Resolution::Asset(shim.id(bundle_index as u32, bundle_graph).into()),
        );
        additional_assets.insert(SyntheticAsset::Bundle {
          bundle: bundle_index as u32,
          kind: shim,
        });
        continue;
      }
    }
    let graph_resolution = bundle_graph.dependency_resolution(asset_index, dep_index);
    let resolved = match graph_resolution {
      BundleGraphDependencyResolution::Asset(asset_index) => Some((asset_index, None)),
      BundleGraphDependencyResolution::Bundle {
        bundle_index,
        asset_index,
      } => Some((asset_index, Some(bundle_index))),
      _ => None,
    };

    // Like Node's require(esm), CommonJS can't wait for a module to evaluate asynchronously.
    if dep.specifier_type == SpecifierType::Commonjs
      && let Some((resolved_asset, _)) = resolved
      && bundle_graph.is_async_asset(resolved_asset)
    {
      return Err(require_async_module_diagnostic(asset, dep));
    }

    // A linked dependency has no target, only the module generated for it.
    if (resolved.is_some() || graph_resolution == BundleGraphDependencyResolution::Generated)
      && let Some(module) = bundle_graph.links().get(asset_index, dep_index)
    {
      let id = module.id.as_str().into();
      let defines_exports = !module.exports.is_empty()
        && !(module.exports.iter()).any(|(name, _)| *name == SymbolName::Namespace);
      dependencies.insert(
        (&**placeholder).into(),
        if defines_exports && skips_interop {
          Resolution::EsmAsset(id)
        } else {
          Resolution::Asset(id)
        },
      );
      if module.evaluates_async() {
        additional_assets.insert(SyntheticAsset::AsyncEvaluator);
      }
      additional_assets.insert(SyntheticAsset::Link {
        key: LinkKey::Dependency {
          importer: asset_index,
          dependency: dep_index as u32,
        },
        interop_flag: defines_exports && reads_interop_flag(asset, dep_index, skips_interop),
      });
      continue;
    }

    match graph_resolution {
      BundleGraphDependencyResolution::Asset(resolved) => {
        let resolved_asset = &bundle_graph.asset_graph.asset(resolved);
        if resolved_asset.ty != AssetType::Js {
          // A side-effect import doesn't need the CSS module's class names.
          if resolved_asset.symbols.exports.iter().any(|e| e.requested)
            && asset
              .symbols
              .imports
              .iter()
              .any(|import| import.dep_index == dep_index as u32)
          {
            dependencies.insert(
              (&**placeholder).into(),
              Resolution::Asset(bundle_graph.asset_id(resolved).into()),
            );
            additional_assets.insert(SyntheticAsset::CssModuleExports(resolved));
            continue;
          }
          dependencies.insert((&**placeholder).into(), Resolution::Excluded);
          continue;
        }

        let mut resolutions = Vec::new();
        let mut first_asset = None;
        let mut all_assets_match = true;
        if !asset.target.flags.contains(EnvironmentFlags::IS_LIBRARY) {
          for import in &asset.symbols.imports {
            if import.dep_index == dep_index as u32 {
              match &import.resolved {
                SymbolResolution::Export {
                  asset_index, name, ..
                } => {
                  let sym = match name {
                    name
                      if bundle_graph
                        .asset_graph
                        .asset(*asset_index)
                        .flags
                        .contains(AssetFlags::SPLIT_PART)
                        && !bundle_graph.is_async_asset(*asset_index) =>
                    {
                      ResolvedSymbol::Split(name.as_str())
                    }
                    SymbolName::Default if flagged(*asset_index) => ResolvedSymbol::EsmDefault,
                    name => ResolvedSymbol::Symbol(name.as_str()),
                  };
                  resolutions.push((import.symbol.as_str(), module_id(*asset_index), sym));
                  if first_asset.is_none() {
                    first_asset = Some(*asset_index);
                  }
                  if first_asset != Some(*asset_index) || import.symbol != *name {
                    all_assets_match = false;
                  }
                }
                SymbolResolution::Runtime { asset_index, name } => {
                  let sym = match name {
                    SymbolName::Default if flagged(*asset_index) => ResolvedSymbol::EsmDefault,
                    name => ResolvedSymbol::Symbol(name.as_str()),
                  };
                  resolutions.push((import.symbol.as_str(), module_id(*asset_index), sym));
                  if first_asset.is_none() {
                    first_asset = Some(*asset_index);
                  }
                  if first_asset != Some(*asset_index) {
                    all_assets_match = false;
                  }
                }
                SymbolResolution::Namespace { asset_index } => {
                  resolutions.push((
                    import.symbol.as_str(),
                    module_id(*asset_index),
                    namespace_symbol(*asset_index, import),
                  ));
                  if first_asset.is_none() {
                    first_asset = Some(*asset_index);
                  }
                  if first_asset != Some(*asset_index) || import.symbol != SymbolName::Namespace {
                    all_assets_match = false;
                  }
                }
                _ => continue,
              }
            }
          }
        }

        // TODO: add indirect/star exports

        if !resolutions.is_empty() {
          let force_symbols = resolutions
            .iter()
            .any(|(_, _, symbol)| matches!(symbol, ResolvedSymbol::CjsNamespace));
          if all_assets_match
            && !force_symbols
            && let Some(res) = first_asset
          {
            let res = if flagged(res) {
              Resolution::EsmAsset(module_id(res))
            } else {
              Resolution::Asset(module_id(res))
            };
            dependencies.insert((&**placeholder).into(), res);
          } else {
            dependencies.insert((&**placeholder).into(), Resolution::Symbols(resolutions));
          }
        } else if !used_deps.contains(&resolved) {
          dependencies.insert((&**placeholder).into(), Resolution::Excluded);
        } else {
          let res = if flagged(resolved) {
            Resolution::EsmAsset(module_id(resolved))
          } else {
            Resolution::Asset(module_id(resolved))
          };
          dependencies.insert((&**placeholder).into(), res);
        }
      }
      // The link phase fails the build when the resolver doesn't generate it.
      BundleGraphDependencyResolution::None | BundleGraphDependencyResolution::Generated => {}
      BundleGraphDependencyResolution::Deferred => {
        dependencies.insert((&**placeholder).into(), Resolution::Excluded);
      }
      BundleGraphDependencyResolution::Excluded | BundleGraphDependencyResolution::External => {
        if dep.specifier_type == SpecifierType::Url {
          dependencies.insert(
            (&**placeholder).into(),
            Resolution::String(Cow::Borrowed(&dep.specifier)),
          );
        } else {
          dependencies.insert(
            (&**placeholder).into(),
            Resolution::External(external_specifier(&dep.specifier, &asset.target)),
          );
        }
      }
      BundleGraphDependencyResolution::Bundle {
        bundle_index,
        asset_index,
      } => {
        let resolved_bundle = &bundle_graph.bundles[bundle_index as usize];

        if asset.target.flags.contains(EnvironmentFlags::IS_LIBRARY) {
          let bundle = bundle.expect("Bundle must be provided for library builds");
          if dep.bundle_behavior == BundleBehavior::Inline
            || resolved_bundle.bundle_behavior == BundleBehavior::Inline
          {
            let Some(get_inline_bundle_content) = get_inline_bundle_content else {
              return Err(
                Diagnostic::from_message(
                  "Inline bundle content is only available when packaging a library".into(),
                )
                .into(),
              );
            };
            let content = get_inline_bundle_content(bundle_index as usize).unwrap();
            let resolution = match dep.import_type {
              ImportType::Bytes => Resolution::Bytes(content.read()?),
              ImportType::StyleSheet => {
                Resolution::StyleSheet(Cow::Owned(content.read_string()?.into_owned()))
              }
              _ => Resolution::String(Cow::Owned(content.read_string()?.into_owned())),
            };
            dependencies.insert((&**placeholder).into(), resolution);
          } else if dep.specifier_type == SpecifierType::Url || dep.import_type == ImportType::Url {
            let mut url = resolved_bundle.relative_url(bundle).unwrap();
            url.push_str(dep.url_suffix().unwrap_or_default());
            dependencies.insert((&**placeholder).into(), Resolution::String(url.into()));
          } else {
            if resolved_bundle.ty != AssetType::Js {
              let asset = &bundle_graph.asset_graph.asset(asset_index);
              let mut exports = Vec::new();
              for exp in &asset.symbols.exports {
                if !exp.requested {
                  continue;
                }

                if let Some(value) = resolve_css_module_export(
                  &bundle_graph.asset_graph,
                  asset_index,
                  exp.exported.as_str(),
                ) {
                  exports.push((exp.exported.as_str(), value));
                }
              }

              if !exports.is_empty() {
                dependencies.insert(
                  (&**placeholder).into(),
                  Resolution::CssModule(
                    resolved_bundle.relative_specifier(bundle).unwrap(),
                    exports,
                  ),
                );
                continue;
              }
            }
            dependencies.insert(
              (&**placeholder).into(),
              Resolution::External(resolved_bundle.relative_specifier(bundle).unwrap().into()),
            );
          }
        } else {
          let is_lazy_dynamic_import = is_async_bundle_dependency(dep, resolved_bundle);
          let is_inline = is_inline_bundle_dependency(dep, resolved_bundle);
          // TODO: this is wrong. It should be if the _target_ module is CJS. But this breaks some dynamic_import tests. Would be a behavior change.
          // Interop returns the exports of a module with the `__esModule` flag as they are.
          let needs_esm_interop = is_lazy_dynamic_import
            && !is_inline
            && asset.flags.contains(AssetFlags::IS_ESM)
            && !flagged(asset_index);

          let inline_type = InlineType::from(dep.import_type);
          let resolution = if is_inline {
            additional_assets.insert(SyntheticAsset::Bundle {
              bundle: bundle_index,
              kind: BundleShim::Inline(inline_type),
            });
            Resolution::Asset(
              BundleShim::Inline(inline_type)
                .id(bundle_index, bundle_graph)
                .into(),
            )
          } else if is_lazy_dynamic_import {
            additional_assets.insert(SyntheticAsset::Bundle {
              bundle: bundle_index,
              kind: BundleShim::Async(asset_index),
            });
            if bundle_graph.is_async_asset(asset_index) {
              additional_assets.insert(SyntheticAsset::AsyncEvaluator);
            }
            if needs_esm_interop {
              additional_assets.insert(SyntheticAsset::Bundle {
                bundle: bundle_index,
                kind: BundleShim::AsyncInterop(asset_index),
              });
              Resolution::Asset(
                BundleShim::AsyncInterop(asset_index)
                  .id(bundle_index, bundle_graph)
                  .into(),
              )
            } else {
              Resolution::Asset(
                BundleShim::Async(asset_index)
                  .id(bundle_index, bundle_graph)
                  .into(),
              )
            }
          } else if is_sync_bundle_dependency(dep, resolved_bundle) {
            additional_assets.insert(SyntheticAsset::Bundle {
              bundle: bundle_index,
              kind: BundleShim::Sync,
            });
            Resolution::Asset(BundleShim::Sync.id(bundle_index, bundle_graph).into())
          } else {
            // `new URL('./file.txt', import.meta.url)` is how a server refers to a file it reads or
            // runs itself. Others, e.g. `url:` imports and links in MDX, are for browsers to load.
            let shim =
              if dep.flags.contains(DependencyFlags::FILE_URL) && has_file_urls(&asset.target) {
                BundleShim::FileUrl
              } else {
                BundleShim::Url
              };
            additional_assets.insert(SyntheticAsset::Bundle {
              bundle: bundle_index,
              kind: shim,
            });
            Resolution::Asset(shim.id(bundle_index, bundle_graph).into())
          };
          dependencies.insert((&**placeholder).into(), resolution);
        }
      }
      BundleGraphDependencyResolution::Internalized(asset_index) => {
        // Match the async loader's interop policy even when ESM and CommonJS
        // importers share the same internalized target.
        let resolution = if asset.flags.contains(AssetFlags::IS_ESM) && !flagged(asset_index) {
          let shim = SyntheticAsset::InternalizedInterop(asset_index);
          let id = shim.id(bundle_graph, project_root);
          additional_assets.insert(shim);
          Resolution::Asset(id.into())
        } else if bundle_graph.is_async_asset(asset_index) {
          // The synthetic module knows how to evaluate an async module; the inlined form doesn't.
          Resolution::Asset(
            SyntheticAsset::Internalized(asset_index)
              .id(bundle_graph, project_root)
              .into(),
          )
        } else {
          Resolution::Internalized(bundle_graph.asset_id(asset_index))
        };
        dependencies.insert((&**placeholder).into(), resolution);
        additional_assets.insert(SyntheticAsset::Internalized(asset_index));
        if bundle_graph.is_async_asset(asset_index) {
          additional_assets.insert(SyntheticAsset::AsyncEvaluator);
        }
      }
    }
  }

  Ok(dependencies)
}

/// Whether `importer` may read the `__esModule` flag of what a dependency resolves to: through interop
/// helpers, which its default and namespace imports use, or because it has the exports object.
fn reads_interop_flag(importer: &Asset, dep_index: usize, skips_interop: bool) -> bool {
  if !importer.flags.contains(AssetFlags::IS_ESM)
    || !importer.dependencies[dep_index].is_static_import()
  {
    return true;
  }
  let symbols = &importer.symbols;
  let imports = (symbols.imports.iter()).map(|import| (import.dep_index, &import.symbol));
  let reexports = (symbols.indirect.iter()).map(|export| (export.dep_index, &export.imported));
  let stars = (symbols.star.iter()).map(|star| (star.dep_index, &SymbolName::Namespace));
  imports
    .chain(reexports)
    .chain(stars)
    .any(|(index, name)| match name {
      _ if index as usize != dep_index => false,
      SymbolName::Namespace => true,
      SymbolName::Default => !skips_interop,
      _ => false,
    })
}

/// Whether a module's exports have the `__esModule` flag, which modules converted from ESM define,
/// so the interop helper returns them as they are. Assigning `module.exports` too may replace the
/// flagged object.
pub(crate) fn has_interop_flag(asset: &Asset) -> bool {
  !asset.flags.contains(AssetFlags::HAS_CJS_EXPORTS)
    && asset
      .content
      .downcast_ref::<JsContent>()
      .is_some_and(|content| {
        content
          .used_esm_helpers
          .contains(EsmHelpers::DEFINE_INTEROP_FLAG)
      })
}

/// The ids of the modules `asset` statically imports, in source order, as the runtime's async
/// module evaluator requires them (see `tla-runtime.js`).
pub(super) fn static_import_ids(
  asset: &Asset,
  dependencies: &IndexMap<String, Resolution<'_>>,
) -> Vec<String> {
  let mut ids: Vec<String> = Vec::new();
  let mut push = |id: &str| {
    if !ids.iter().any(|existing| existing == id) {
      ids.push(id.to_string());
    }
  };
  // Bundles with async modules don't number theirs (see `LocalModules::new`).
  let global = |id: &ModuleId| match id {
    ModuleId::Global(id) => id.to_string(),
    ModuleId::Local(_) => unreachable!("async modules' imports are required by global id"),
  };
  for dep in &asset.dependencies {
    if !dep.is_static_import() {
      continue;
    }
    let placeholder = dep.placeholder.as_ref().unwrap_or(&dep.specifier);
    match dependencies.get(&**placeholder) {
      Some(Resolution::Asset(id) | Resolution::EsmAsset(id)) => push(&global(id)),
      Some(Resolution::External(specifier)) => push(specifier),
      Some(Resolution::Symbols(symbols)) => {
        for (_, id, _) in symbols {
          push(&global(id));
        }
      }
      _ => {}
    }
  }
  ids
}

fn assets_in_library_diagnostic(asset: &Asset, dep: &Dependency) -> DiagnosticList {
  let mut diagnostic = Diagnostic::from_message(format!(
    "Cannot import the assets of '{}' in a library: the bundler that builds the library's \
     consumer names its files.",
    dep.specifier
  ));
  diagnostic.origin = Some("@parcel/packager-js".into());
  if let Some(loc) = &dep.loc {
    diagnostic.code_frames.push(CodeFrame {
      url: Some(loc.url.clone()),
      code: None,
      language: Some(asset.ty.clone()),
      code_highlights: vec![CodeHighlight {
        message: None,
        start: loc.start.clone(),
        end: loc.end.clone(),
      }],
    });
  }
  diagnostic.into()
}

fn require_async_module_diagnostic(asset: &Asset, dep: &Dependency) -> DiagnosticList {
  DiagnosticList(vec![Diagnostic {
    origin: Some("@parcel/packager-js".into()),
    message: format!(
      "Cannot require() '{}' because it uses top-level await, or imports a module that does.",
      dep.specifier
    ),
    code_frames: dep
      .loc
      .as_ref()
      .map(|loc| CodeFrame {
        url: Some(loc.url.clone()),
        code: None,
        language: Some(asset.ty.clone()),
        code_highlights: vec![CodeHighlight {
          message: None,
          start: loc.start.clone(),
          end: loc.end.clone(),
        }],
      })
      .into_iter()
      .collect(),
    hints: vec!["Use import or import() instead.".into()],
    severity: DiagnosticSeverity::Error,
    documentation_url: None,
  }])
}
