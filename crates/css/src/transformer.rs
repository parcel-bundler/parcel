use std::{collections::HashMap, sync::Arc};

use lightningcss::{
  css_modules::CssModuleReference,
  printer::PrinterOptions,
  rules::CssRule,
  stylesheet::{MinifyOptions, ParserFlags, ParserOptions, StyleAttribute, StyleSheet},
  targets::{Browsers, Features, Targets},
  traits::{IntoOwned, ToCss},
  visitor::Visit,
};
use parcel_core::*;

use crate::{CssContent, StyleAttrContent, convert_error, convert_version};

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
  css_modules: Option<CssModulesOption>,
  pseudo_classes: Option<PseudoClasses>,
  drafts: Option<Drafts>,
}

/// Draft CSS syntax to enable, matching v2's `drafts` option.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Drafts {
  #[serde(default)]
  custom_media: bool,
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum CssModulesOption {
  Bool(bool),
  Config(CssModulesConfig),
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct CssModulesConfig {
  pattern: Option<String>,
  dashed_idents: Option<bool>,
  animation: Option<bool>,
  container: Option<bool>,
  grid: Option<bool>,
  custom_idents: Option<bool>,
  pure: Option<bool>,
}

#[derive(serde::Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PseudoClasses {
  pub hover: Option<String>,
  pub active: Option<String>,
  pub focus: Option<String>,
  pub focus_visible: Option<String>,
  pub focus_within: Option<String>,
}

#[derive(Default)]
pub struct CssTransformer {
  pub css_modules: Option<lightningcss::css_modules::Config>,
  pub pseudo_classes: Option<Arc<PseudoClasses>>,
  pub parser_flags: ParserFlags,
}

impl<'de> serde::Deserialize<'de> for CssTransformer {
  fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
  where
    D: serde::Deserializer<'de>,
  {
    let config: Config = serde::Deserialize::deserialize(deserializer)?;
    Ok(CssTransformer {
      css_modules: if let Some(css_modules) = config.css_modules {
        match css_modules {
          CssModulesOption::Bool(true) => Some(lightningcss::css_modules::Config::default()),
          CssModulesOption::Bool(false) => None,
          CssModulesOption::Config(c) => Some(lightningcss::css_modules::Config {
            pattern: if let Some(pattern) = c.pattern {
              match lightningcss::css_modules::Pattern::parse(pattern.leak()) {
                Ok(p) => p,
                Err(e) => return Err(serde::de::Error::custom(e.to_string())),
              }
            } else {
              Default::default()
            },
            dashed_idents: c.dashed_idents.unwrap_or_default(),
            animation: c.animation.unwrap_or(true),
            container: c.container.unwrap_or(true),
            grid: c.grid.unwrap_or(true),
            custom_idents: c.custom_idents.unwrap_or(true),
            pure: c.pure.unwrap_or_default(),
          }),
        }
      } else {
        None
      },
      pseudo_classes: config.pseudo_classes.map(Arc::new),
      parser_flags: if config.drafts.is_some_and(|d| d.custom_media) {
        ParserFlags::CUSTOM_MEDIA
      } else {
        ParserFlags::empty()
      },
    })
  }
}

impl Transformer for CssTransformer {
  fn transform(
    &self,
    mut asset: Asset,
    ctx: &parcel_core::PluginContext,
  ) -> Result<Asset, DiagnosticList> {
    asset.target = Target::normalize(&asset.target, &asset.ty);
    let options = ctx.options;
    let code = asset.content.read()?;
    let code = std::str::from_utf8(&code)?;
    let input_map = if asset.target.source_map.is_some() {
      input_source_map(
        &*asset.content,
        &asset.loc.url.to_file_path()?.to_path_buf(),
        options,
      )
    } else {
      None
    };
    let mut stylesheet = StyleSheet::parse(
      code,
      ParserOptions {
        filename: asset.loc.url.stable_id(&options.project_root),
        css_modules: self.css_modules.clone(),
        flags: self.parser_flags.clone(),
        ..Default::default()
      },
    )
    .map_err(|err| convert_error(Some(asset.loc.url.clone()), err))?;

    // The packager's printer remaps locations through each sheet's input map.
    if let Some(mut input_map) = input_map {
      stylesheet.source_map_urls = vec![input_map.to_data_url(None).ok()];
    }

    stylesheet
      .minify(MinifyOptions {
        targets: Targets {
          browsers: if asset.target.environment.is_browser() {
            let browsers = &asset.target.engines.browsers;
            Some(Browsers {
              chrome: browsers.chrome.map(convert_version),
              firefox: browsers.firefox.map(convert_version),
              safari: browsers.safari.map(convert_version),
              ie: browsers.ie.map(convert_version),
              ios_saf: browsers.ios_saf.map(convert_version),
              android: browsers.android.map(convert_version),
              edge: browsers.edge.map(convert_version),
              opera: browsers.opera.map(convert_version),
              samsung: browsers.samsung.map(convert_version),
            })
          } else {
            None
          },
          // No browser supports custom media yet, so always resolve them, even without browser
          // targets. Like v2, only rules defined in the same file are resolved.
          include: if self.parser_flags.contains(ParserFlags::CUSTOM_MEDIA) {
            Features::CustomMediaQueries
          } else {
            Features::empty()
          },
          ..Default::default()
        },
        ..Default::default()
      })
      .map_err(|err| convert_error(Some(asset.loc.url.clone()), err))?;

    let unconditional_target = unconditional(&asset.target);
    let mut collector = DependencyCollector {
      dependencies: &mut asset.dependencies,
      imports: &mut asset.symbols.imports,
      target: asset.target.clone(),
      unconditional_target: unconditional_target.clone(),
      import_index: 0,
      url: asset.loc.url.clone(),
      project_root: options.project_root.clone(),
      in_custom_property: false,
    };
    stylesheet.visit(&mut collector)?;

    if self.css_modules.is_some() && asset.loc.start.line == 0 {
      // TODO: transform AST instead of printing and re-parsing.
      // Map the printed code back to the source so the re-parsed sheet's locations still resolve.
      let mut printed_map = asset.target.source_map.is_some().then(|| {
        let mut map = parcel_sourcemap::SourceMap::new("/");
        map.add_sources(
          stylesheet
            .sources
            .iter()
            .map(|s| crate::map_source(s))
            .collect(),
        );
        map
      });
      let res = stylesheet
        .to_css(PrinterOptions {
          source_map: printed_map.as_mut(),
          pseudo_classes: self.pseudo_classes.as_ref().map(|p| {
            lightningcss::printer::PseudoClasses {
              active: p.active.as_ref().map(|s| s.as_str()),
              focus: p.focus.as_ref().map(|s| s.as_str()),
              focus_visible: p.focus_visible.as_ref().map(|s| s.as_str()),
              focus_within: p.focus_within.as_ref().map(|s| s.as_str()),
              hover: p.hover.as_ref().map(|s| s.as_str()),
            }
          }),
          ..Default::default()
        })
        .map_err(|err| convert_error(Some(asset.loc.url.clone()), err))?;
      let exports = res.exports.clone().unwrap_or_default();
      let mut refs = HashMap::new();
      // Exports and references are in source order, which the asset's exports and dependencies follow.
      if let Some(exports) = res.exports {
        let offset = asset.symbols.exports.len();
        // The export index of each scoped class name, which `composes` of a local class refers to.
        let local_names: HashMap<String, u32> = exports
          .values()
          .enumerate()
          .map(|(index, exp)| (exp.name.clone(), (offset + index) as u32))
          .collect();
        for (index, (name, exp)) in exports.into_iter().enumerate() {
          // Names referenced within the file, e.g. @keyframes used by an animation, are used
          // whether or not anything imports them.
          asset.symbols.exports.push(LocalSymbol {
            exported: SymbolName::from(name),
            requested: false,
            self_referenced: exp.is_referenced,
          });

          for composes in exp.composes {
            if let CssModuleReference::Local { name } = &composes
              && let Some(&to) = local_names.get(name)
            {
              asset.symbols.local_references.push(LocalReference {
                from: (offset + index) as u32,
                to,
              });
            } else if let CssModuleReference::Dependency { name, specifier } = composes {
              let dep_index = asset.dependencies.len() as u32;
              asset.dependencies.push(Dependency {
                specifier: specifier.into_boxed_str(),
                specifier_type: SpecifierType::Esm,
                priority: Priority::Sync,
                bundle_behavior: BundleBehavior::None,
                import_type: ImportType::JavaScript,
                flags: DependencyFlags::empty(),
                target: unconditional_target.clone(),
                loc: None,
                placeholder: None,
                resolve_from: Some(asset.loc.url.clone()),
                range: None,
                conditions: ExportsCondition::STYLE,
                resolution: DependencyResolution::None,
                concurrent_group: 0,
                custom_conditions: Default::default(),
              });

              // Only this class uses the composed class, so it is only needed if this class is.
              // Unused classes are only removed when optimizing.
              let owners = if asset
                .target
                .flags
                .contains(EnvironmentFlags::SHOULD_OPTIMIZE)
              {
                vec![(offset + index) as u32]
              } else {
                Vec::new()
              };
              asset.symbols.imports.push(ImportedSymbol {
                dep_index,
                symbol: SymbolName::from(name),
                resolved: parcel_core::SymbolResolution::None,
                owners,
                members: None,
              });
            }
          }
        }
      }

      if let Some(references) = res.references {
        for (placeholder, reference) in references {
          match reference {
            CssModuleReference::Local { .. } => {
              // mark as used
            }
            CssModuleReference::Global { .. } => {}
            CssModuleReference::Dependency { name, specifier } => {
              let dep_index = asset.dependencies.len() as u32;
              asset.dependencies.push(Dependency {
                specifier: specifier.into_boxed_str(),
                specifier_type: SpecifierType::Esm,
                priority: Priority::Sync,
                bundle_behavior: BundleBehavior::None,
                import_type: ImportType::JavaScript,
                flags: DependencyFlags::empty(),
                target: unconditional_target.clone(),
                loc: None,
                placeholder: None,
                resolve_from: Some(asset.loc.url.clone()),
                range: None,
                conditions: ExportsCondition::STYLE,
                resolution: DependencyResolution::None,
                concurrent_group: 0,
                custom_conditions: Default::default(),
              });

              let index = asset.symbols.imports.len();
              refs.insert(placeholder, index);
              asset.symbols.imports.push(ImportedSymbol {
                dep_index,
                symbol: SymbolName::from(name),
                resolved: parcel_core::SymbolResolution::None,
                owners: Vec::new(),
                members: None,
              });
            }
          }
        }
      }

      let mut stylesheet = StyleSheet::parse(
        &res.code,
        ParserOptions {
          filename: asset.loc.url.stable_id(&options.project_root),
          ..Default::default()
        },
      )
      .map_err(|err| convert_error(Some(asset.loc.url.clone()), err))?;
      if let Some(mut printed_map) = printed_map {
        stylesheet.source_map_urls = vec![printed_map.to_data_url(None).ok()];
      }

      asset.content = Arc::new(CssContent {
        source_size: code.len(),
        order_flags: crate::bundling::summarize(&stylesheet.rules.0),
        stylesheet: stylesheet.into_owned(),
        exports,
        references: refs,
        pseudo_classes: None,
      });
    } else {
      asset.content = Arc::new(CssContent {
        source_size: code.len(),
        order_flags: crate::bundling::summarize(&stylesheet.rules.0),
        stylesheet: stylesheet.into_owned(),
        exports: Default::default(),
        references: HashMap::new(),
        pseudo_classes: self.pseudo_classes.clone(),
      });
    }
    // CSS module exports are all known; other stylesheets export nothing.
    asset.flags |= AssetFlags::STATIC_EXPORTS;

    Ok(asset)
  }
}

/// The importing asset's target without any style condition, for dependencies
/// on other asset types: conditions only apply along the stylesheet `@import`
/// chain, and `Target::normalize` strips them from other types as a backstop.
fn unconditional(target: &Arc<Target>) -> Arc<Target> {
  if target.style_condition.is_some() {
    Arc::new(Target {
      style_condition: None,
      ..(**target).clone()
    })
  } else {
    target.clone()
  }
}

struct DependencyCollector<'a> {
  dependencies: &'a mut Vec<Dependency>,
  imports: &'a mut Vec<ImportedSymbol>,
  target: Arc<Target>,
  unconditional_target: Arc<Target>,
  import_index: usize,
  url: SourceUrl,
  project_root: PathId,
  in_custom_property: bool,
}

impl<'a> DependencyCollector<'a> {
  /// The target for an `@import` dependency: the importer's target with the
  /// import rule's layer, media, and supports conditions composed onto the
  /// accumulated style condition. Each distinct accumulated condition makes
  /// the imported stylesheet a separate asset.
  fn import_target(
    &mut self,
    import: &lightningcss::rules::import::ImportRule,
  ) -> Result<Arc<Target>, Diagnostic> {
    let index = self.import_index;
    self.import_index += 1;
    // A stylesheet importing itself is a cycle browsers ignore. Composing a
    // condition would mint a new variant per traversal and never terminate,
    // so keep the current target: the request collapses back to this asset.
    let relative = !import.url.contains(':') && !import.url.starts_with("//");
    if relative && self.url.join(&import.url) == self.url {
      return Ok(self.target.clone());
    }
    // Indirect layered import cycles also grow the condition without bound
    // (each pass appends another layer), but the files differ so they cannot
    // be recognized locally. No real nesting approaches this depth.
    if self
      .target
      .style_condition
      .as_ref()
      .is_some_and(|condition| condition.layers.len() >= 32)
    {
      return Err(Diagnostic::from_message(format!(
        "Detected an import cycle through layered @import rules involving {}.",
        self.url
      )));
    }
    let print = |css: &dyn Fn() -> Result<String, lightningcss::error::PrinterError>| {
      css().map_err(|err| Diagnostic::from_message(err.to_string()))
    };
    let minify = || PrinterOptions {
      minify: true,
      ..Default::default()
    };
    let media = if import.media.media_queries.is_empty() {
      None
    } else {
      Some(print(&|| import.media.to_css_string(minify()))?)
    };
    let supports = match &import.supports {
      Some(supports) => Some(print(&|| supports.to_css_string(minify()))?),
      None => None,
    };
    let layer = match &import.layer {
      None => None,
      // Every anonymous `layer` import site declares a distinct layer. Mint a
      // stable generated name so all assets inheriting this site share one
      // layer in the output, even across bundles; a fresh anonymous block per
      // asset would create several distinct layers.
      Some(None) => {
        let site = xxhash_rust::xxh3::xxh3_64(
          format!("{}:{}", self.url.stable_id(&self.project_root), index).as_bytes(),
        );
        Some(StyleLayer::Anonymous(
          format!("-p-{site:016x}").into_boxed_str(),
        ))
      }
      Some(Some(name)) => Some(StyleLayer::Named(
        print(&|| name.to_css_string(minify()))?.into_boxed_str(),
      )),
    };
    if media.is_none() && supports.is_none() && layer.is_none() {
      return Ok(self.target.clone());
    }
    let mut condition = self
      .target
      .style_condition
      .as_deref()
      .cloned()
      .unwrap_or_default();
    if let Some(layer) = layer {
      condition.layers.push(layer);
    }
    for (value, list) in [
      (media, &mut condition.media),
      (supports, &mut condition.supports),
    ] {
      if let Some(value) = value {
        let value = value.into_boxed_str();
        if !list.contains(&value) {
          list.push(value);
          list.sort();
        }
      }
    }
    Ok(Arc::new(Target {
      style_condition: Some(Arc::new(condition)),
      ..(*self.target).clone()
    }))
  }
}

impl<'i, 'a> lightningcss::visitor::Visitor<'i> for DependencyCollector<'a> {
  type Error = Diagnostic;

  fn visit_types(&self) -> lightningcss::visitor::VisitTypes {
    lightningcss::visit_types!(RULES | PROPERTIES | URLS)
  }

  fn visit_rule(&mut self, rule: &mut lightningcss::rules::CssRule<'i>) -> Result<(), Self::Error> {
    if let CssRule::Import(import) = rule {
      let target = self.import_target(import)?;
      self.dependencies.push(Dependency {
        specifier: import.url.to_string().into_boxed_str(),
        specifier_type: SpecifierType::Url,
        priority: Priority::Sync,
        bundle_behavior: BundleBehavior::None,
        import_type: ImportType::StyleSheet,
        flags: DependencyFlags::empty(),
        target,
        loc: Some(SourceLocation {
          url: self.url.clone(),
          start: Location {
            line: import.loc.line + 1,
            column: import.loc.column,
          },
          end: Location {
            line: import.loc.line + 1,
            // Lightning CSS stores the start of the rule, not the URL's
            // range. Highlight the @import keyword with an exclusive end.
            column: import.loc.column + 7,
          },
        }),
        placeholder: None,
        resolve_from: Some(self.url.clone()),
        range: None,
        conditions: ExportsCondition::STYLE,
        resolution: DependencyResolution::None,
        concurrent_group: 0,
        custom_conditions: Default::default(),
      });

      Ok(())
    } else {
      rule.visit_children(self)
    }
  }

  fn visit_property(
    &mut self,
    property: &mut lightningcss::properties::Property<'i>,
  ) -> Result<(), Self::Error> {
    if matches!(property, lightningcss::properties::Property::Custom(_)) {
      self.in_custom_property = true;
      property.visit_children(self)?;
      self.in_custom_property = false;
      Ok(())
    } else {
      property.visit_children(self)
    }
  }

  fn visit_url(&mut self, url: &mut lightningcss::values::url::Url<'i>) -> Result<(), Self::Error> {
    if self.in_custom_property && !url.is_absolute() {
      return Err(Diagnostic {
        message: format!(
          "Ambiguous url('{}') in custom property. Relative paths are resolved from the location the var() is used, not where the custom property is defined. Use an absolute URL instead",
          url.url
        ),
        origin: Some("@parcel/transformer-css".into()),
        code_frames: vec![CodeFrame {
          code: None,
          language: Some(AssetType::Css),
          url: Some(self.url.clone()),
          code_highlights: vec![CodeHighlight {
            message: None,
            start: Location {
              line: url.loc.line,
              column: url.loc.column,
            },
            end: Location {
              line: url.loc.line,
              column: url.loc.column,
            },
          }],
        }],
        documentation_url: Some("https://parceljs.org/languages/css/#url()".into()),
        hints: if let Some(url) = self
          .url
          .join(&url.url)
          .relative(&SourceUrl::from_directory_path(&self.project_root))
        {
          vec![format!("Replace with: url(/{})", url)]
        } else {
          Vec::new()
        },
        severity: DiagnosticSeverity::Error,
      });
    }

    let dep = Dependency {
      specifier: url.url.to_string().into_boxed_str(),
      specifier_type: SpecifierType::Url,
      priority: Priority::Lazy,
      bundle_behavior: BundleBehavior::None,
      import_type: ImportType::Url,
      flags: DependencyFlags::empty(),
      target: self.unconditional_target.clone(),
      loc: Some(SourceLocation {
        url: self.url.clone(),
        start: Location {
          line: url.loc.line,
          column: url.loc.column,
        },
        end: Location {
          line: url.loc.line,
          column: url.loc.column,
        },
      }),
      placeholder: None,
      resolve_from: Some(self.url.clone()),
      range: None,
      conditions: ExportsCondition::empty(),
      resolution: DependencyResolution::None,
      concurrent_group: 0,
      custom_conditions: Default::default(),
    };

    // Whether the url() is an image or references an element (e.g. a mask or filter) depends on
    // the property, which isn't known here, so an SVG keeps both the document and the element.
    let dep_index = self.dependencies.len() as u32;
    for symbol in dep.url_reference_symbols(UrlReference::Document) {
      self.imports.push(ImportedSymbol {
        dep_index,
        symbol,
        resolved: parcel_core::SymbolResolution::None,
        owners: Vec::new(),
        members: None,
      });
    }
    self.dependencies.push(dep);

    Ok(())
  }
}

pub struct StyleAttrTransformer {}

impl Transformer for StyleAttrTransformer {
  fn transform(
    &self,
    mut asset: Asset,
    ctx: &parcel_core::PluginContext,
  ) -> Result<Asset, DiagnosticList> {
    asset.target = Target::normalize(&asset.target, &asset.ty);
    let options = ctx.options;
    let code = asset.content.read()?;
    let code = std::str::from_utf8(&code)?;
    let mut attr = StyleAttribute::parse(
      code,
      ParserOptions {
        filename: asset.loc.url.stable_id(&options.project_root),
        ..Default::default()
      },
    )
    .map_err(|err| convert_error(Some(asset.loc.url.clone()), err))?;

    attr.minify(MinifyOptions {
      targets: Targets {
        browsers: if asset.target.environment.is_browser() {
          let browsers = &asset.target.engines.browsers;
          Some(Browsers {
            chrome: browsers.chrome.map(convert_version),
            firefox: browsers.firefox.map(convert_version),
            safari: browsers.safari.map(convert_version),
            ie: browsers.ie.map(convert_version),
            ios_saf: browsers.ios_saf.map(convert_version),
            android: browsers.android.map(convert_version),
            edge: browsers.edge.map(convert_version),
            opera: browsers.opera.map(convert_version),
            samsung: browsers.samsung.map(convert_version),
          })
        } else {
          None
        },
        ..Default::default()
      },
      ..Default::default()
    });

    attr.visit(&mut DependencyCollector {
      dependencies: &mut asset.dependencies,
      imports: &mut asset.symbols.imports,
      target: asset.target.clone(),
      unconditional_target: asset.target.clone(),
      import_index: 0,
      url: asset.loc.url.clone(),
      project_root: options.project_root.clone(),
      in_custom_property: false,
    })?;

    asset.content = Arc::new(StyleAttrContent {
      source_size: code.len(),
      attr: attr.into_owned(),
    });
    Ok(asset)
  }
}
