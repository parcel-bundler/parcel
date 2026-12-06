//! solid-start-lite's native Parcel plugin, configured as both a transformer and a linker.
//!
//! As a transformer, it compiles Solid JSX with Solid 2's Oxc compiler. Each module is compiled
//! for the environment it's built in: server rendering code in server environments, and DOM code
//! in browsers. Both are hydratable, so pages rendered on the server can be hydrated by the same
//! components compiled for the browser. The output still contains any TypeScript, so
//! `@parcel/transformer-js` runs next in the pipeline.
//!
//! As a linker, it resolves server code's imports of browser code (`with {env: 'browser'}`) to
//! what the server needs to load that code in a page: the URLs of its scripts and stylesheets.
//!
//! As a resolver, it resolves `framework:routes` to a module it generates from the files in the
//! `routes` directory next to the importer (see [`routes_module`]).
//!
//! Server functions (`"use server"`) go through Solid's directives pass first: on the server it
//! registers each function by id, and in browsers it replaces each with a proxy that calls the
//! server. The server registers them all by importing `framework:server-functions`, which the
//! linker turns into a module requiring every module with server functions.

use std::path::{Component, Path};

use parcel_plugin::{
  Asset, AssetRef, BuildMode, BundleGraph, BundleGraphDependencyResolution, Config, Dependency, Diagnostic, Environment,
  LinkDependency, Linked, LinkedCode, Options, Plugin, ResolveResult, register_plugin,
};
use solidjs_compiler::{
  CompileOptions, Generate, TransformDirectivesOptions, compile, transform_directives,
};

/// The specifier the framework's entries import the routes as.
const ROUTES_SPECIFIER: &str = "framework:routes";
/// Facts about the routes that `filesystem-routing` expects its bundler integration to provide.
/// The router reads it to leave out support for pages that are server functions, which these
/// routes never are.
const ROUTE_FLAGS_SPECIFIER: &str = "filesystem-routing/flags";
/// The specifier the server imports the browser's route assets from, for Solid's SSR asset manifest.
const CLIENT_MANIFEST_SPECIFIER: &str = "framework:client-manifest";
/// The specifier the browser's entry imports the framework's client runtime from.
const CLIENT_SPECIFIER: &str = "framework:client";
/// The name of the module the resolver generates for `framework:routes`.
const ROUTES_MODULE_NAME: &str = "framework-routes.js";
/// The specifier the server imports to register every server function.
const SERVER_FUNCTIONS_SPECIFIER: &str = "framework:server-functions";
/// The runtime the directives pass imports `registerServerReference` and `createServerReference`
/// from, which marks the modules it transformed.
const SERVER_FUNCTIONS_RUNTIME: &str = "@solidjs/web/server-functions";

struct SolidTransformer;

/// Whether code in `environment` runs on a server, where Solid renders to strings.
fn is_server(environment: Environment) -> bool {
  matches!(
    environment,
    Environment::Node | Environment::ElectronMain | Environment::ReactServer
  )
}

impl Plugin for SolidTransformer {
  fn new(_config: &Config, _options: &Options) -> Result<Self, Diagnostic> {
    Ok(SolidTransformer)
  }

  fn transform(&self, asset: &mut Asset, options: &Options) -> Result<(), Diagnostic> {
    let mut source = asset.content()?;
    let file_path = asset.file_path();
    let server = is_server(asset.target().environment());
    let dev = options.mode() == BuildMode::Development;

    // Server functions first, on the authored code. Ids hash the path relative to the project
    // root, so the server and browser builds agree on them.
    let mut has_server_functions = false;
    if source.contains("use server") {
      let result = transform_directives(
        source.clone(),
        Some(TransformDirectivesOptions {
          filename: Some(file_path.to_string_lossy().into_owned()),
          root: Some(options.project_root().to_string_lossy().into_owned()),
          mode: Some(if server { "server" } else { "client" }.into()),
          env: Some(if dev { "development" } else { "production" }.into()),
          ..Default::default()
        }),
      )
      .map_err(|error| Diagnostic::new(error.to_string()))?;
      if result.valid {
        source = result.code;
        has_server_functions = true;
        if !server {
          // The server needs the functions browsers call, even when its own code doesn't import
          // them, so the browser build imports the server's copy too. The linker registers it on
          // the server (see `server_functions_module`), and links this import to nothing.
          let name = file_path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
          source.push_str(&format!(
            "\nimport {} with {{env: \"node\"}};\n",
            js_string(&format!("./{name}"))
          ));
        }
      }
    }

    let is_jsx = matches!(
      file_path.extension().and_then(|ext| ext.to_str()),
      Some("jsx" | "tsx")
    );
    if !is_jsx {
      if has_server_functions {
        asset.set_content(&source);
      }
      return Ok(());
    }

    let generate = if server { Generate::Ssr } else { Generate::Dom };
    let compiled = compile(
      &source,
      &CompileOptions {
        filename: Some(file_path.to_string_lossy().into_owned()),
        generate,
        hydratable: true,
        dev,
        // A map of the directives pass's output would describe that rather than the authored
        // code, so modules with server functions have none for now.
        source_map: !has_server_functions,
        ..Default::default()
      },
    )
    .map_err(|error| {
      Diagnostic::new(format!(
        "Could not compile {} with Solid: {error}",
        file_path.display()
      ))
    })?;

    match compiled.source_map {
      Some(map) => asset.set_content_with_map(&compiled.code, map),
      None => asset.set_content(&compiled.code),
    }
    Ok(())
  }

  /// Resolves `framework:routes` to the routes in the importer's `routes` directory. Parcel
  /// tracks the glob, so adding or removing a route file resolves it again. `framework:client` is
  /// the framework's browser runtime, `runtime/client.js`.
  fn resolve(
    &self,
    dep: &Dependency,
    specifier: &str,
    _pipeline: Option<&str>,
    options: &Options,
  ) -> Result<ResolveResult, Diagnostic> {
    if specifier == ROUTE_FLAGS_SPECIFIER {
      let dir = options.project_root();
      return Ok(
        ResolveResult::file(dir.join("filesystem-routing-flags.js"))
          .with_code("export const serverRoutes = false;\n"),
      );
    }
    if specifier != ROUTES_SPECIFIER
      && specifier != SERVER_FUNCTIONS_SPECIFIER
      && specifier != CLIENT_MANIFEST_SPECIFIER
      && specifier != CLIENT_SPECIFIER
    {
      return Ok(ResolveResult::None);
    }
    let Some(dir) = dep
      .resolve_from()
      .and_then(|from| from.parent().map(Path::to_path_buf))
    else {
      return Err(Diagnostic::new(format!(
        "{specifier} must be imported from a file"
      )));
    };
    if specifier == CLIENT_SPECIFIER {
      // Next to the importer, so its own `framework:` imports resolve from the same directory.
      return Ok(
        ResolveResult::file(dir.join("framework-client.js"))
          .with_code(include_str!("../runtime/client.js")),
      );
    }
    if specifier == SERVER_FUNCTIONS_SPECIFIER || specifier == CLIENT_MANIFEST_SPECIFIER {
      // Placeholders: the linker replaces them once the bundle graph is complete.
      let name = specifier.replace(':', "-");
      return Ok(ResolveResult::file(dir.join(format!("{name}.js"))).with_code("export {};\n"));
    }
    let routes_dir = dir.join("routes");
    let files = options
      .glob(routes_dir.join("**/*.{js,jsx,ts,tsx}"))
      .map_err(|error| Diagnostic::new(format!("Could not list the routes: {error}")))?;
    let code = routes_module(&routes_dir, &files);
    // Named after the importer's directory, where its imports resolve from. Parcel never reads
    // the file, so it need not exist.
    Ok(ResolveResult::file(dir.join(ROUTES_MODULE_NAME)).with_code(code))
  }

  /// Links a server's import of browser code to a module exporting the URLs that load it in a
  /// page: `scripts`, the entry bundle to run, `preloads`, the other scripts it loads, and
  /// `styles`, its stylesheets in cascade order.
  fn link(
    &self,
    dependency: &LinkDependency,
    bundle_graph: &BundleGraph,
    _options: &Options,
  ) -> Result<Option<Linked>, Diagnostic> {
    if let Some(importer) = bundle_graph.asset(dependency.importer)
      && importer
        .dependency(dependency.dependency_index)
        .is_some_and(|dep| dep.specifier() == SERVER_FUNCTIONS_SPECIFIER)
    {
      return Ok(Some(server_functions_module(&importer, bundle_graph)));
    }
    if let Some(importer) = bundle_graph.asset(dependency.importer)
      && importer
        .dependency(dependency.dependency_index)
        .is_some_and(|dep| dep.specifier() == CLIENT_MANIFEST_SPECIFIER)
    {
      return Ok(Some(client_manifest_module(bundle_graph)));
    }

    // A browser module's import of its own server functions (see `transform`).
    if let (Some(importer), Some(target)) = (
      bundle_graph.asset(dependency.importer),
      bundle_graph.asset(dependency.target),
    ) && !is_server(importer.target().environment())
      && is_server(target.target().environment())
      && importer.file_path() == target.file_path()
    {
      return Ok(Some(LinkedCode::new().into()));
    }

    let (Some(importer), Some(target), Some(entry)) = (
      bundle_graph.asset(dependency.importer),
      bundle_graph.asset(dependency.target),
      dependency.bundle,
    ) else {
      return Ok(None);
    };
    if !is_server(importer.target().environment())
      || target.target().environment() != Environment::Browser
    {
      return Ok(None);
    }

    let mut preloads = Vec::new();
    let mut styles = Vec::new();
    for bundle in bundle_graph.referenced_bundles(entry) {
      // Only the browser's bundles: the entry's modules may reference their server copies too.
      let Some(info) = bundle_graph
        .bundle(bundle)
        .filter(|info| info.target().environment() == target.target().environment())
      else {
        continue;
      };
      match info.asset_type().as_str() {
        "js" if bundle != entry => preloads.push(bundle),
        "css" => styles.push(bundle),
        _ => {}
      }
    }

    let mut code = LinkedCode::new();
    code
      .push_str("exports.scripts = [")
      .bundle_url(entry)
      .push_str("];\n");
    url_list(&mut code, "preloads", &preloads);
    url_list(&mut code, "styles", &styles);
    Ok(Some(code.into()))
  }
}

/// The module `framework:server-functions` links to for `importer`: it requires every module in
/// the importer's environment that the directives pass registered server functions in, so they're
/// registered when the server starts, before any request calls them.
fn server_functions_module(importer: &AssetRef, bundle_graph: &BundleGraph) -> Linked {
  let environment = importer.target().environment();
  let mut code = LinkedCode::new();
  for asset in bundle_graph.assets() {
    if asset.target().environment() == environment
      && !asset
        .file_path()
        .components()
        .any(|component| component.as_os_str() == "node_modules")
      && asset
        .dependencies()
        .any(|dep| dep.specifier() == SERVER_FUNCTIONS_RUNTIME)
    {
      code.require(asset.index()).push_str(";\n");
    }
  }
  code.into()
}

/// The module `framework:client-manifest` links to: `exports.assets`, mapping each route's `src` in
/// the browser's `framework:routes` to the URLs of the scripts and stylesheets that load it there.
/// The server hands it to Solid as the SSR asset manifest, which lazy components need to render
/// and hydrate (Solid preloads them for the browser, and hydration claims them).
fn client_manifest_module(bundle_graph: &BundleGraph) -> Linked {
  let mut code = LinkedCode::new();
  code.push_str("exports.assets = {\n");
  for routes in bundle_graph.assets() {
    let environment = routes.target().environment();
    if is_server(environment)
      || routes.file_path().file_name().and_then(|name| name.to_str()) != Some(ROUTES_MODULE_NAME)
    {
      continue;
    }
    for (index, dependency) in routes.dependencies().enumerate() {
      let BundleGraphDependencyResolution::Bundle { bundle_index, .. } =
        bundle_graph.dependency_resolution(routes.index(), index)
      else {
        continue;
      };
      let mut scripts = Vec::new();
      let mut styles = Vec::new();
      for bundle in bundle_graph.referenced_bundles(bundle_index) {
        let Some(info) = bundle_graph
          .bundle(bundle)
          .filter(|info| info.target().environment() == environment)
        else {
          continue;
        };
        match info.asset_type().as_str() {
          "js" => scripts.push(bundle),
          "css" => styles.push(bundle),
          _ => {}
        }
      }
      code
        .push_str("  ")
        .push_str(&js_string(&dependency.specifier()))
        .push_str(": {js: [");
      url_items(&mut code, &scripts);
      code.push_str("], css: [");
      url_items(&mut code, &styles);
      code.push_str("]},\n");
    }
  }
  code.push_str("};\n");
  code.into()
}

/// Appends the URLs of `bundles`, separated by commas.
fn url_items(code: &mut LinkedCode, bundles: &[usize]) {
  for (i, &bundle) in bundles.iter().enumerate() {
    if i > 0 {
      code.push_str(", ");
    }
    code.bundle_url(bundle);
  }
}

/// Appends `exports.<name> = [<url>, ...];` for `bundles`.
fn url_list(code: &mut LinkedCode, name: &str, bundles: &[usize]) {
  code.push_str("exports.").push_str(name).push_str(" = [");
  for (i, &bundle) in bundles.iter().enumerate() {
    if i > 0 {
      code.push_str(", ");
    }
    code.bundle_url(bundle);
  }
  code.push_str("];\n");
}

/// A route's path, as segments: literal text, `:name` for a parameter, and `*name` for the rest of
/// the path. Derived from the route file's path in the routes directory: `index` names its
/// directory, `[name]` a parameter, and `[...name]` the rest.
fn route_pattern(relative: &Path) -> Vec<String> {
  let mut segments: Vec<String> = relative
    .with_extension("")
    .components()
    .filter_map(|component| match component {
      Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
      _ => None,
    })
    .map(
      |segment| match segment.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        Some(name) => match name.strip_prefix("...") {
          Some(rest) => format!("*{rest}"),
          None => format!(":{name}"),
        },
        None => segment,
      },
    )
    .collect();
  if segments.last().is_some_and(|last| last == "index") {
    segments.pop();
  }
  segments
}

/// The order routes are tried in: literal segments before parameters, and parameters before the
/// rest of the path, so `/blog/new` matches `blog/new.tsx` rather than `blog/[slug].tsx`.
/// Compared as a list, a shorter path also comes before a longer one it's a prefix of, so `/`
/// comes before a catch-all that would match it too.
fn route_rank(pattern: &[String]) -> Vec<u8> {
  pattern
    .iter()
    .map(|segment| match segment.as_bytes().first() {
      Some(b'*') => 2,
      Some(b':') => 1,
      _ => 0,
    })
    .collect()
}

/// Generates the `framework:routes` module for `files`, the route files in `routes_dir`. It exports
/// `pageRoutes`, a route manifest in the shape `fileRoutes()` from `@solidjs/router/fs` takes:
/// each route's `path`, and a `$component` its module is imported from dynamically, so in a browser
/// each route is a bundle of its own. Route modules' `route` exports aren't loaded ahead of their
/// components (see the README).
fn routes_module(routes_dir: &Path, files: &[std::path::PathBuf]) -> String {
  let mut routes: Vec<(Vec<String>, String)> = files
    .iter()
    .filter_map(|file| {
      let relative = file.strip_prefix(routes_dir).ok()?;
      let specifier = std::iter::once("./routes".to_owned())
        .chain(
          relative
            .components()
            .map(|component| component.as_os_str().to_string_lossy().into_owned()),
        )
        .collect::<Vec<_>>()
        .join("/");
      Some((route_pattern(relative), specifier))
    })
    .collect();
  // The router ranks routes itself; this only keeps the output stable.
  routes.sort_by_cached_key(|(pattern, _)| (route_rank(pattern), pattern.clone()));

  let mut code = String::from("export const pageRoutes = [\n");
  for (pattern, specifier) in &routes {
    let specifier = js_string(specifier);
    code.push_str(&format!(
      "  {{path: {}, $component: {{src: {specifier}, import: () => import({specifier})}}}},\n",
      js_string(&format!("/{}", pattern.join("/"))),
    ));
  }
  code.push_str("];\n");
  code
}

/// `value` as a JavaScript string literal.
fn js_string(value: &str) -> String {
  let mut quoted = String::with_capacity(value.len() + 2);
  quoted.push('"');
  for ch in value.chars() {
    match ch {
      '"' => quoted.push_str("\\\""),
      '\\' => quoted.push_str("\\\\"),
      '\n' => quoted.push_str("\\n"),
      '\r' => quoted.push_str("\\r"),
      '\u{2028}' => quoted.push_str("\\u2028"),
      '\u{2029}' => quoted.push_str("\\u2029"),
      ch => quoted.push(ch),
    }
  }
  quoted.push('"');
  quoted
}

register_plugin!(SolidTransformer);

#[cfg(test)]
mod tests {
  use super::*;

  /// The "use server" pass is reachable without the compiler's `node` feature.
  #[test]
  fn server_functions_compile() {
    let source = "export async function save(x) {\n  'use server';\n  return x;\n}\n";
    let options = |mode: &str| solidjs_compiler::TransformDirectivesOptions {
      filename: Some("/app/actions.ts".into()),
      root: Some("/app".into()),
      mode: Some(mode.into()),
      ..Default::default()
    };
    let server =
      solidjs_compiler::transform_directives(source.into(), Some(options("server"))).unwrap();
    assert!(server.valid);
    assert!(server.code.contains("registerServerReference"));
    assert_eq!(server.functions[0].name, "save");
    let client =
      solidjs_compiler::transform_directives(source.into(), Some(options("client"))).unwrap();
    assert!(client.code.contains("createServerReference"));
    assert!(client.code.contains(&server.functions[0].id));
  }

  #[test]
  fn patterns_follow_file_names() {
    let pattern = |path: &str| route_pattern(Path::new(path)).join("/");
    assert_eq!(pattern("index.tsx"), "");
    assert_eq!(pattern("about.tsx"), "about");
    assert_eq!(pattern("blog/index.tsx"), "blog");
    assert_eq!(pattern("blog/[slug].tsx"), "blog/:slug");
    assert_eq!(pattern("[...rest].tsx"), "*rest");
  }

  #[test]
  fn literal_routes_come_first() {
    let dir = Path::new("/app/routes");
    let files: Vec<_> = [
      "[...rest].tsx",
      "blog/[slug].tsx",
      "blog/new.tsx",
      "index.tsx",
      "blog/index.tsx",
    ]
    .iter()
    .map(|file| dir.join(file))
    .collect();
    let code = routes_module(dir, &files);
    let order: Vec<_> = code
      .lines()
      .filter_map(|line| line.strip_prefix("  {path: \""))
      .map(|line| line.split('"').next().unwrap())
      .collect();
    assert_eq!(order, ["/", "/blog", "/blog/new", "/blog/:slug", "/*rest"]);
  }
}
