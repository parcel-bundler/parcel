use std::fmt::Write;

use parcel_plugin::{
  BundleGraph, Diagnostic, LinkDependency, Linked, LinkedCode, Options, Plugin, register_plugin,
};

/// Links two kinds of dependency:
///
/// - Each export of a `*.server.js` module that the importer uses becomes a reference that knows
///   the module's id, and calls the original.
/// - A lazy import of a page resolves to its bundle's URL, and a tag that preloads it.
struct ServerFunctionLinker;

fn link_error(error: std::fmt::Error) -> Diagnostic {
  Diagnostic::new(error.to_string())
}

impl Plugin for ServerFunctionLinker {
  fn new(_config: &parcel_plugin::Config, _options: &Options) -> Result<Self, Diagnostic> {
    Ok(ServerFunctionLinker)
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

    if path.ends_with(".server.js") {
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
