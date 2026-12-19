use std::{fmt::Write, path::Path};

use parcel_plugin::{
  Asset, BundleGraph, Dependency, Diagnostic, Engines, EntryOptions, Environment, FileKind,
  GenerateDependency, GenerateEntry, LinkDependency, Linked, LinkedCode, Options, OutputFormat,
  Plugin, ResolveResult, Tag, TargetOptions, Version, register_plugin, tag,
};

/// The module listing every page's URL and every server module, which only the complete bundle
/// graph knows.
const PAGES_SPECIFIER: &str = "virtual:pages";

/// Marks a module whose exports are server functions.
static SERVER_MODULE: Tag = tag!("server-module");

/// As a transformer (configured for `*.server.js`), tags each module as a server module.
///
/// As a linker, links two kinds of dependency:
///
/// - Each export of a server module that the importer uses becomes a reference that knows the
///   module's id, and calls the original.
/// - A lazy import of a page resolves to its bundle's URL, and a tag that preloads it.
///
/// As a resolver, it resolves `virtual:pages` as linked, and generates it as a linker: the URLs
/// of the bundles of every page, and the names of the server modules.
///
/// As an entry resolver, it resolves the project directory to the app's client entry, a server
/// entry, which it generates when the project doesn't have its own `server.js`, and a manifest,
/// which it generates as a linker from the bundle graph: the client bundle's name.
struct ServerFunctionLinker;

fn link_error(error: std::fmt::Error) -> Diagnostic {
  Diagnostic::new(error.to_string())
}

impl Plugin for ServerFunctionLinker {
  fn new(_config: &parcel_plugin::Config, _options: &Options) -> Result<Self, Diagnostic> {
    Ok(ServerFunctionLinker)
  }

  fn transform(&self, asset: &mut Asset, _options: &Options) -> Result<(), Diagnostic> {
    if asset.file_path().to_string_lossy().ends_with(".server.js") {
      asset.add_tag(SERVER_MODULE);
    }
    Ok(())
  }

  fn resolve_entry(
    &self,
    path: &Path,
    options: &Options,
  ) -> Result<Option<Vec<EntryOptions>>, Diagnostic> {
    // Through Parcel, so the checks are tracked: creating `server.js` resolves the entries again.
    if !options.file_kind(path).contains(FileKind::DIR) {
      return Ok(None);
    }
    let client = EntryOptions::file(path.join("src/app.js"))
      .target(TargetOptions::new(Environment::Browser).public_url("/static/"));
    let mut node = Engines::default();
    node.node = Some(Version {
      major: 18,
      minor: 0,
    });
    let mut server = EntryOptions::file(path.join("server.js")).target(
      TargetOptions::new(Environment::Node)
        .output_format(OutputFormat::Commonjs)
        .engines(node),
    );
    if !options
      .file_kind(path.join("server.js"))
      .contains(FileKind::FILE)
    {
      server = server.code("module.exports = 'generated server';\n");
    }
    let manifest = EntryOptions::file(path.join("manifest.json"))
      .target(TargetOptions::new(Environment::Node))
      .dist_entry(path.join("dist/manifest.json"))
      .code("app")
      .generated();
    Ok(Some(vec![client, server, manifest]))
  }

  fn resolve(
    &self,
    _dep: &Dependency,
    specifier: &str,
    _pipeline: Option<&str>,
    _options: &Options,
  ) -> Result<ResolveResult, Diagnostic> {
    Ok(if specifier == PAGES_SPECIFIER {
      ResolveResult::Linked
    } else {
      ResolveResult::None
    })
  }

  fn generate_entry(
    &self,
    entry: &GenerateEntry,
    bundle_graph: &BundleGraph,
    _options: &Options,
  ) -> Result<Option<Linked>, Diagnostic> {
    let Some(manifest) = bundle_graph.asset(entry.asset) else {
      return Ok(None);
    };
    if !manifest.file_path().ends_with("manifest.json") {
      return Ok(None);
    }
    let client = (0..bundle_graph.bundle_count()).find(|&index| {
      bundle_graph.bundle(index).is_some_and(|bundle| {
        bundle.asset_type() == "js" && bundle.target().environment() == Environment::Browser
      })
    });
    let mut code = LinkedCode::new();
    write!(code, "{{\"name\": {:?}", manifest.content()?).unwrap();
    if let Some(client) = client {
      code.push_str(", \"client\": ");
      code.bundle_name(client);
    }
    code.push_str("}");
    Ok(Some(Linked::new(code)))
  }

  fn generate(
    &self,
    dependency: &GenerateDependency,
    bundle_graph: &BundleGraph,
    _options: &Options,
  ) -> Result<Option<Linked>, Diagnostic> {
    let is_pages = bundle_graph
      .asset(dependency.importer)
      .is_some_and(|importer| {
        importer
          .dependency(dependency.dependency_index)
          .is_some_and(|dep| dep.specifier() == PAGES_SPECIFIER)
      });
    if !is_pages {
      return Ok(None);
    }
    let mut pages: Vec<_> = (0..bundle_graph.bundle_count())
      .filter_map(|index| {
        let entry = bundle_graph.bundle(index)?.main_entry_asset()?;
        let path = bundle_graph.asset(entry)?.file_path();
        path
          .to_string_lossy()
          .contains("/pages/")
          .then_some((path, index))
      })
      .collect();
    pages.sort();
    let mut code = LinkedCode::new();
    code.push_str("exports.pages = [");
    for (i, (_, bundle)) in pages.into_iter().enumerate() {
      if i > 0 {
        code.push_str(", ");
      }
      code.bundle_url(bundle);
    }
    code.push_str("];\n");

    let mut server_modules: Vec<_> = bundle_graph
      .assets_tagged(SERVER_MODULE)
      .map(|asset| {
        let path = asset.file_path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        name.trim_end_matches(".server.js").to_owned()
      })
      .collect();
    server_modules.sort();
    writeln!(code, "exports.serverModules = {server_modules:?};").map_err(link_error)?;
    Ok(Some(code.into()))
  }

  fn link(
    &self,
    dependency: &LinkDependency,
    bundle_graph: &BundleGraph,
    _options: &Options,
  ) -> Result<Option<Linked>, Diagnostic> {
    let Some(target) = bundle_graph.asset(dependency.target) else {
      return Ok(None);
    };
    let path = target.file_path();
    let path = path.to_string_lossy();

    if target.has_tag(SERVER_MODULE) {
      let mut code = LinkedCode::new();
      for name in bundle_graph.used_exports(dependency.target) {
        let key = format!("{name:?}");
        write!(code, "exports[{key}] = {{id: ").map_err(link_error)?;
        code.asset_id(dependency.target);
        write!(code, ", name: {key}, call: (...args) => ").map_err(link_error)?;
        code.require(dependency.target);
        writeln!(code, "[{key}](...args)}};").map_err(link_error)?;
      }
      return Ok(Some(code.into()));
    }

    if let Some(bundle) = dependency.bundle
      && path.contains("/pages/")
    {
      let mut preload = LinkedCode::new();
      preload
        .push_str("<link rel=\"modulepreload\" href=")
        .bundle_url(bundle)
        .push_str(">");

      let mut code = LinkedCode::new();
      code
        .push_str("module.exports = Promise.resolve({\n  __esModule: true,\n  url: ")
        .bundle_url(bundle)
        .push_str(",\n  preload: ")
        .quote(&preload)
        .push_str(",\n});\n");
      return Ok(Some(code.into()));
    }

    Ok(None)
  }
}

register_plugin!(ServerFunctionLinker);
