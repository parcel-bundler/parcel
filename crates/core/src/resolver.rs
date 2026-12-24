use std::{path::Path, sync::Arc};

use serde::Serialize;

use crate::{
  Asset, BundleGraph, CodeFrame, Content, ContentType, Dependency, DependencyFlags,
  DependencyResolution, Diagnostic, DiagnosticList, GenerateDependency, GeneratedModule,
  ParcelOptions, PluginContext, content_type, transformer::relative_path,
};

pub trait Resolver: Send + Sync {
  /// Resolves a dependency's specifier to a resolution.
  ///
  /// Read files through `ctx.fs` so that they are recorded as invalidations (see
  /// [`PluginContext`]). `ctx.resolve` continues with the resolvers after this one.
  fn resolve(
    &self,
    dep: &Dependency,
    specifier: &str,
    pipeline: Option<&str>,
    ctx: &PluginContext,
  ) -> Result<DependencyResolution, DiagnosticList>;

  /// Loads the content of `asset`, which this resolver resolved with [`LoadContent`], replacing its
  /// content (it may also set its source map). Called when the asset is transformed, before its
  /// transformers, once however many dependencies resolve to it.
  ///
  /// Files read through `ctx.fs` invalidate only this asset, so changing one loads it again, and
  /// doesn't resolve the dependencies on it again. `ctx.resolve` resolves with every resolver.
  #[allow(unused_variables)]
  fn load(&self, asset: Asset, ctx: &PluginContext) -> Result<Asset, DiagnosticList> {
    Err(
      Diagnostic::from_message("This resolver resolved to LoadContent, but doesn't load it".into())
        .into(),
    )
  }

  /// Generates the module for a dependency this resolver resolved with [`ModuleGenerator`], from
  /// the complete bundle graph. Called once for each such dependency of each bundled asset, in
  /// parallel, so it must be a pure function of the graph. It's an error to return `None`.
  ///
  /// It runs with the linkers (see [`crate::Linker`]): after bundling and naming, and before
  /// packaging. Generated modules may only require assets already in the graph.
  /// Library targets cannot use [`ModuleGenerator`]. Resolve to a file or an external instead.
  /// Read files through `options.bundle_fs()`, as linkers do.
  #[allow(unused_variables)]
  fn generate(
    &self,
    dependency: &GenerateDependency,
    bundle_graph: &BundleGraph,
    options: &ParcelOptions,
  ) -> Result<Option<GeneratedModule>, DiagnosticList> {
    Ok(None)
  }
}

/// The content of an asset that the resolver which resolved it generates, through
/// [`Resolver::load`], when the asset is transformed: a virtual module. Unlike resolving with
/// content, the content isn't generated for every dependency that resolves to the asset, and what
/// generating it reads invalidates only the asset, not the assets that import it.
///
/// It is equal to any other `LoadContent` from the same resolver, so resolving to it again doesn't
/// transform the asset again: an asset is identified by its path (and query).
pub struct LoadContent {
  resolver: Arc<dyn Resolver>,
}

impl LoadContent {
  /// Content loaded by the resolver `ctx` was given to, through [`Resolver::load`]. Fails outside
  /// of [`Resolver::resolve`].
  pub fn new(ctx: &PluginContext) -> Result<LoadContent, Diagnostic> {
    match ctx.resolver() {
      Some(resolver) => Ok(LoadContent {
        resolver: resolver.clone(),
      }),
      None => Err(Diagnostic::from_message(
        "LoadContent can only be created by a resolver, while it resolves".into(),
      )),
    }
  }

  /// Loads `asset`, whose content this is, with its resolver.
  pub(crate) fn load(&self, asset: Asset, ctx: &PluginContext) -> Result<Asset, DiagnosticList> {
    let asset = self.resolver.load(asset, ctx)?;
    if asset.content.downcast_ref::<LoadContent>().is_some() {
      return Err(
        Diagnostic::from_message(format!(
          "The resolver of {} didn't load its content",
          asset.loc.url
        ))
        .into(),
      );
    }
    Ok(asset)
  }
}

impl Content for LoadContent {
  fn read(&self) -> Result<Vec<u8>, Diagnostic> {
    Err(Diagnostic::from_message(
      "LoadContent is replaced by its resolver's `load` before it is read".into(),
    ))
  }

  fn estimate_size(&self) -> Result<usize, Diagnostic> {
    Ok(0)
  }

  fn eq(&self, other: &dyn Content) -> bool {
    other
      .downcast_ref::<LoadContent>()
      .is_some_and(|other| Arc::ptr_eq(&self.resolver, &other.resolver))
  }

  fn ty(&self) -> ContentType {
    content_type!("LoadContent")
  }
}

/// Generates the module for a dependency with the resolver that resolved it, through
/// [`Resolver::generate`], once the bundle graph is complete.
#[derive(Clone)]
pub struct ModuleGenerator {
  resolver: Arc<dyn Resolver>,
}

impl ModuleGenerator {
  /// A generator that calls the resolver `ctx` was given to. Fails outside of
  /// [`Resolver::resolve`].
  pub fn new(ctx: &PluginContext) -> Result<ModuleGenerator, Diagnostic> {
    match ctx.resolver() {
      Some(resolver) => Ok(ModuleGenerator {
        resolver: resolver.clone(),
      }),
      None => Err(Diagnostic::from_message(
        "ModuleGenerator can only be created by a resolver, while it resolves".into(),
      )),
    }
  }

  pub(crate) fn generate(
    &self,
    dependency: &GenerateDependency,
    bundle_graph: &BundleGraph,
    options: &ParcelOptions,
  ) -> Result<Option<GeneratedModule>, DiagnosticList> {
    self.resolver.generate(dependency, bundle_graph, options)
  }
}

impl PartialEq for ModuleGenerator {
  fn eq(&self, other: &Self) -> bool {
    Arc::ptr_eq(&self.resolver, &other.resolver)
  }
}

impl Eq for ModuleGenerator {}

impl std::fmt::Debug for ModuleGenerator {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("ModuleGenerator")
  }
}

impl Serialize for ModuleGenerator {
  fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_unit()
  }
}

/// Runs `dep` through the resolvers in `ctx`, in order, until one resolves it.
pub(crate) fn resolve(
  dep: &Dependency,
  ctx: &PluginContext,
) -> Result<DependencyResolution, DiagnosticList> {
  let transformers = ctx.transformers();
  let options = ctx.options;
  let (pipeline, specifier) = if let Ok((pipeline, specifier)) = parse_pipeline(&dep.specifier) {
    // Don't consider absolute paths. Absolute paths are only supported for entries,
    // and include e.g. `C:\` on Windows, conflicting with pipelines.
    if Path::new(&*dep.specifier).is_absolute()
      || !transformers.is_some_and(|t| t.named_pipelines().any(|v| v == pipeline))
    {
      // This may be a url protocol or scheme rather than a pipeline, such as
      // `url('http://example.com/foo.png')`. Pass it to resolvers to handle.
      (None, &*dep.specifier)
    } else {
      (Some(pipeline), specifier)
    }
  } else {
    (None, &*dep.specifier)
  };

  let mut diagnostics = Vec::new();
  for (index, resolver) in ctx.resolvers().iter().enumerate() {
    match resolver.resolve(dep, specifier, pipeline, &ctx.for_resolver(index)) {
      Ok(res) => match res {
        DependencyResolution::None => continue,
        DependencyResolution::Deferred(mut req) => {
          if let Some(transformers) = transformers {
            let path = relative_path(&req.loc.url, &options.project_root, &req.ty)?;
            let pipeline = transformers
              .import_pipeline(&path, req.pipeline.clone(), dep.import_type)
              .map_err(|diagnostic| Diagnostic {
                code_frames: dep
                  .loc
                  .iter()
                  .map(|loc| CodeFrame::from_loc(loc, None))
                  .collect(),
                // A named pipeline was chosen on purpose, so a URL would not be the answer.
                hints: if req.pipeline.is_none() {
                  vec![
                    "Add a transformer for this file type to .parcelrc, or import it as a URL using the import attribute `with {type: 'url'}`.".into(),
                  ]
                } else {
                  vec![]
                },
                ..diagnostic
              })?;
            if pipeline != req.pipeline {
              Arc::make_mut(&mut req).pipeline = pipeline;
            }
          }

          // References append the query instead, so every query shares the asset.
          if dep.url_keeps_query() && req.loc.url.query().is_some() {
            let req = Arc::make_mut(&mut req);
            req.loc.url = req.loc.url.with_query(None);
          }

          return Ok(DependencyResolution::Deferred(req));
        }
        _ => return Ok(res),
      },
      Err(err) => {
        diagnostics.extend(err.0);
        break;
      }
    }
  }

  if dep.flags.contains(DependencyFlags::OPTIONAL) {
    return Ok(DependencyResolution::Excluded);
  }

  let resolve_from = dep
    .resolve_from
    .as_ref()
    .or(dep.loc.as_ref().map(|loc| &loc.url))
    .map(|p| format!(" from '{}'", p))
    .unwrap_or_default();
  diagnostics.insert(
    0,
    Diagnostic {
      message: format!("Failed to resolve '{}'{}", specifier, resolve_from),
      origin: Some("@parcel/core".into()),
      code_frames: if let Some(loc) = &dep.loc {
        vec![CodeFrame::from_loc(loc, None)]
      } else {
        vec![]
      },
      hints: vec![],
      severity: crate::DiagnosticSeverity::Error,
      documentation_url: None,
    },
  );

  Err(DiagnosticList(diagnostics))
}

fn parse_pipeline(input: &str) -> Result<(&str, &str), ()> {
  #[inline]
  fn ascii_alpha(ch: char) -> bool {
    ch.is_ascii_alphabetic()
  }

  if input.is_empty() || !input.starts_with(ascii_alpha) {
    return Err(());
  }
  for (i, c) in input.chars().enumerate() {
    match c {
      'A'..='Z' | 'a'..='z' | '0'..='9' | '+' | '-' | '.' => {}
      ':' => {
        let scheme = &input[0..i];
        let rest = &input[i + 1..];
        return Ok((scheme, rest));
      }
      _ => {
        return Err(());
      }
    }
  }

  // EOF before ':'
  Err(())
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;

  use crate::{
    AssetRequest, AssetType, ExportsCondition, FileContent, FileSystem, ImportType, OsFileSystem,
    PathId, SourceLocation, SourceUrl,
  };

  use super::*;

  struct Resolver1 {}
  impl Resolver for Resolver1 {
    fn resolve(
      &self,
      _dep: &Dependency,
      specifier: &str,
      _pipeline: Option<&str>,
      _ctx: &crate::PluginContext,
    ) -> Result<DependencyResolution, DiagnosticList> {
      if specifier == "one" {
        Ok(DependencyResolution::Deferred(Arc::new(AssetRequest {
          loc: SourceLocation {
            url: SourceUrl::from_path(&PathId::new(&crate::test_utils::path("/one.js"))),
            ..Default::default()
          },
          ty: AssetType::Js,
          content: Arc::new(FileContent::new(
            PathId::new(Path::new("one.js")),
            Arc::new(OsFileSystem {}),
          )),
          pipeline: None,
          side_effects: false,
          target: Default::default(),
          unique_key: None,
          tags: Default::default(),
        })))
      } else {
        Ok(DependencyResolution::None)
      }
    }
  }

  struct Resolver2 {}
  impl Resolver for Resolver2 {
    fn resolve(
      &self,
      _dep: &Dependency,
      specifier: &str,
      _pipeline: Option<&str>,
      _ctx: &crate::PluginContext,
    ) -> Result<DependencyResolution, DiagnosticList> {
      if specifier == "two" {
        Ok(DependencyResolution::Deferred(Arc::new(AssetRequest {
          loc: SourceLocation {
            url: SourceUrl::from_path(&PathId::new(&crate::test_utils::path("/two.js"))),
            ..Default::default()
          },
          ty: AssetType::Js,
          content: Arc::new(FileContent::new(
            PathId::new(Path::new("two.js")),
            Arc::new(OsFileSystem {}),
          )),
          pipeline: None,
          side_effects: false,
          target: Default::default(),
          unique_key: None,
          tags: Default::default(),
        })))
      } else {
        Ok(DependencyResolution::None)
      }
    }
  }

  #[test]
  fn test_resolve() {
    let resolvers = vec![
      Arc::new(Resolver1 {}) as Arc<dyn Resolver>,
      Arc::new(Resolver2 {}),
    ];

    let mut dep = Dependency {
      specifier: "one".into(),
      specifier_type: crate::SpecifierType::Esm,
      priority: crate::Priority::Sync,
      bundle_behavior: crate::BundleBehavior::None,
      flags: DependencyFlags::empty(),
      target: Arc::new(Default::default()),
      loc: Some(crate::SourceLocation {
        url: SourceUrl::from_path(&PathId::new(&crate::test_utils::path("/test.js"))),
        ..Default::default()
      }),
      // A URL, so that the empty transformer config is allowed.
      import_type: ImportType::Url,
      placeholder: None,
      resolve_from: None,
      range: None,
      conditions: ExportsCondition::empty(),
      resolution: crate::DependencyResolution::None,
      concurrent_group: 0,
      custom_conditions: Default::default(),
    };

    let fs: Arc<dyn FileSystem> = Arc::new(OsFileSystem {});
    let options = Default::default();
    let transformers = Default::default();
    let ctx = PluginContext::new(&options, &fs).with_resolvers(&resolvers, &transformers);
    let res = ctx.resolve(&dep).unwrap();
    let DependencyResolution::Deferred(req) = res else {
      panic!("expected Deferred");
    };
    assert_eq!(
      req.loc.url,
      SourceUrl::from_path(&PathId::new(&crate::test_utils::path("/one.js")))
    );
    assert_eq!(req.ty, AssetType::Js);
    assert!(!req.side_effects);

    dep.specifier = "two".into();

    let res = ctx.resolve(&dep).unwrap();
    let DependencyResolution::Deferred(req) = res else {
      panic!("expected Deferred");
    };
    assert_eq!(
      req.loc.url,
      SourceUrl::from_path(&PathId::new(&crate::test_utils::path("/two.js")))
    );
    assert_eq!(req.ty, AssetType::Js);
    assert!(!req.side_effects);
  }

  /// Resolves "delegate" by asking the context to resolve "one" instead, as a resolver plugin
  /// that wraps another would.
  struct Delegating {}
  impl Resolver for Delegating {
    fn resolve(
      &self,
      dep: &Dependency,
      specifier: &str,
      _pipeline: Option<&str>,
      ctx: &crate::PluginContext,
    ) -> Result<DependencyResolution, DiagnosticList> {
      if specifier != "delegate" && specifier != "loop" {
        return Ok(DependencyResolution::None);
      }
      let mut dep = dep.clone();
      // "loop" asks for itself again: only the resolvers after this one may see it.
      dep.specifier = if specifier == "loop" { "loop" } else { "one" }.into();
      ctx.resolve(&dep)
    }
  }

  #[test]
  fn resolvers_continue_with_the_rest_of_the_chain() {
    let resolvers: Vec<Arc<dyn Resolver>> = vec![Arc::new(Delegating {}), Arc::new(Resolver1 {})];
    let mut dep = Dependency {
      specifier: "delegate".into(),
      specifier_type: crate::SpecifierType::Esm,
      priority: crate::Priority::Sync,
      bundle_behavior: crate::BundleBehavior::None,
      flags: DependencyFlags::empty(),
      target: Arc::new(Default::default()),
      loc: None,
      // A URL, so that the empty transformer config is allowed.
      import_type: ImportType::Url,
      placeholder: None,
      resolve_from: None,
      range: None,
      conditions: ExportsCondition::empty(),
      resolution: crate::DependencyResolution::None,
      concurrent_group: 0,
      custom_conditions: Default::default(),
    };

    let fs: Arc<dyn FileSystem> = Arc::new(OsFileSystem {});
    let options = Default::default();
    let transformers = Default::default();
    let ctx = PluginContext::new(&options, &fs).with_resolvers(&resolvers, &transformers);

    let Ok(DependencyResolution::Deferred(req)) = ctx.resolve(&dep) else {
      panic!("expected Deferred");
    };
    assert_eq!(
      req.loc.url,
      SourceUrl::from_path(&PathId::new(&crate::test_utils::path("/one.js")))
    );

    // Would recurse forever if the delegating resolver saw itself again.
    dep.specifier = "loop".into();
    assert!(ctx.resolve(&dep).is_err());
  }
}
