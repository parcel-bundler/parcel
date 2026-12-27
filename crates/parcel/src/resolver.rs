use std::{borrow::Cow, path::Path, sync::Arc};

use parcel_core::{
  AssetRequest, AssetType, BufferContent, BuildMode, CodeFrame, CodeHighlight, Dependency,
  DependencyFlags, DependencyResolution, Diagnostic, DiagnosticList, DiagnosticSeverity,
  Environment, EnvironmentFlags, ExportsCondition, FileContent, FileSystem, IncludeNodeModules,
  JsonSourceLocationType, Location, PathId, Resolver, SourceLocation, SourceUrl, SpecifierType,
  json_source_location,
};
use parcel_resolver::{
  Extensions, Fields, PackageJsonError, Resolution, ResolutionAndQuery, ResolveOptions,
  ResolverError, SpecifierError,
};

pub struct DefaultResolver;

impl DefaultResolver {
  pub fn new(_project_root: String) -> Self {
    DefaultResolver
  }
}

impl Resolver for DefaultResolver {
  fn resolve(
    &self,
    dep: &Dependency,
    specifier: &str,
    pipeline: Option<&str>,
    ctx: &parcel_core::PluginContext,
  ) -> Result<DependencyResolution, DiagnosticList> {
    // Electron provides the `electron` module at runtime, so it is never bundled.
    if dep.target.environment.is_electron() && specifier == "electron" {
      return Ok(DependencyResolution::External);
    }

    // Likewise Bun and the `bun` module. Its others have a scheme, e.g. `bun:sqlite`.
    if dep.target.environment == Environment::Bun && specifier == "bun" {
      return Ok(DependencyResolution::External);
    }

    let options = ctx.options;
    let virtual_url = |path: &str| {
      SourceUrl::from_path(
        &options
          .project_root
          .ancestors()
          .last()
          .unwrap()
          .join(Path::new(path)),
      )
    };

    // Parcel's runtime modules, e.g. the ESM helpers the JS transformer inserts, are embedded in
    // Parcel rather than installed in the project, and are bundled even in libraries. They are
    // located where a local install would put them, so their own imports (e.g. React) resolve
    // from the project, and their ids and output do not depend on where Parcel is installed.
    if let Some(module) = parcel_js::runtime_module(specifier) {
      let url = SourceUrl::from_path(
        &options
          .project_root
          .join(Path::new("node_modules"))
          .join(Path::new(module.path)),
      );
      return Ok(DependencyResolution::Deferred(Arc::new(AssetRequest {
        ty: AssetType::from_url(&url),
        loc: SourceLocation {
          url,
          ..Default::default()
        },
        content: Arc::new(BufferContent::new_string(module.source.into())),
        target: dep.target.clone(),
        pipeline: pipeline.map(|p| p.into()),
        // As for an installed package without a `sideEffects` field.
        side_effects: true,
        unique_key: None,
        tags: Default::default(),
      })));
    }

    let fs = ctx.fs;
    let resolve_from = dep.resolve_from.as_ref().unwrap();
    let target = &dep.target;
    let environment = target.environment;
    // workerd code is resolved as wrangler bundles it: like a browser's web worker, rather than
    // like Node.
    let workerd = environment == Environment::Workerd;
    let resolves_as_browser = environment.is_browser() || workerd;
    // The target's own conditions, and the environment's and mode's.
    let mut conditions = target.conditions.clone();
    conditions.flags |= ExportsCondition::SOURCE;

    if resolves_as_browser {
      conditions.flags |= ExportsCondition::BROWSER;
    }

    if environment.is_worker() || workerd {
      conditions.flags |= ExportsCondition::WORKER;
    }

    if environment == Environment::Worklet {
      conditions.flags |= ExportsCondition::WORKLET;
    }

    if environment.is_electron() {
      conditions.flags |= ExportsCondition::ELECTRON;
    }

    if environment.is_node() && !workerd {
      conditions.flags |= ExportsCondition::NODE;
    }

    match environment {
      Environment::Bun => conditions.insert("bun"),
      Environment::Deno => conditions.insert("deno"),
      Environment::Workerd => conditions.insert("workerd"),
      _ => {}
    }

    if environment == Environment::ReactServer {
      conditions.flags |= ExportsCondition::REACT_SERVER;
    }

    if options.mode == BuildMode::Production {
      conditions.flags |= ExportsCondition::PRODUCTION;
    } else if options.mode == BuildMode::Development {
      conditions.flags |= ExportsCondition::DEVELOPMENT;
    }

    // Resolve through the per-request tracking file system so every file consulted (package.json,
    // existence checks, ...) is recorded as an invalidation of this asset. The interning cache is
    // per-resolve; the underlying metadata/parse caching is shared via the wrapped CachedFileSystem.
    let mut resolver = parcel_resolver::Resolver::parcel(options.project_root);
    resolver.conditions = conditions;
    // The package.json browser field (entry point and alias map) only applies to code resolved as
    // a browser's.
    if !resolves_as_browser {
      resolver.entries.remove(Fields::BROWSER);
    }
    if dep.conditions.contains(ExportsCondition::TYPES) {
      resolver.entries |= Fields::TYPES;
      resolver.extensions = Extensions::Borrowed(&["ts", "tsx", "d.ts"]);
    }

    resolver.include_node_modules = if dep.flags.contains(DependencyFlags::FORCE_BUNDLE) {
      Cow::Owned(IncludeNodeModules::Bool(true))
    } else {
      Cow::Borrowed(&dep.target.include_node_modules)
    };

    // The resolver treats `from` as a file and searches from its parent directory, so resolve
    // relative to a placeholder file inside directory URLs.
    let from = match resolve_from {
      SourceUrl::Path {
        path,
        is_directory: true,
        ..
      } => path.child("index"),
      _ => resolve_from.to_file_path()?,
    };
    let mut res = resolver.resolve_with_options(
      specifier,
      from,
      match dep.specifier_type {
        SpecifierType::Esm => parcel_resolver::SpecifierType::Esm,
        SpecifierType::Commonjs => parcel_resolver::SpecifierType::Cjs,
        SpecifierType::Url => parcel_resolver::SpecifierType::Url,
        _ => parcel_resolver::SpecifierType::Esm,
      },
      &**fs,
      ResolveOptions {
        // Only allocates when there are custom ones.
        conditions: dep.conditions.clone(),
      },
    );

    // The side effects of the file itself. A dependency's own `SIDE_EFFECTS` flag (e.g. set by a
    // plugin) is not included: every request for a file must agree, since they share one asset.
    let side_effects = if let Ok(ResolutionAndQuery {
      resolution: Resolution::Path(p),
      ..
    }) = &res
    {
      match resolver.resolve_side_effects(*p, &**fs) {
        Ok(side_effects) => side_effects,
        Err(err) => {
          res = Err(err);
          true
        }
      }
    } else {
      true
    };

    match res {
      Ok(res) => match res.resolution {
        Resolution::Path(path) => {
          let url = SourceUrl::from_path_and_query(&path, res.query.as_ref().map(|s| &s[1..]));
          let ty = AssetType::from_url(&url);
          Ok(DependencyResolution::Deferred(Arc::new(AssetRequest {
            loc: SourceLocation {
              url,
              ..Default::default()
            },
            content: Arc::new(FileContent::new(path, options.input_fs.clone())),
            target: dep.target.clone(),
            pipeline: pipeline.map(|p| p.into()),
            ty,
            side_effects,
            unique_key: None,
            tags: Default::default(),
          })))
        }
        Resolution::External => Ok(DependencyResolution::External),
        Resolution::Empty => Ok(DependencyResolution::Deferred(Arc::new(AssetRequest {
          ty: AssetType::Js,
          loc: SourceLocation {
            url: virtual_url("empty.js"),
            ..Default::default()
          },
          content: Arc::new(BufferContent::new(vec![])),
          target: dep.target.clone(),
          pipeline: pipeline.map(|p| p.into()),
          side_effects,
          unique_key: None,
          tags: Default::default(),
        }))),
        Resolution::Global(global) => Ok(DependencyResolution::Deferred(Arc::new(AssetRequest {
          ty: AssetType::Js,
          loc: SourceLocation {
            url: virtual_url(&format!("globals/{}.js", global)),
            ..Default::default()
          },
          content: Arc::new(BufferContent::new_string(format!(
            "module.exports={};",
            global
          ))),
          target: dep.target.clone(),
          pipeline: pipeline.map(|p| p.into()),
          side_effects,
          unique_key: None,
          tags: Default::default(),
        }))),
        Resolution::Builtin { module, .. } => {
          if dep.target.flags.contains(EnvironmentFlags::IS_LIBRARY)
            || dep.target.environment.is_node()
            || dep.target.environment == Environment::ReactServer
          {
            return Ok(DependencyResolution::External);
          }

          let module = match module.as_str() {
            "assert" => "assert/",
            "buffer" => "buffer/",
            "console" => "console-browserify",
            "constants" => "constants-browserify",
            "crypto" => "crypto-browserify",
            "domain" => "domain-browser",
            "events" => "events/",
            "http" => "stream-http",
            "https" => "https-browserify",
            "os" => "os-browserify",
            "path" => "path-browserify",
            "process" => "process/",
            "punycode" => "punycode/",
            "querystring" => "querystring-es3",
            "stream" => "stream-browserify",
            "string_decoder" => "string_decoder/",
            "sys" => "util",
            "timers" => "timers-browserify",
            "tty" => "tty-browserify",
            "url" => "url/",
            "util" => "util/",
            "vm" => "vm-browserify",
            "zlib" => "browserify-zlib",
            _ => {
              return Ok(DependencyResolution::Deferred(Arc::new(AssetRequest {
                ty: AssetType::Js,
                loc: SourceLocation {
                  url: virtual_url("empty.js"),
                  ..Default::default()
                },
                content: Arc::new(BufferContent::new(vec![])),
                target: dep.target.clone(),
                pipeline: pipeline.map(|p| p.into()),
                side_effects,
                unique_key: None,
                tags: Default::default(),
              })));
            }
          };

          self.resolve(dep, module, pipeline, ctx)
        }
      },
      Err(error) => {
        // Helpers the JS transformer inserts, e.g. from @swc/helpers, have a version range and
        // must be installed in the project.
        let install_hint = match (&error, &dep.range) {
          (ResolverError::ModuleNotFound { module }, Some(_)) => {
            Some(format!("Run `npm install {module}`"))
          }
          _ => None,
        };
        let mut diagnostics = resolver_error_diagnostics(error, specifier, &**fs);
        if let (Some(hint), Some(diagnostic)) = (install_hint, diagnostics.first_mut()) {
          diagnostic.hints.push(hint);
        }
        Err(DiagnosticList(diagnostics))
      }
    }
  }
}

const ORIGIN: &str = "@parcel/resolver-default";

pub(crate) fn specifier_error_diagnostic(error: SpecifierError) -> Diagnostic {
  match error {
    SpecifierError::EmptySpecifier => diagnostic("Invalid empty specifier".into()),
    SpecifierError::InvalidPackageSpecifier => diagnostic("Invalid package specifier".into()),
    SpecifierError::InvalidFileUrl => diagnostic("Invalid file url".into()),
    SpecifierError::UrlError(url) => diagnostic(format!("Invalid URL: {url}")),
    SpecifierError::FileUrl => Diagnostic {
      hints: vec!["Use a relative path instead.".into()],
      ..diagnostic(
        "file: URLs are not supported. They are absolute paths on one machine, so the build would not be portable.".into(),
      )
    },
  }
}

fn diagnostic(message: String) -> Diagnostic {
  Diagnostic {
    message,
    origin: Some(ORIGIN.into()),
    code_frames: vec![],
    hints: vec![],
    severity: DiagnosticSeverity::Error,
    documentation_url: None,
  }
}

fn json_code_frame(
  fs: &dyn FileSystem,
  path: &Path,
  pointer: &str,
  message: Option<&str>,
) -> CodeFrame {
  let path = PathId::new(path);
  let code = fs.read_to_string(path).ok();
  let code_highlights = code
    .as_deref()
    .and_then(|code| {
      json_source_location(code, pointer, JsonSourceLocationType::Key)
        .ok()
        .flatten()
    })
    .map(|(start, end)| CodeHighlight::from_json(start, end, message))
    .into_iter()
    .collect();

  CodeFrame {
    code,
    url: Some(SourceUrl::from_path(&path)),
    language: Some(AssetType::Json),
    code_highlights,
  }
}

fn resolver_error_diagnostics(
  error: ResolverError,
  specifier: &str,
  fs: &dyn FileSystem,
) -> Vec<Diagnostic> {
  match error {
    ResolverError::FileNotFound { relative, from } => {
      vec![diagnostic(format!(
        "Cannot load file '{}' in '{}'",
        relative.display(),
        from.display()
      ))]
    }
    ResolverError::ModuleNotFound { module } => {
      vec![diagnostic(format!("Cannot find module '{}'", module))]
    }
    ResolverError::ModuleEntryNotFound {
      module,
      entry_path,
      package_path,
      field,
    } => {
      let file_specifier = package_path
        .parent()
        .and_then(|dir| entry_path.strip_prefix(dir).ok())
        .unwrap_or(&entry_path)
        .to_string_lossy()
        .replace('\\', "/");
      let highlight_message = format!("'{}' does not exist", file_specifier);
      let mut result = diagnostic(format!(
        "Could not load '{}' from module '{}' found in package.json#{}",
        file_specifier, module, field
      ));
      result.code_frames.push(json_code_frame(
        fs,
        &package_path,
        &format!("/{field}"),
        Some(&highlight_message),
      ));
      vec![result]
    }
    ResolverError::ModuleSubpathNotFound { module, path, .. } => vec![diagnostic(format!(
      "Cannot load file '{}' from module '{}'",
      path.display(),
      module
    ))],
    ResolverError::JsonError(error) => {
      let path = PathId::new(&error.path);
      let mut result = diagnostic("Error parsing JSON".into());
      result.code_frames.push(CodeFrame {
        code: fs.read_to_string(path).ok(),
        url: Some(SourceUrl::from_path(&path)),
        language: Some(AssetType::Json),
        code_highlights: vec![CodeHighlight {
          message: Some(error.message),
          start: Location {
            line: error.line as u32,
            column: error.column as u32,
          },
          end: Location {
            line: error.line as u32,
            column: error.column as u32,
          },
        }],
      });
      vec![result]
    }
    ResolverError::InvalidSpecifier(error) => vec![specifier_error_diagnostic(error)],
    ResolverError::UnknownScheme { scheme } => vec![diagnostic(format!(
      "Unknown url scheme or pipeline '{scheme}:'"
    ))],
    ResolverError::PackageJsonError {
      module,
      path,
      error,
    } => {
      let (message, pointer) = match error {
        PackageJsonError::PackagePathNotExported => (
          format!("Module '{specifier}' is not exported from the '{module}' package"),
          Some("/exports"),
        ),
        PackageJsonError::ImportNotDefined => (
          format!("Package import '{specifier}' is not defined in the '{module}' package"),
          Some("/imports"),
        ),
        PackageJsonError::InvalidPackageTarget => (
          format!(
            "Invalid package target in the '{module}' package. Targets may not refer to files outside the package."
          ),
          Some("/exports"),
        ),
        PackageJsonError::InvalidSpecifier => (
          format!("Invalid package import specifier '{specifier}'."),
          None,
        ),
      };
      let mut result = diagnostic(message);
      if let Some(pointer) = pointer {
        result
          .code_frames
          .push(json_code_frame(fs, &path, pointer, None));
      }
      vec![result]
    }
    ResolverError::IOError(error) => vec![diagnostic(error.0.to_string())],
    ResolverError::PackageJsonNotFound { from } => vec![diagnostic(format!(
      "Cannot find a package.json above '{}'",
      from.display()
    ))],
    ResolverError::TsConfigExtendsNotFound { tsconfig, error } => {
      let mut result = diagnostic("Could not find extended tsconfig".into());
      result
        .code_frames
        .push(json_code_frame(fs, &tsconfig, "/extends", None));
      let mut diagnostics = vec![result];
      diagnostics.extend(resolver_error_diagnostics(*error, specifier, fs));
      diagnostics
    }
    ResolverError::UnknownError => vec![diagnostic("Unknown error".into())],
  }
}
