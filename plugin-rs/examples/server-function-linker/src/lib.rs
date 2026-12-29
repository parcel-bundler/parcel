use std::{collections::BTreeMap, fmt::Write, path::Path};

use parcel_plugin::{
  Asset, BuiltEntry, BundleGraph, Dependency, Diagnostic, Engines, EntryOptions, Environment,
  FileKind, GenerateDependency, GeneratedCode, GeneratedModule, LinkDependency, Options,
  OutputFile, OutputFormat, Plugin, ResolveResult, Tag, TargetOptions, Version, register_plugin,
  tag,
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
/// As a resolver, it resolves `virtual:pages` as generated, and generates it: the URLs
/// of the bundles of every page, and the names of the server modules.
///
/// As an entry resolver, it resolves the project directory to the app's client entry, and a server
/// entry, which it generates when the project doesn't have its own `server.js`.
struct ServerFunctionLinker;

/// Whether the module at `path` is a page: it's in a `pages` directory.
fn is_page(path: &Path) -> bool {
  path.iter().any(|name| name == "pages")
}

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
    Ok(Some(vec![client, server]))
  }

  fn generate_outputs(
    &self,
    entries: &[BuiltEntry],
    bundle_graph: &BundleGraph,
    _options: &Options,
  ) -> Result<Vec<OutputFile>, Diagnostic> {
    // A deployment manifest naming the client's bundle, written once bundles have their final
    // names.
    // `resolve_entry` returns the client's entry first.
    let Some(client) = (entries.first()).and_then(|entry| bundle_graph.bundle(entry.bundle)) else {
      return Ok(Vec::new());
    };
    let name = client
      .name()
      .ok_or_else(|| Diagnostic::new("the client bundle has no name"))?;
    Ok(vec![OutputFile::new(
      client.target().dist_dir().join("manifest.json"),
      format!(r#"{{"name": "app", "client": {name:?}}}"#),
    )])
  }

  fn resolve(
    &self,
    _dep: &Dependency,
    specifier: &str,
    _pipeline: Option<&str>,
    _options: &Options,
  ) -> Result<ResolveResult, Diagnostic> {
    Ok(if specifier == PAGES_SPECIFIER {
      ResolveResult::Generated
    } else {
      ResolveResult::None
    })
  }

  /// Generates `virtual:pages`, the only module `resolve` resolves as generated.
  fn generate(
    &self,
    _dependency: &GenerateDependency,
    bundle_graph: &BundleGraph,
    _options: &Options,
  ) -> Result<Option<GeneratedModule>, Diagnostic> {
    let mut pages: Vec<_> = (0..bundle_graph.bundle_count())
      .filter_map(|index| {
        let entry = bundle_graph.bundle(index)?.main_entry_asset()?;
        let path = bundle_graph.asset(entry)?.file_path();
        is_page(&path).then_some((path, index))
      })
      .collect();
    pages.sort();
    let mut code = GeneratedCode::new();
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
  ) -> Result<Option<GeneratedModule>, Diagnostic> {
    let symbols = bundle_graph.dependency_symbols(dependency.importer, dependency.dependency_index);
    let is_server_function =
      |asset| (bundle_graph.asset(asset)).is_some_and(|asset| asset.has_tag(SERVER_MODULE));
    if (symbols.iter().flat_map(|symbol| &symbol.resolved))
      .any(|(asset, _)| is_server_function(*asset))
    {
      let mut exports = BTreeMap::new();
      for symbol in symbols {
        let Some((asset, name)) = symbol.resolved else {
          continue;
        };
        let mut code = GeneratedCode::new();
        if is_server_function(asset) {
          code.push_str("{id: ").asset_id(asset);
          write!(code, ", name: {name:?}, call: (...args) => ").map_err(link_error)?;
          code.import_symbol(asset, &name).push_str("(...args)}");
        } else {
          // The rest of a module that re-exports server functions.
          code.import_symbol(asset, &name);
        }
        exports.insert(symbol.name, code);
      }
      return Ok(Some(GeneratedModule::from_exports(exports)));
    }

    let target = (bundle_graph)
      .dependency_resolution(dependency.importer, dependency.dependency_index)
      .asset()
      .and_then(|asset| bundle_graph.asset(asset));
    if let Some(bundle) = dependency.bundle
      && target.is_some_and(|target| is_page(&target.file_path()))
    {
      let mut preload = GeneratedCode::new();
      preload
        .push_str("<link rel=\"modulepreload\" href=")
        .bundle_url(bundle)
        .push_str(">");

      let mut code = GeneratedCode::new();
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
