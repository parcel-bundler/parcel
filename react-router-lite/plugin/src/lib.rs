//! react-router-lite's native Parcel plugin, configured as an entry resolver, a resolver and a
//! transformer. The route config is evaluated by the package's JS resolver (`config.mjs`), which
//! generates `framework:server-build` (see the README).
//!
//! As an entry resolver, it resolves the app's directory to its server entry for the platform the
//! app is deployed to, `REACT_ROUTER_LITE_PRESET`: an HTTP server for Node (`runtime/node.ts`), or a
//! Cloudflare Worker (`runtime/cloudflare.ts`). Either passes requests to React Router's request
//! handler, with the server build. Browser code is built as ES modules, which React Router loads by
//! URL.
//!
//! As a resolver, it resolves the framework's modules: `framework:entry-server` and
//! `framework:entry-client` are the app's `entry.server.tsx` and `entry.client.tsx`, or the
//! framework's defaults, and `framework:manifest` and `framework:hmr` are its runtime. Browser code
//! importing a `.server` module is an error.
//!
//! As a transformer, it transforms route modules, which the JS resolver tags [`ROUTE`] (see
//! [`route_module`]): browsers get them without their server-only exports, and the code only those
//! used.

mod route_module;

use std::path::{Path, PathBuf};

use parcel_plugin::{
  Asset, AssetFlags, BuildMode, Config, Dependency, Diagnostic, EntryOptions, Environment,
  FileKind, Options, OutputFormat, Plugin, ResolveResult, Tag, TargetOptions, register_plugin,
};

/// Route modules: the files `routes.ts` names, and `root.tsx`. The JS resolver in this package
/// tags them, under the package's name.
static ROUTE: Tag = Tag::of("react-router-lite-plugin", "route");

/// The app's server entry, or the framework's default.
const ENTRY_SERVER_SPECIFIER: &str = "framework:entry-server";
/// The app's browser entry, or the framework's default.
const ENTRY_CLIENT_SPECIFIER: &str = "framework:entry-client";
/// Builds React Router's asset manifest, for the server build.
const MANIFEST_SPECIFIER: &str = "framework:manifest";
/// The browser's hot reloading runtime, which route modules hand their updates to.
const HMR_SPECIFIER: &str = "framework:hmr";
/// The environment variable that picks the platform to deploy to.
const PRESET_VARIABLE: &str = "REACT_ROUTER_LITE_PRESET";

/// The extensions an app's entries may have, as React Router looks for them.
const ENTRY_EXTENSIONS: &[&str] = &["tsx", "ts", "jsx", "js", "mjs", "mts"];

/// The platform an app is deployed to.
#[derive(Clone, Copy, PartialEq)]
enum Preset {
  Node,
  Cloudflare,
}

impl Preset {
  fn from_options(options: &Options) -> Result<Preset, Diagnostic> {
    match options.env(PRESET_VARIABLE).as_deref().unwrap_or("node") {
      "node" => Ok(Preset::Node),
      "cloudflare" => Ok(Preset::Cloudflare),
      preset => Err(Diagnostic::new(format!(
        "Unknown {PRESET_VARIABLE} {preset:?}: expected \"node\" or \"cloudflare\""
      ))),
    }
  }
}

struct ReactRouterPlugin;

/// Whether code in `environment` runs on a server.
fn is_server(environment: Environment) -> bool {
  matches!(
    environment,
    Environment::Node | Environment::ElectronMain | Environment::ReactServer
  )
}

impl Plugin for ReactRouterPlugin {
  fn new(_config: &Config, _options: &Options) -> Result<Self, Diagnostic> {
    Ok(ReactRouterPlugin)
  }

  /// Resolves the app's directory to the server entry for its preset. Browser code is ES modules
  /// in `dist/client`, which React Router imports by URL.
  fn resolve_entry(
    &self,
    path: &Path,
    options: &Options,
  ) -> Result<Option<Vec<EntryOptions>>, Diagnostic> {
    if path != options.project_root() {
      return Ok(None);
    }
    let dist = options.dist_dir().unwrap_or_else(|| path.join("dist"));
    let browser = |public_url: &str| {
      TargetOptions::new(Environment::Browser)
        .output_format(OutputFormat::Esmodule)
        .dist_dir(dist.join("client"))
        .public_url(public_url)
    };
    let entry = match Preset::from_options(options)? {
      // `dist/server.js`, which serves the browser's files at `/client/`, and pages pre-rendered
      // to `dist/prerendered`, except in development builds.
      Preset::Node => EntryOptions::file(path.join("react-router-node.ts"))
        .code(include_str!("../runtime/node.ts"))
        .dist_entry(dist.join("server.js"))
        .target(
          TargetOptions::new(Environment::Node)
            .include_node_modules(true)
            // A string, as environment variables are.
            .define(
              "process.env.REACT_ROUTER_LITE_DEV_BUILD",
              if options.mode() == BuildMode::Production {
                "\"false\""
              } else {
                "\"true\""
              },
            )
            .environment_target(browser("/client/")),
        ),
      // `dist/worker.js`. Cloudflare serves the browser's files from the site's root (see
      // `wrangler.jsonc`).
      Preset::Cloudflare => EntryOptions::file(path.join("react-router-cloudflare.ts"))
        .code(include_str!("../runtime/cloudflare.ts"))
        .dist_entry(dist.join("worker.js"))
        .target(
          TargetOptions::new(Environment::Node)
            .include_node_modules(true)
            .output_format(OutputFormat::Esmodule)
            .environment_target(browser("/")),
        ),
    };
    Ok(Some(vec![entry]))
  }

  /// Route modules (see [`route_module`]).
  fn transform(&self, asset: &mut Asset, options: &Options) -> Result<(), Diagnostic> {
    if !asset.has_tag(ROUTE) {
      return Ok(());
    }
    let server = is_server(asset.target().environment());
    let source = asset.content()?;
    let file_path = asset.file_path();
    let transformed = route_module::transform(
      &source,
      &file_path.to_string_lossy(),
      route_module::Options {
        remove_server_exports: !server,
        hot: !server
          && options.hmr()
          && options.mode() == BuildMode::Development
          && asset.flags().contains(AssetFlags::IS_SOURCE),
      },
    );
    if let Some(transformed) = transformed {
      asset.set_content_with_map(&transformed.code, &transformed.map);
    }
    Ok(())
  }

  /// Resolves the framework's modules (see the module docs).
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
      ENTRY_SERVER_SPECIFIER => {
        let dir = dir()?;
        Ok(match find_entry(&dir, "entry.server", options) {
          Some(path) => ResolveResult::file(path),
          None => ResolveResult::file(dir.join("entry.server.tsx")).with_code(
            match Preset::from_options(options)? {
              Preset::Node => include_str!("../runtime/entry.server.node.tsx"),
              Preset::Cloudflare => include_str!("../runtime/entry.server.web.tsx"),
            },
          ),
        })
      }
      ENTRY_CLIENT_SPECIFIER => {
        let dir = dir()?;
        Ok(match find_entry(&dir, "entry.client", options) {
          Some(path) => ResolveResult::file(path),
          None => ResolveResult::file(dir.join("entry.client.tsx"))
            .with_code(include_str!("../runtime/entry.client.tsx")),
        })
      }
      MANIFEST_SPECIFIER => Ok(
        ResolveResult::file(dir()?.join("react-router-manifest.js"))
          .with_code(include_str!("../runtime/manifest.js")),
      ),
      HMR_SPECIFIER => Ok(
        ResolveResult::file(dir()?.join("react-router-hmr.js"))
          .with_code(include_str!("../runtime/hmr.js")),
      ),
      _ if !is_server(dep.target().environment()) && is_server_only_module(specifier) => {
        Err(Diagnostic::new(format!(
          "Server-only module referenced by client: {specifier:?}"
        )).with_hint(
          "Modules named `.server`, or in a `.server` directory, only run on the server. React Router removes `loader`, `action`, `middleware` and `headers` from route modules in browsers, with the code only they use, but other code here uses this module. See https://reactrouter.com/explanation/code-splitting#removal-of-server-code",
        ))
      }
      _ => Ok(ResolveResult::None),
    }
  }
}

/// `dir`'s `name` file, with any of the extensions React Router looks for. Parcel tracks whether
/// each exists, so adding or removing one resolves it again.
fn find_entry(dir: &Path, name: &str, options: &Options) -> Option<PathBuf> {
  ENTRY_EXTENSIONS
    .iter()
    .map(|extension| dir.join(format!("{name}.{extension}")))
    .find(|path| options.file_kind(path).contains(FileKind::FILE))
}

/// Whether `specifier` names a `.server` module, or one in a `.server` directory, as React Router
/// names modules only servers run.
fn is_server_only_module(specifier: &str) -> bool {
  let path = specifier.split(['?', '#']).next().unwrap_or(specifier);
  if path.contains("/.server/") {
    return true;
  }
  let file_name = path.rsplit('/').next().unwrap_or(path);
  let stem = match file_name.rsplit_once('.') {
    Some((stem, extension))
      if matches!(
        extension,
        "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts"
      ) =>
    {
      stem
    }
    _ => file_name,
  };
  stem.ends_with(".server")
}

register_plugin!(ReactRouterPlugin);

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn server_only_modules_are_named_so() {
    assert!(is_server_only_module("../lib/db.server"));
    assert!(is_server_only_module("./db.server.ts"));
    assert!(is_server_only_module("~/.server/secrets"));
    assert!(!is_server_only_module("./server"));
    assert!(!is_server_only_module("./my.server-utils"));
    assert!(!is_server_only_module("react-dom/server"));
  }
}
