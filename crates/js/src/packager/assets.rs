//! `ImportType::Assets`: what an import like
//! `import assets from './client' with {type: 'assets', env: 'browser'}` evaluates to, the files
//! that load the imported module in a page, for a server to render tags for.

use parcel_core::*;

/// The bundle an assets import of `asset`'s dependency `dep_index` lists the files of: the one the
/// imported module is the entry of. Code in another environment is in bundles of its own even when
/// it's imported synchronously, so the asset resolution of such a dependency names its bundle too.
pub(super) fn assets_bundle(
  bundle_graph: &BundleGraph,
  asset_index: AssetIndex,
  dep_index: usize,
) -> Option<usize> {
  match bundle_graph.dependency_resolution(asset_index, dep_index) {
    BundleGraphDependencyResolution::Bundle { bundle_index, .. } => Some(bundle_index as usize),
    BundleGraphDependencyResolution::Asset(target) => bundle_graph.first_bundle_containing(target),
    _ => None,
  }
}

/// How a page loads a file it preloads, as in `<link rel="preload" as="...">`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PreloadKind {
  Script,
  Image,
  Font,
}

/// The files that load the module `bundle_index` is the entry of: its bundle, and the bundles it
/// references, in order, other than inline ones and those in other environments, e.g. a server's
/// copy of its modules. The images and fonts its stylesheets refer to are preloaded, since the page
/// needs them to render, but not those its scripts refer to, which may only be needed later.
struct Files {
  scripts: Vec<usize>,
  preloads: Vec<(usize, PreloadKind)>,
  styles: Vec<usize>,
}

impl Files {
  fn new(bundle_graph: &BundleGraph, bundle_index: usize) -> Files {
    let mut files = Files {
      scripts: Vec::new(),
      preloads: Vec::new(),
      styles: Vec::new(),
    };
    let environment = bundle_graph.bundles[bundle_index].target.environment;
    let is_listed = |bundle: &Bundle| {
      bundle.bundle_behavior != BundleBehavior::Inline
        && bundle.target.environment.runs_in(environment)
    };
    for index in bundle_graph.referenced_bundles(bundle_index) {
      let bundle = &bundle_graph.bundles[index];
      if !is_listed(bundle) {
        continue;
      }
      match &bundle.ty {
        AssetType::Js if index == bundle_index => files.scripts.push(index),
        AssetType::Js => files.preloads.push((index, PreloadKind::Script)),
        AssetType::Css => files.styles.push(index),
        _ => {}
      }
    }
    for &style in &files.styles.clone() {
      for index in bundle_graph.bundle_dependency_targets(&bundle_graph.bundles[style]) {
        let bundle = &bundle_graph.bundles[index];
        if !is_listed(bundle) || files.preloads.iter().any(|(listed, _)| *listed == index) {
          continue;
        }
        let kind = match &bundle.ty {
          AssetType::Png
          | AssetType::Jpeg
          | AssetType::Gif
          | AssetType::WebP
          | AssetType::Tiff
          | AssetType::Bmp
          | AssetType::Ico
          | AssetType::Avif
          | AssetType::Svg => PreloadKind::Image,
          AssetType::Woff | AssetType::Woff2 | AssetType::Ttf | AssetType::Otf | AssetType::Eot => {
            PreloadKind::Font
          }
          _ => continue,
        };
        files.preloads.push((index, kind));
      }
    }
    files
  }

  fn bundles(&self) -> impl Iterator<Item = usize> + '_ {
    self
      .scripts
      .iter()
      .copied()
      .chain(self.preloads.iter().map(|(index, _)| *index))
      .chain(self.styles.iter().copied())
  }
}

/// The bundles whose URLs the assets of `bundle_index` embed (see `Content::bundle_dependencies`).
pub(super) fn assets_bundle_dependencies(
  bundle_graph: &BundleGraph,
  bundle_index: usize,
) -> Vec<usize> {
  Files::new(bundle_graph, bundle_index).bundles().collect()
}

/// Writes the module the assets of `bundle_index` evaluate to: `scripts`, the bundle itself,
/// `preloads`, the other files it loads, and `styles`, its stylesheets in cascade order. Each is a
/// list of objects with the file's `url`, and how to load it: `type: 'module'` for ES module
/// scripts, and preloads' `as`.
pub(super) fn write_assets<W: std::fmt::Write>(
  dest: &mut W,
  bundle_graph: &BundleGraph,
  bundle_index: usize,
) -> Result<(), DiagnosticList> {
  let files = Files::new(bundle_graph, bundle_index);
  let url = |index: usize| serde_json::to_string(&bundle_graph.bundles[index].absolute_url());
  let is_module =
    |index: usize| bundle_graph.bundles[index].target.output_format == OutputFormat::Esmodule;

  dest.write_str("module.exports={scripts:[")?;
  for (i, &index) in files.scripts.iter().enumerate() {
    if i > 0 {
      dest.write_char(',')?;
    }
    write!(dest, "{{url:{}", url(index)?)?;
    if is_module(index) {
      dest.write_str(",type:\"module\"")?;
    }
    dest.write_char('}')?;
  }
  dest.write_str("],preloads:[")?;
  for (i, &(index, kind)) in files.preloads.iter().enumerate() {
    if i > 0 {
      dest.write_char(',')?;
    }
    let kind = match kind {
      PreloadKind::Script => "script",
      PreloadKind::Image => "image",
      PreloadKind::Font => "font",
    };
    write!(dest, "{{url:{},as:\"{kind}\"", url(index)?)?;
    if kind == "script" && is_module(index) {
      dest.write_str(",type:\"module\"")?;
    }
    dest.write_char('}')?;
  }
  dest.write_str("],styles:[")?;
  for (i, &index) in files.styles.iter().enumerate() {
    if i > 0 {
      dest.write_char(',')?;
    }
    write!(dest, "{{url:{}}}", url(index)?)?;
  }
  dest.write_str("]}")?;
  Ok(())
}
