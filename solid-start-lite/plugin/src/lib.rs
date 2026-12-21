//! solid-start-lite's native Parcel plugin, configured as a transformer, an entry resolver, a
//! resolver and a linker.
//!
//! As a transformer, it compiles Solid JSX with Solid 2's Oxc compiler. Each module is compiled
//! for the environment it's built in: server rendering code in server environments, and DOM code
//! in browsers. Both are hydratable, so pages rendered on the server can be hydrated by the same
//! components compiled for the browser. The output still contains any TypeScript, so
//! `@parcel/transformer-js` runs next in the pipeline.
//!
//! As an entry resolver, it resolves the app's directory to its server entry, built for Node into
//! `dist/server.js`, with its other bundles in `dist/server` and the browser's in `dist/client`:
//! the app's `server.tsx`, or when it doesn't have one, the framework's default
//! (`runtime/server.tsx`), which it generates there.
//!
//! As a resolver, it resolves `framework:routes` to a virtual module next to the importer, tagged
//! [`ROUTES`], which it loads from the files in the `routes` directory there when it's transformed
//! (see [`routes_module`]).
//! `framework:entry-client` is the app's `entry-client.tsx` next to the importer, or the
//! framework's default (`runtime/entry-client.tsx`).
//! `framework:server-functions` and `framework:client-manifest` resolve as linked: modules only
//! the complete bundle graph can say what's in, which the linker generates.
//!
//! Server functions (`"use server"`) go through Solid's directives pass first: on the server it
//! registers each function by id, and in browsers it replaces each with a proxy that calls the
//! server. The transformer tags each such module [`SERVER_FUNCTIONS`]. The server registers them
//! all by importing `framework:server-functions`, which the linker generates as a module
//! requiring every tagged module.

use std::borrow::Cow;
use std::path::{Component, Path};

use oxc_sourcemap::{SourceMap, Token};

use parcel_plugin::{
  Asset, AssetFlags, AssetRef, BuildMode, BundleGraph, BundleGraphDependencyResolution, Config,
  Dependency, DependencyOptions, Diagnostic, EntryOptions, Environment, FileKind,
  GenerateDependency, ImportType, Linked, LinkedCode, Options, OutputFormat, Plugin, ResolveResult,
  Tag, TargetOptions, register_plugin, tag,
};
use solidjs_compiler::{
  CompileOptions, Generate, TransformDirectivesOptions, TransformRefreshOptions, compile,
  transform_directives, transform_refresh,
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
/// The specifier the platform's server entry imports the app's request handler as.
const SERVER_SPECIFIER: &str = "framework:server";
/// The specifier for the app root, used in both the server and client.
const APP_SPECIFIER: &str = "framework:app";
/// The name of the module the resolver generates for `framework:routes`.
const ROUTES_MODULE_NAME: &str = "framework-routes.js";
/// The specifier the server imports the browser entry as.
const ENTRY_CLIENT_SPECIFIER: &str = "framework:entry-client";
/// The specifier the server imports to register every server function.
const SERVER_FUNCTIONS_SPECIFIER: &str = "framework:server-functions";

/// Modules the directives pass registered server functions in.
static SERVER_FUNCTIONS: Tag = tag!("server-functions");
/// The modules the resolver generates for `framework:routes`.
static ROUTES: Tag = tag!("routes");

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

  /// Resolves the app's directory to the server entry for the platform the app is deployed to: its
  /// preset, `SOLID_START_LITE_PRESET` (`node` by default, or `cloudflare`). Each serves the
  /// browser's files, and passes other requests to the app's handler, `framework:server`.
  fn resolve_entry(
    &self,
    path: &Path,
    options: &Options,
  ) -> Result<Option<Vec<EntryOptions>>, Diagnostic> {
    if path != options.project_root() {
      return Ok(None);
    }
    let preset = options.env("SOLID_START_LITE_PRESET");
    let dist = options.dist_dir().unwrap_or_else(|| path.join("dist"));
    let entry = match preset.as_deref().unwrap_or("node") {
      // `dist/server.js`, with the browser's files in `dist/client`. It serves pages pre-rendered
      // by a production build, but not by an earlier build in development.
      "node" => EntryOptions::file(path.join("framework-node.ts"))
        .code(include_str!("../runtime/node.ts"))
        .dist_entry(dist.join("server.js"))
        .target(
          TargetOptions::new(Environment::Node)
            .include_node_modules(true)
            .define(
              "__SOLID_START_LITE_DEV__",
              (options.mode() == BuildMode::Development).to_string(),
            ),
        ),
      // `dist/worker.js`, with the browser's files in `dist/client`, which Cloudflare serves from
      // the site's root (see `wrangler.jsonc`).
      "cloudflare" => EntryOptions::file(path.join("framework-cloudflare.ts"))
        .code(include_str!("../runtime/cloudflare.ts"))
        .dist_entry(dist.join("worker.js"))
        .target(
          TargetOptions::new(Environment::Node)
            .include_node_modules(true)
            .output_format(OutputFormat::Esmodule)
            .environment_target(
              TargetOptions::new(Environment::Browser)
                .dist_dir(dist.join("client"))
                .public_url("/"),
            ),
        ),
      preset => {
        return Err(Diagnostic::new(format!(
          "Unknown SOLID_START_LITE_PRESET {preset:?}: expected \"node\" or \"cloudflare\""
        )));
      }
    };
    Ok(Some(vec![entry]))
  }

  fn transform(&self, asset: &mut Asset, options: &Options) -> Result<(), Diagnostic> {
    let file_path = asset.file_path();
    let filename = file_path.to_string_lossy().into_owned();
    let server = is_server(asset.target().environment());
    let dev = options.mode() == BuildMode::Development;
    let is_jsx = matches!(
      file_path.extension().and_then(|ext| ext.to_str()),
      Some("jsx" | "tsx")
    );
    let source = asset.content()?;
    if !is_jsx && !source.contains("use server") {
      return Ok(());
    }

    // Each pass runs on the last one's output, with a map to it. The maps are composed when the
    // passes are done, so the result still maps to the authored code.
    let mut passes = Passes::new(source);

    // Server functions first, on the authored code. Ids hash the path relative to the project
    // root, so the server and browser builds agree on them.
    if passes.code.contains("use server") {
      let result = transform_directives(
        passes.code.clone(),
        Some(TransformDirectivesOptions {
          filename: Some(filename.clone()),
          root: Some(options.project_root().to_string_lossy().into_owned()),
          mode: Some(if server { "server" } else { "client" }.into()),
          env: Some(if dev { "development" } else { "production" }.into()),
          source_map: Some(true),
          ..Default::default()
        }),
      )
      .map_err(|error| Diagnostic::new(error.to_string()))?;
      if result.valid {
        passes.update(result.code, result.map);
        asset.add_tag(SERVER_FUNCTIONS);
        if !server {
          // The server needs the functions browsers call, even when its own code doesn't import
          // them, so the browser build adds the server's copy to the graph, without loading it.
          // The linker registers it on the server (see `server_functions_module`).
          let name = file_path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
          asset.add_dependency(
            DependencyOptions::new(format!("./{name}"))
              .environment(Environment::Node)
              .import_type(ImportType::None),
          )?;
        }
      }
    }

    if !is_jsx {
      return passes.finish(asset);
    }

    let compiled = compile(
      &passes.code,
      &CompileOptions {
        filename: Some(filename.clone()),
        generate: if server { Generate::Ssr } else { Generate::Dom },
        hydratable: true,
        dev,
        source_map: true,
        ..Default::default()
      },
    )
    .map_err(|error| {
      Diagnostic::new(format!(
        "Could not compile {} with Solid: {error}",
        file_path.display()
      ))
    })?;
    passes.update(compiled.code, compiled.source_map);

    // Hot reloading in browsers: components register with Solid's refresh runtime, which patches
    // the ones on the page when their module is updated. Servers render each request from
    // scratch, so they only need the new modules (see the server entry).
    let in_project = asset.flags().contains(AssetFlags::IS_SOURCE);
    if options.hmr() && !server && in_project {
      let refreshed = transform_refresh(
        passes.code.clone(),
        Some(TransformRefreshOptions {
          filename: Some(filename),
          // `module.hot`, which Parcel provides.
          bundler: Some("standard".into()),
          import_source: Some("solid-js/refresh".into()),
          jsx: Some(false),
          source_map: Some(true),
          ..Default::default()
        }),
      )
      .map_err(|error| Diagnostic::new(error.to_string()))?;
      if refreshed.code != passes.code {
        passes.update(refreshed.code, refreshed.map);
      }
    }
    passes.finish(asset)
  }

  /// Resolves `framework:routes` to a virtual module in the importer's directory, which `load`
  /// generates from the routes there.
  /// `framework:entry-client` is the importer's `entry-client.tsx`, or the framework's default. `framework:client` is
  /// the framework's browser runtime, `runtime/client.js`. `framework:server-functions` and
  /// `framework:client-manifest` are linked (see `generate`).
  fn resolve(
    &self,
    dep: &Dependency,
    specifier: &str,
    _pipeline: Option<&str>,
    options: &Options,
  ) -> Result<ResolveResult, Diagnostic> {
    let dir = || match dep
      .resolve_from()
      .and_then(|from| from.parent().map(Path::to_path_buf))
    {
      Some(dir) => Ok(dir),
      None => Err(Diagnostic::new(format!(
        "{specifier} must be imported from a file"
      ))),
    };

    match specifier {
      SERVER_FUNCTIONS_SPECIFIER | CLIENT_MANIFEST_SPECIFIER => Ok(ResolveResult::Linked),
      ROUTE_FLAGS_SPECIFIER => {
        let dir = options.project_root();
        Ok(
          ResolveResult::file(dir.join("filesystem-routing-flags.js"))
            .with_code("export const serverRoutes = false;\n"),
        )
      }
      ENTRY_CLIENT_SPECIFIER => {
        let path = dir()?.join("entry-client.tsx");
        Ok(if options.file_kind(&path).contains(FileKind::FILE) {
          ResolveResult::file(path)
        } else {
          ResolveResult::file(path).with_code(include_str!("../runtime/entry-client.tsx"))
        })
      }
      SERVER_SPECIFIER => {
        let path = dir()?.join("server.tsx");
        Ok(if options.file_kind(&path).contains(FileKind::FILE) {
          ResolveResult::file(path)
        } else {
          ResolveResult::file(path).with_code(include_str!("../runtime/server.tsx"))
        })
      }
      APP_SPECIFIER => {
        let path = dir()?.join("app.tsx");
        Ok(if options.file_kind(&path).contains(FileKind::FILE) {
          ResolveResult::file(path)
        } else {
          ResolveResult::file(path).with_code(include_str!("../runtime/app.tsx"))
        })
      }
      CLIENT_SPECIFIER => {
        // Next to the importer, so its own `framework:` imports resolve from the same directory.
        Ok(
          ResolveResult::file(dir()?.join("framework-client.js"))
            .with_code(include_str!("../runtime/client.js")),
        )
      }
      // In the importer's directory, where its imports resolve from. `load` generates it, so the
      // file need not exist.
      ROUTES_SPECIFIER => Ok(ResolveResult::load(dir()?.join(ROUTES_MODULE_NAME)).with_tag(ROUTES)),
      _ => Ok(ResolveResult::None),
    }
  }

  /// Generates `framework:routes`, the only module `resolve` resolves with [`ResolveResult::load`],
  /// from the route files in the `routes` directory next to it. Parcel tracks the glob, so adding or
  /// removing a route file loads it again, without resolving or transforming its importers again.
  fn load(&self, asset: &mut Asset, options: &Options) -> Result<(), Diagnostic> {
    let file_path = asset.file_path();
    let routes_dir = file_path
      .parent()
      .ok_or_else(|| Diagnostic::new("The routes module has no directory"))?
      .join("routes");
    let files = options
      .glob(routes_dir.join("**/*.{js,jsx,ts,tsx}"))
      .map_err(|error| Diagnostic::new(format!("Could not list the routes: {error}")))?;
    asset.set_content(routes_module(&routes_dir, &files));
    Ok(())
  }

  /// Generates `framework:server-functions` and `framework:client-manifest`.
  fn generate(
    &self,
    dependency: &GenerateDependency,
    bundle_graph: &BundleGraph,
    _options: &Options,
  ) -> Result<Option<Linked>, Diagnostic> {
    let Some(importer) = bundle_graph.asset(dependency.importer) else {
      return Ok(None);
    };
    let Some(specifier) = importer
      .dependency(dependency.dependency_index)
      .map(|dep| dep.specifier())
    else {
      return Ok(None);
    };
    Ok(match specifier.as_str() {
      SERVER_FUNCTIONS_SPECIFIER => Some(server_functions_module(&importer, bundle_graph)),
      CLIENT_MANIFEST_SPECIFIER => Some(client_manifest_module(bundle_graph)?),
      _ => None,
    })
  }
}

/// Replaces `asset`'s content, `code`, with the output of a pass over it, and `map` from the output
/// to it, which Parcel composes with the asset's map.
/// The code from each of Solid's compiler passes over a module, with the maps from each pass's
/// output to its input. Solid runs each pass on its own syntax tree, so their maps compose into one
/// for Parcel, as the Vite plugin does with `@ampproject/remapping`.
struct Passes {
  code: String,
  changed: bool,
  /// `None` once a pass changed the code without a map, so the earlier maps no longer apply.
  maps: Option<Vec<String>>,
}

impl Passes {
  fn new(code: String) -> Self {
    Passes {
      code,
      changed: false,
      maps: Some(Vec::new()),
    }
  }

  fn update(&mut self, code: String, map: Option<String>) {
    self.code = code;
    self.changed = true;
    match (&mut self.maps, map) {
      (Some(maps), Some(map)) => maps.push(map),
      (maps, _) => *maps = None,
    }
  }

  /// Sets the asset's content to the last pass's code, with a map to the authored code, composed
  /// through any map the asset already had.
  fn finish(self, asset: &mut Asset) -> Result<(), Diagnostic> {
    if !self.changed {
      return Ok(());
    }
    let Some(maps) = self.maps else {
      asset.set_content(&self.code);
      return Ok(());
    };
    let map = maps
      .into_iter()
      .try_fold(asset.source_map(), |input, map| match input {
        Some(input) => compose_maps(&map, &input).map(Some),
        None => Ok(Some(map)),
      })?;
    match map {
      Some(map) => asset.set_content_with_map(&self.code, map),
      None => asset.set_content(&self.code),
    }
    Ok(())
  }
}

/// Composes `map`, from some code to the code `input` maps, with `input`: one map from that code to
/// `input`'s sources, keeping its `sourceRoot`. Every mapping in `map` is taken to point into the
/// code `input` maps, whatever it calls its source, as each pass names the module's file. Mappings
/// with no counterpart in `input` are dropped.
fn compose_maps(map: &str, input: &str) -> Result<String, Diagnostic> {
  let read = |error: oxc_sourcemap::Error| {
    Diagnostic::new(format!(
      "Could not read a source map from Solid's compiler: {error:?}"
    ))
  };
  let map = SourceMap::from_json_string(map).map_err(read)?;
  let input = SourceMap::from_json_string(input).map_err(read)?;
  let lookup = input.generate_lookup_table();
  // `input`'s names come first, so its ids carry over, followed by `map`'s.
  let names_offset = input.get_names().len() as u32;
  let tokens = map
    .get_tokens()
    .filter_map(|token| {
      let (line, col) = (token.get_dst_line(), token.get_dst_col());
      if token.get_source_id().is_none() {
        return Some(Token::new(line, col, 0, 0, None, None));
      }
      let found = input.lookup_token(&lookup, token.get_src_line(), token.get_src_col())?;
      found.get_source_id()?;
      let name = found
        .get_name_id()
        .or(token.get_name_id().map(|id| id + names_offset));
      Some(Token::new(
        line,
        col,
        found.get_src_line(),
        found.get_src_col(),
        found.get_source_id(),
        name,
      ))
    })
    .collect();
  let composed = SourceMap::new(
    None,
    input
      .get_names()
      .chain(map.get_names())
      .map(Cow::Borrowed)
      .collect(),
    input.get_source_root().map(Cow::Borrowed),
    input.get_sources().map(Cow::Borrowed).collect(),
    input
      .get_source_contents()
      .map(|content| content.map(Cow::Borrowed))
      .collect(),
    tokens,
    None,
  );
  Ok(composed.to_json_string())
}

/// The module generated for `importer`'s `framework:server-functions`: it requires every module
/// in the importer's environment tagged [`SERVER_FUNCTIONS`], so they're registered when the
/// server starts, before any request calls them.
fn server_functions_module(importer: &AssetRef, bundle_graph: &BundleGraph) -> Linked {
  let environment = importer.target().environment();
  let mut code = LinkedCode::new();
  for asset in bundle_graph.assets_tagged(SERVER_FUNCTIONS) {
    if asset.target().environment() == environment {
      code.require(asset.index()).push_str(";\n");
    }
  }
  code.into()
}

/// The module generated for `framework:client-manifest`: `exports.assets`, mapping each route's
/// `src` in the browser's `framework:routes` ([`ROUTES`]) to the URLs of the scripts and
/// stylesheets that load it there.
/// The server hands it to Solid as the SSR asset manifest, which lazy components need to render
/// and hydrate (Solid preloads them for the browser, and hydration claims them).
fn client_manifest_module(bundle_graph: &BundleGraph) -> Result<Linked, Diagnostic> {
  let mut code = LinkedCode::new();
  code.push_str("exports.assets = {\n");
  for routes in bundle_graph.assets_tagged(ROUTES) {
    let environment = routes.target().environment();
    if is_server(environment) {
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
  Ok(code.into())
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

  #[test]
  fn pass_maps_compose_to_the_authored_code() {
    // The authored code: line 1 calls `foo`, from `src/a.ts`.
    let input = r#"{"version":3,"sourceRoot":"src/","sources":["a.ts"],"names":["foo"],"mappings":"AAAAA;AACA"}"#;
    // A pass moves each line down one, naming its input after the module. Its last line maps to a
    // line the input has no mapping for, so it's dropped.
    let map = r#"{"version":3,"sources":["/app/a.ts"],"names":[],"mappings":";AAAA;AACA;AAEA"}"#;
    let composed: serde_json::Value =
      serde_json::from_str(&compose_maps(map, input).unwrap()).unwrap();
    assert_eq!(composed["sources"], serde_json::json!(["a.ts"]));
    assert_eq!(composed["sourceRoot"], "src/");
    assert_eq!(composed["names"], serde_json::json!(["foo"]));
    assert_eq!(composed["mappings"], ";AAAAA;AACA");
  }
}
