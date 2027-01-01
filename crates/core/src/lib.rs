mod asset;
mod asset_graph;
mod asset_ids;
mod bundle;
mod bundle_graph;
mod bundler;
mod chunked_text;
mod config;
mod content;
mod context;
mod defines;
mod dependency;
mod diagnostic;
mod entry;
mod fs;
mod invalidations;
mod linker;
mod location;
mod namer;
mod optimizer;
mod options;
mod packaging;
mod path;
mod reporter;
mod request;
mod resolver;
mod source_map;
mod target;
mod transformer;

use std::{
  collections::{HashMap, HashSet},
  path::Path,
  sync::Arc,
};

use crossbeam_channel::bounded;
use fixedbitset::FixedBitSet;

pub use asset::*;
pub use asset_graph::{
  AssetGraph, AssetGraphBuilder, AssetIndex, AssetNode, AssetNodeIndex, ResolvedDependencies,
};
pub use asset_ids::AssetIds;
pub use bundle::*;
pub use bundle_graph::*;
pub use bundler::*;
pub use chunked_text::{ChunkedText, ChunkedTextContent};
pub use config::*;
pub use content::*;
pub use context::PluginContext;
pub use defines::Defines;
pub use dependency::*;
pub use diagnostic::*;
pub use entry::*;
pub use fs::*;
pub use invalidations::*;
pub use linker::{
  CodePart, GenerateDependency, GeneratedCode, GeneratedFor, GeneratedModule, LinkDependency,
  LinkKey, LinkTable, Linker,
};
pub use location::*;
pub use namer::*;
pub use optimizer::Optimizer;
pub use options::*;
pub use packaging::{InlineBundleCache, get_bundle_content};
use packaging::{Packaged, PrevBundle, bundle_content};
pub use parcel_sourcemap::SourceMap as InputSourceMap;
pub use path::{PathId, SubPath};
pub use reporter::*;
pub use resolver::{LoadContent, ModuleGenerator, Resolver};
pub use source_map::{bundle_source_root, compose_source_map, input_source_map};
pub use target::*;
pub use transformer::Transformer;

/// Builds a `PluginFactory` from the options plugins see while they initialize.
///
/// `Parcel::new` wraps the input file system in a [`TrackingFileSystem`] and hands it to this
/// builder as the options' `input_fs`, so that files read by the factory (extended configs, plugin
/// lookups) and by plugins initializing are tracked alongside the files core reads directly. The
/// builder is stored so `Parcel` can rebuild itself from scratch when a configuration file changes.
pub type FactoryBuilder = dyn Fn(Arc<ParcelOptions>) -> Box<dyn PluginFactory>;

const OUTPUT_WRITER_THREADS: usize = 4;

pub struct Parcel {
  asset_graph_builder: AssetGraphBuilder,
  pub config: Arc<ParcelConfig>,
  pub options: Arc<ParcelOptions>,
  /// The shared file-system cache used as `options.input_fs`. Stale entries are dropped from it in
  /// `invalidate` so the resolver, transformers, and JS environment all see fresh data on rebuild.
  cached_fs: Arc<CachedFileSystem>,
  /// Metadata from the previous bundle pass used to detect which bundles need re-packaging.
  /// Keyed by the bundle's template dist path.
  prev_bundles: HashMap<PathId, PrevBundle>,
  /// As `prev_bundles`, for inline bundles (which have no dist path), keyed by bundle id.
  /// A dirty inline bundle re-packages every bundle its content is embedded in.
  prev_inline_bundles: HashMap<u64, Vec<AssetIndex>>,
  /// The files entry resolvers generated in the previous build, with hashes of their contents, so
  /// unchanged files aren't written again and files no longer generated are deleted.
  prev_outputs: HashMap<PathId, u64>,
  /// The entries each entry resolver resolved, which it generates outputs for from each finished
  /// build.
  entry_resolutions: Vec<ResolvedEntries>,
  /// Original constructor inputs, retained so the build can be recreated from scratch when a
  /// configuration file changes.
  entries: Vec<String>,
  build_options: BuildOptions,
  make_factory: Arc<FactoryBuilder>,
  /// Files read while loading configuration during `Parcel::new`, plus everything read by JS
  /// runtimes since. A change to any of them requires a full rebuild rather than an incremental
  /// one.
  config_invalidations: InvalidationMap,
  /// Files read by namers, linkers and optimizers through `options.bundle_fs()`. A change to any
  /// of them names, links and packages every bundle again, without transforming any asset again.
  bundle_invalidations: InvalidationMap,
  /// Whether the next build packages every bundle again, because of `bundle_invalidations`.
  repackage: bool,
}

#[derive(Debug)]
pub struct BuildResult<'a> {
  pub bundle_graph: BundleGraph<'a>,
  pub changed_assets: Vec<AssetIndex>,
  /// True when the set of bundle output paths changed compared with the previous build.
  pub output_paths_changed: bool,
  /// True when every bundle was packaged again because a file read by a namer, linker or optimizer
  /// changed. Which assets that affects isn't known, so there is no incremental update.
  pub repackaged: bool,
}

impl<'a> BuildResult<'a> {
  pub fn changed_assets(&'a self) -> Vec<(AssetIndex, &'a Asset)> {
    self
      .changed_assets
      .iter()
      .filter_map(|index| Some((*index, self.bundle_graph.asset_graph.asset(*index))))
      .collect()
  }
}

/// The outcome of [`Parcel::invalidate`].
#[derive(Debug, Default)]
pub struct InvalidateResult {
  /// Asset indices invalidated for an incremental rebuild.
  pub affected: HashSet<AssetNodeIndex>,
  /// True if a configuration file changed and the `Parcel` was rebuilt from scratch. In that case
  /// `affected` is empty and the next `build()` performs a full build.
  pub config_changed: bool,
  /// True if a file read by a namer, linker or optimizer changed, so the next `build()` names, links
  /// and packages every bundle again.
  pub repackage: bool,
}

impl InvalidateResult {
  /// Whether the next `build()` will produce different output (and is therefore worth running).
  pub fn needs_rebuild(&self) -> bool {
    self.config_changed || self.repackage || !self.affected.is_empty()
  }
}

impl Parcel {
  pub fn new(
    entries: &Vec<String>,
    options: BuildOptions,
    make_factory: Arc<FactoryBuilder>,
  ) -> Result<Parcel, DiagnosticList> {
    // Keep the original constructor inputs so the build can be recreated on a config change.
    let build_options = options.clone();

    // Wrap the input file system in a shared cache used for the whole build, so the resolver,
    // transformers, and JS environment all read through one warm cache that we invalidate centrally.
    let cached_fs = Arc::new(CachedFileSystem::new(options.input_fs.clone()));

    // Route all configuration-time reads (entries, dotenv, .parcelrc and its extends, plugin
    // lookups done by the factory) through a tracker (over the cache) so we learn which files were
    // consulted while still warming the cache.
    let tracker = Arc::new(TrackingFileSystem::new(cached_fs.clone()));
    let mut options = options;
    options.input_fs = tracker.clone();

    let expanded_entries = expand_entries(entries, &options)?;
    let project_root = find_project_root(&*options.input_fs, &expanded_entries, options.cwd);

    let mut env = options.env.clone();
    load_dotenv(project_root, &*options.input_fs, &mut env)?;

    let content_hash = options
      .content_hash
      .unwrap_or(options.mode == BuildMode::Production);

    // The options plugins see while they initialize, which happens while the configuration is
    // loading: before the reporters it names exist, so their logs go only to the reporters the
    // build was given, such as the CLI's. Those are also the ones that report it if loading
    // fails. Files plugins read go through the tracker, so a change to one rebuilds the `Parcel`
    // and initializes them again.
    let config_reporters = Reporters::new(options.reporters.clone(), options.log_level.clone());
    let default_target_options = DefaultTargetOptions::new(&options);
    let config_options = Arc::new(ParcelOptions {
      env: env.clone(),
      mode: options.mode.clone(),
      log_level: options.log_level.clone(),
      project_root,
      input_fs: tracker.clone(),
      output_fs: options.output_fs.clone(),
      cwd: options.cwd,
      hmr: options.hmr.clone(),
      reporters: config_reporters.clone(),
      content_hash,
      plugin_tracker: None,
      bundle_tracker: None,
      default_target_options: default_target_options.clone(),
    });
    config_reporters.attach(Arc::downgrade(&config_options));
    let factory = make_factory(config_options.clone());
    let factory: &dyn PluginFactory = &*factory;

    let config_file = options
      .config
      .as_ref()
      .map(|c| options.cwd.join(Path::new(c)))
      .unwrap_or_else(|| project_root.child(".parcelrc"));
    let config = Arc::new(
      if options
        .input_fs
        .kind(config_file)
        .contains(FileKind::IS_FILE)
      {
        ParcelConfig::read(&*options.input_fs, config_file, factory)?
      } else {
        factory.config("@parcel/config-default", config_file, None)?
      },
    );

    // Files entry resolvers read are tracked like configuration: changing one, e.g. creating a
    // file a framework generates a default for, resolves the entries again.
    let (resolved_entries, entry_resolutions) =
      resolve_entries_with_resolvers(&expanded_entries, &config.entry_resolvers, &config_options)?;

    // The default resolver's glob and kind checks only track deletion of existing entries.
    // Keep any explicit reads by plugins, even when the file they read is itself an entry.
    let mut invalidations = tracker.take();
    for entry in resolved_entries.iter().filter(|entry| entry.is_file()) {
      if let Ok(path) = entry.url.to_file_path() {
        // A resolver may return a file without probing it. Deleting it still changes the entries.
        invalidations.invalidate_on_file_delete(path);
      }
    }
    let mut config_invalidations = InvalidationMap::default();
    config_invalidations.add(AssetNodeIndex(0), invalidations);

    let mut reporters = config.reporters.clone();
    reporters.extend(options.reporters.into_iter());
    let reporters = Reporters::new(reporters, options.log_level.clone());
    let options = Arc::new(ParcelOptions {
      env,
      mode: options.mode,
      log_level: options.log_level,
      project_root,
      input_fs: cached_fs.clone(),
      output_fs: options.output_fs,
      cwd: options.cwd,
      hmr: options.hmr,
      reporters: reporters.clone(),
      content_hash,
      plugin_tracker: Some(Arc::new(TrackingFileSystem::new(cached_fs.clone()))),
      bundle_tracker: Some(Arc::new(TrackingFileSystem::new(cached_fs.clone()))),
      default_target_options,
    });

    // Weak, so the options may own the reporters without the two keeping each
    // other alive forever.
    reporters.attach(Arc::downgrade(&options));
    let warnings = factory.take_warnings();
    if !warnings.is_empty() {
      reporters.log_diagnostics(LogLevel::Warn, &warnings);
    }

    Ok(Parcel {
      asset_graph_builder: AssetGraphBuilder::new(
        resolved_entries,
        config.clone(),
        options.clone(),
      ),
      config,
      options,
      cached_fs,
      prev_bundles: HashMap::new(),
      prev_inline_bundles: HashMap::new(),
      prev_outputs: HashMap::new(),
      entry_resolutions,
      entries: entries.clone(),
      build_options,
      make_factory,
      config_invalidations,
      bundle_invalidations: InvalidationMap::default(),
      repackage: false,
    })
  }

  pub fn project_root(&self) -> PathId {
    self.options.project_root
  }

  /// The entries, resolved with their targets.
  pub fn entries(&self) -> &[Entry] {
    self.asset_graph_builder.entries()
  }

  /// Marks files as changed ahead of the next `build()`.
  ///
  /// `changed` are files that were modified or deleted; `created` are newly created files. If any
  /// of them was read while loading configuration (`.parcelrc`, `.env`, etc.) — or, for created
  /// files, matches a tracked glob / ancestor-config pattern — the entire `Parcel` is rebuilt from
  /// scratch in place and the result reports `config_changed`. Otherwise only the affected assets
  /// are invalidated for an incremental rebuild.
  pub fn invalidate(
    &mut self,
    changed: &[PathId],
    created: &[PathId],
    deleted: &[PathId],
  ) -> Result<InvalidateResult, DiagnosticList> {
    // JS runtimes cache modules and any state derived from what they read, which can't be
    // invalidated piecemeal, so their reads are treated like configuration. Runtimes record the
    // same reads again on later builds (e.g. resolving each `require`), so drop the repeats.
    if let Some(tracker) = &self.options.plugin_tracker {
      self
        .config_invalidations
        .add(AssetNodeIndex(0), tracker.take());
      self.config_invalidations.dedup();
    }

    if self.is_config_change(changed, created, deleted) {
      self.reset()?;
      return Ok(InvalidateResult {
        affected: HashSet::new(),
        config_changed: true,
        repackage: false,
      });
    }

    // Unlike configuration, these reads don't rebuild from scratch. Once they match, the map starts
    // over: namers and linkers run on every build, and the next build packages, so optimizes, every
    // bundle, so they read all they depend on again.
    if let Some(tracker) = &self.options.bundle_tracker {
      self
        .bundle_invalidations
        .add(AssetNodeIndex(0), tracker.take());
      self.bundle_invalidations.dedup();
    }
    if !self
      .bundle_invalidations
      .invalidate(changed, created, deleted)
      .is_empty()
    {
      self.repackage = true;
      self.bundle_invalidations = InvalidationMap::default();
    }

    let paths: Vec<PathId> = changed
      .iter()
      .chain(created)
      .chain(deleted)
      .copied()
      .collect();
    self.cached_fs.invalidate(paths);

    let affected = self
      .asset_graph_builder
      .invalidate(changed, created, deleted);
    Ok(InvalidateResult {
      affected: affected.into_iter().collect(),
      config_changed: false,
      repackage: self.repackage,
    })
  }

  /// Recreates the `Parcel` from its original inputs so the next `build()` is a full build.
  pub fn reset(&mut self) -> Result<(), DiagnosticList> {
    // Recreate first; on failure (e.g. an invalid config edit) leave `self` untouched so the
    // last good build remains usable.
    let mut parcel = Parcel::new(
      &self.entries,
      self.build_options.clone(),
      self.make_factory.clone(),
    )?;
    // Keep the previous bundle metadata so the full rebuild still deletes output files whose
    // bundles no longer exist.
    parcel.prev_bundles = std::mem::take(&mut self.prev_bundles);
    parcel.prev_inline_bundles = std::mem::take(&mut self.prev_inline_bundles);
    parcel.prev_outputs = std::mem::take(&mut self.prev_outputs);
    *self = parcel;
    Ok(())
  }

  /// Returns true if any of the changed/created files was read while loading configuration.
  pub fn is_config_change(
    &self,
    changed: &[PathId],
    created: &[PathId],
    deleted: &[PathId],
  ) -> bool {
    !self
      .config_invalidations
      .invalidate(changed, created, deleted)
      .is_empty()
  }

  pub fn build(&mut self) -> Result<BundleGraph<'_>, DiagnosticList> {
    Ok(self.build_with_changes()?.bundle_graph)
  }

  pub fn build_with_changes(&mut self) -> Result<BuildResult<'_>, DiagnosticList> {
    // Cloned up front so the events below borrow nothing from `self`, which the
    // build result holds for as long as it lives.
    let reporters = self.options.reporters.clone();
    reporters.build_start();
    let start = std::time::Instant::now();

    match self.build_uninstrumented() {
      Ok(result) => {
        reporters.build_success(BuildSuccess {
          bundle_graph: &result.bundle_graph,
          changed_assets: &result.changed_assets,
          build_time: start.elapsed(),
        });
        Ok(result)
      }
      Err(error) => {
        reporters.build_failure(&error);
        Err(error)
      }
    }
  }

  /// The build itself, without the reporter events around it.
  fn build_uninstrumented(&mut self) -> Result<BuildResult<'_>, DiagnosticList> {
    let retargeted = self.cached_fs.retargeted_symlinks();
    if !retargeted.is_empty() {
      self.invalidate(&retargeted, &[], &[])?;
    }
    let result = self.asset_graph_builder.build_with_changes()?;
    let changed_assets = result.changed_assets;
    let repackaged = self.repackage;
    let (bundle_graph, output_paths_changed) = bundle_and_package(
      result.asset_graph,
      &self.config,
      &self.options,
      &changed_assets,
      &result.changed_requests,
      repackaged,
      &mut self.prev_bundles,
      &mut self.prev_inline_bundles,
    )?;
    write_generated_outputs(
      &bundle_graph,
      &self.entry_resolutions,
      &self.options,
      &mut self.prev_outputs,
    )?;
    // Cleared once packaging succeeds, so the build after a failed one still packages every bundle.
    self.repackage = false;

    Ok(BuildResult {
      bundle_graph,
      changed_assets,
      output_paths_changed,
      repackaged,
    })
  }

  pub fn build_owned(self) -> Result<BundleGraph<'static>, DiagnosticList> {
    let reporters = self.options.reporters.clone();
    reporters.build_start();
    let start = std::time::Instant::now();

    let Parcel {
      asset_graph_builder,
      config,
      options,
      mut prev_bundles,
      mut prev_inline_bundles,
      mut prev_outputs,
      entry_resolutions,
      ..
    } = self;

    let result = match asset_graph_builder.build_owned_with_changes() {
      Ok(result) => result,
      Err(error) => {
        reporters.build_failure(&error);
        return Err(error);
      }
    };

    let (bundle_graph, _) = match bundle_and_package(
      result.asset_graph,
      &config,
      &options,
      &result.changed_assets,
      &result.changed_requests,
      false,
      &mut prev_bundles,
      &mut prev_inline_bundles,
    )
    .and_then(|result| {
      write_generated_outputs(&result.0, &entry_resolutions, &options, &mut prev_outputs)?;
      Ok(result)
    }) {
      Ok(bundle_graph) => bundle_graph,
      Err(error) => {
        reporters.build_failure(&error);
        return Err(error);
      }
    };

    reporters.build_success(BuildSuccess {
      bundle_graph: &bundle_graph,
      changed_assets: &result.changed_assets,
      build_time: start.elapsed(),
    });

    Ok(bundle_graph)
  }
}

fn bundle_and_package<'a>(
  asset_graph: AssetGraph<'a>,
  config: &ParcelConfig,
  options: &ParcelOptions,
  changed_assets: &[AssetIndex],
  changed_requests: &[AssetIndex],
  repackage: bool,
  prev_bundles: &mut HashMap<PathId, PrevBundle>,
  prev_inline_bundles: &mut HashMap<u64, Vec<AssetIndex>>,
) -> Result<(BundleGraph<'a>, bool), DiagnosticList> {
  // Group assets into bundles.
  let source_count = asset_graph.assets.len();
  let mut bundle_graph = bundle(asset_graph, config, options)?;
  // Decide what importers see for dependencies that need generated modules.
  let links = linker::link(&bundle_graph, &config.linkers, options)?;
  bundle_graph.set_links(links);
  let bundles = &bundle_graph.bundles;

  // Diff the new bundle graph against the previous build's metadata to find dirty bundles.
  // A bundle is dirty if it's new, its asset composition changed, or the packaged output of any
  // of its assets, or of an asset it embeds, may have changed: they were re-transformed, their
  // imports resolve differently, or other assets request different symbols from them. Bundles
  // are tracked by their template path (the namer's output), which is stable across builds, and
  // inline bundles by id since they aren't written.
  let mut changed = FixedBitSet::with_capacity(bundle_graph.asset_graph.assets.len());
  changed.extend(
    changed_assets
      .iter()
      .chain(changed_requests)
      .map(|asset| asset.index()),
  );
  let mut new_prev_inline: HashMap<u64, Vec<AssetIndex>> = HashMap::new();
  let mut dirty = vec![false; bundles.len()];
  let mut sorted_assets = Vec::with_capacity(bundles.len());

  for (bundle_index, bundle) in bundles.iter().enumerate() {
    // Synthetic indices and retargeted imports are local to this bundling pass. Until
    // we track their identities across builds, don't reuse these bundles in either
    // direction (including the rebuild that rejoins a previously split module).
    if bundle_graph.asset_graph.assets.len() > source_count
      && (bundle.assets.iter().any(|&i| {
        i.index() >= source_count
          || bundle_graph
            .asset_graph
            .asset(i)
            .flags
            .contains(AssetFlags::HAS_SPLIT_IMPORTS)
      }) || (bundle_graph.linked_modules(bundle)).any(|module| {
        module
          .referenced_assets()
          .any(|i| i.index() >= source_count)
      }))
    {
      dirty[bundle_index] = true;
      sorted_assets.push((None, 0));
      continue;
    }
    let mut assets = bundle.assets.clone();
    assets.sort_unstable();

    let links = bundle_graph.links().hash_bundle(bundle.id, &assets);
    // TODO: track links of inline bundles too. Nothing links dependencies of assets in them yet.
    let (prev_assets, prev_links) = if bundle.bundle_behavior == BundleBehavior::Inline {
      (prev_inline_bundles.get(&bundle.id), links)
    } else {
      match prev_bundles.get(&bundle.dist_path.unwrap()) {
        Some(prev) => (prev.assets.as_ref(), prev.links),
        None => (None, links),
      }
    };

    dirty[bundle_index] = match prev_assets {
      None => true,
      Some(prev_assets) => {
        *prev_assets != assets
          || prev_links != links
          || bundle.assets.iter().any(|i| changed.contains(i.index()))
          || (!changed.is_clear()
            && bundle_content(&bundle_graph, bundle).is_some_and(|content| {
              content
                .embedded_assets(&bundle_graph, bundle)
                .iter()
                .any(|i| changed.contains(i.index()))
            }))
      }
    };

    if bundle.bundle_behavior == BundleBehavior::Inline {
      new_prev_inline.insert(bundle.id, assets.clone());
    }
    sorted_assets.push((Some(assets), links));
  }

  // An inline bundle's content is embedded in the bundles referencing it rather than written
  // to its own file, so a dirty inline bundle must re-package every bundle that embeds it,
  // transitively (inline bundles can nest).
  let mut inline_embeds: HashMap<AssetIndex, Vec<usize>> = HashMap::new();
  for (asset_index, bundle_index) in bundle_graph.bundle_dependencies() {
    if bundles[bundle_index].bundle_behavior == BundleBehavior::Inline {
      inline_embeds
        .entry(asset_index)
        .or_default()
        .push(bundle_index);
    }
  }
  if !inline_embeds.is_empty() {
    loop {
      let mut changed = false;
      for (bundle_index, bundle) in bundles.iter().enumerate() {
        if dirty[bundle_index] {
          continue;
        }
        let embeds_dirty_inline = bundle.assets.iter().any(|asset| {
          inline_embeds
            .get(asset)
            .is_some_and(|embedded| embedded.iter().any(|&index| dirty[index]))
        });
        if embeds_dirty_inline {
          dirty[bundle_index] = true;
          changed = true;
        }
      }
      if !changed {
        break;
      }
    }
  }

  // Adding or removing bundles can change what other bundles contain (e.g. which bundles a
  // loader loads) without changing their assets, so re-package every bundle. Changes to final
  // names alone are handled while packaging, through declared dependencies.
  let template_paths: HashSet<PathId> = bundles
    .iter()
    .filter(|bundle| bundle.bundle_behavior != BundleBehavior::Inline)
    .map(|bundle| bundle.dist_path.unwrap())
    .collect();
  let output_paths_changed = prev_bundles.len() != template_paths.len()
    || prev_bundles
      .keys()
      .any(|template| !template_paths.contains(template));
  if output_paths_changed || repackage {
    dirty.fill(true);
  }

  *prev_inline_bundles = new_prev_inline;

  // The hash of the content that named each bundle, if it was named by its own content.
  let mut content_hashes: Vec<Option<u128>> = vec![None; bundles.len()];
  if dirty
    .iter()
    .zip(bundles)
    .any(|(&dirty, bundle)| dirty && bundle.bundle_behavior != BundleBehavior::Inline)
  {
    // Create each output directory once before packaging starts. Library builds can emit
    // thousands of bundles into a much smaller number of shared directories, so calling
    // create_dir_all for every bundle adds significant filesystem metadata overhead.
    let mut output_dirs = HashSet::new();
    for template in &template_paths {
      let parent = template.parent().ok_or_else(|| {
        Diagnostic::from_message(format!("{:?} has no parent directory", template))
      })?;
      output_dirs.insert(parent);
    }

    for dir in output_dirs {
      options
        .output_fs
        .create_dir_all(dir)
        .map_err(|e| Diagnostic::from_message(format!("Failed to create {:?}: {}", dir, e)))?;
    }

    let packaged = std::thread::scope(|scope| -> Result<Packaged, DiagnosticList> {
      let writer_count = OUTPUT_WRITER_THREADS;
      let (sender, receiver) = bounded::<(Arc<dyn Content>, PathId)>(writer_count * 2);
      let mut writers = Vec::with_capacity(writer_count);

      for _ in 0..writer_count {
        let receiver = receiver.clone();
        let output_fs = &options.output_fs;
        writers.push(scope.spawn(move || -> Result<(), DiagnosticList> {
          while let Ok((content, path)) = receiver.recv() {
            if let Err(error) = content.write(&**output_fs, path) {
              return Err(error.into());
            }
          }

          Ok(())
        }));
      }
      drop(receiver);

      let package_result = packaging::package_bundles(
        config,
        &bundle_graph,
        options,
        &dirty,
        prev_bundles,
        &sender,
      );
      drop(sender);

      for writer in writers {
        match writer.join() {
          Ok(Ok(())) => {}
          Ok(Err(error)) => return Err(error),
          Err(panic) => std::panic::resume_unwind(panic),
        }
      }

      package_result
    })?;

    content_hashes = packaged.content_hashes;
  } else {
    // Nothing changed, so every bundle keeps its previous name.
    for (index, bundle) in bundles.iter().enumerate() {
      if let Some(prev) = prev_bundles.get(&bundle.dist_path.unwrap())
        && bundle.bundle_behavior != BundleBehavior::Inline
        && prev.final_path != bundle.dist_path.unwrap()
      {
        bundle.set_final_path(prev.final_path);
        content_hashes[index] = prev.content_hash;
      }
    }
  }

  // Delete output files (and their sourcemaps) that no bundle writes to anymore.
  let final_paths: HashSet<PathId> = bundles
    .iter()
    .filter(|bundle| bundle.bundle_behavior != BundleBehavior::Inline)
    .map(|bundle| bundle.dist_path())
    .collect();
  for prev in prev_bundles.values() {
    if !final_paths.contains(&prev.final_path) {
      for stale in [prev.final_path, prev.final_path.add_extension("map")] {
        match options.output_fs.remove_file(stale) {
          Ok(()) => {}
          Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
          Err(e) => {
            return Err(
              Diagnostic::from_message(format!("Failed to remove stale {:?}: {}", stale, e)).into(),
            );
          }
        }
      }
    }
  }

  *prev_bundles = bundles
    .iter()
    .zip(sorted_assets)
    .zip(content_hashes)
    .filter(|((bundle, _), _)| bundle.bundle_behavior != BundleBehavior::Inline)
    .map(|((bundle, (assets, links)), content_hash)| {
      (
        bundle.dist_path.unwrap(),
        PrevBundle {
          assets,
          final_path: bundle.dist_path(),
          content_hash,
          links,
        },
      )
    })
    .collect();

  Ok((bundle_graph, output_paths_changed))
}

/// Writes the files entry resolvers generate from the finished build, skipping those whose
/// contents didn't change, and deletes those the previous build generated but this one doesn't.
fn write_generated_outputs(
  bundle_graph: &BundleGraph,
  entry_resolutions: &[ResolvedEntries],
  options: &ParcelOptions,
  prev_outputs: &mut HashMap<PathId, u64>,
) -> Result<(), DiagnosticList> {
  let bundle_paths: HashSet<PathId> = bundle_graph
    .bundles
    .iter()
    .filter(|bundle| bundle.bundle_behavior != BundleBehavior::Inline)
    .map(|bundle| bundle.dist_path())
    .collect();

  let mut outputs: HashMap<PathId, u64> = HashMap::new();
  for resolved in entry_resolutions {
    let entries = resolved.built(bundle_graph);
    for output in resolved
      .resolver
      .generate_outputs(&entries, bundle_graph, options)?
    {
      if bundle_paths.contains(&output.path) {
        return Err(
          Diagnostic::from_message(format!(
            "An entry resolver generated {:?}, which is also a bundle's output",
            output.path
          ))
          .into(),
        );
      }
      let hash = xxhash_rust::xxh3::xxh3_64(&output.contents);
      if outputs.insert(output.path, hash).is_some() {
        return Err(
          Diagnostic::from_message(format!("{:?} was generated more than once", output.path))
            .into(),
        );
      }
      // A file that was deleted since it was written is written again.
      if prev_outputs.get(&output.path) == Some(&hash)
        && options
          .output_fs
          .kind(output.path)
          .contains(FileKind::IS_FILE)
      {
        continue;
      }
      let write = || -> std::io::Result<()> {
        if let Some(parent) = output.path.parent() {
          options.output_fs.create_dir_all(parent)?;
        }
        options.output_fs.write(output.path, &output.contents)
      };
      write().map_err(|e| {
        Diagnostic::from_message(format!("Failed to write {:?}: {}", output.path, e))
      })?;
    }
  }

  for &stale in prev_outputs.keys() {
    // A file a bundle writes now is no longer stale.
    if outputs.contains_key(&stale) || bundle_paths.contains(&stale) {
      continue;
    }
    match options.output_fs.remove_file(stale) {
      Ok(()) => {}
      Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
      Err(e) => {
        return Err(
          Diagnostic::from_message(format!("Failed to remove stale {:?}: {}", stale, e)).into(),
        );
      }
    }
  }

  *prev_outputs = outputs;
  Ok(())
}

pub fn build(
  entries: &Vec<String>,
  options: BuildOptions,
  make_factory: Arc<FactoryBuilder>,
) -> Result<BundleGraph<'static>, DiagnosticList> {
  let parcel = Parcel::new(entries, options, make_factory)?;
  parcel.build_owned()
}

// By default, bitflags serializes as a string, but we want the raw number instead.
macro_rules! impl_bitflags_serde {
  ($t: ty) => {
    impl Serialize for $t {
      fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
      where
        S: serde::Serializer,
      {
        self.bits().serialize(serializer)
      }
    }

    impl<'de> Deserialize<'de> for $t {
      fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
      where
        D: serde::Deserializer<'de>,
      {
        let bits = Deserialize::deserialize(deserializer)?;
        Ok(<$t>::from_bits_truncate(bits))
      }
    }
  };
}

pub(crate) use impl_bitflags_serde;

fn load_dotenv(
  project_root: PathId,
  fs: &dyn FileSystem,
  env: &mut HashMap<String, String>,
) -> Result<(), DiagnosticList> {
  // Highest precedence first (first writer wins via or_insert):
  //   .env.{mode}.local > .env.local > .env.{mode} > .env
  // An unset NODE_ENV is treated as development, like Parcel 2.
  let node_env = env.get("NODE_ENV").map_or("development", String::as_str);
  let mut files: Vec<String> = Vec::new();
  files.push(format!(".env.{}.local", node_env));
  // Don't include `.env.local` in the test environment, since tests
  // are normally expected to produce the same results for everyone.
  if node_env != "test" {
    files.push(".env.local".to_string());
  }
  files.push(format!(".env.{}", node_env));
  files.push(".env".to_string());

  for file in &files {
    let path = project_root.child(file);
    if fs.kind(path) == FileKind::IS_FILE {
      let content = fs.read(path)?;
      let iter = dotenvy::from_read_iter(std::io::BufReader::new(std::io::Cursor::new(content)));
      for item in iter {
        if let Ok((key, value)) = item {
          env.entry(key).or_insert(value);
        }
      }
    }
  }

  Ok(())
}

#[cfg(test)]
mod tests {
  use super::load_dotenv;
  use crate::{FileSystem, MemoryFileSystem, PathId};
  use std::{collections::HashMap, path::Path};

  #[test]
  fn dotenv_local_overrides_base() {
    let fs = MemoryFileSystem::new();
    fs.create_dir(PathId::new(Path::new("/root"))).unwrap();
    fs.write(PathId::new(Path::new("/root/.env")), &b"FOO=base".to_vec())
      .unwrap();
    fs.write(
      PathId::new(Path::new("/root/.env.local")),
      &b"FOO=local".to_vec(),
    )
    .unwrap();

    let mut env = HashMap::new();
    load_dotenv(PathId::new(Path::new("/root")), &fs, &mut env).unwrap();

    assert_eq!(env.get("FOO").map(String::as_str), Some("local"));
  }

  #[test]
  fn dotenv_mode_local_overrides_everything() {
    let fs = MemoryFileSystem::new();
    fs.create_dir(PathId::new(Path::new("/root"))).unwrap();
    fs.write(PathId::new(Path::new("/root/.env")), &b"FOO=base".to_vec())
      .unwrap();
    fs.write(
      PathId::new(Path::new("/root/.env.local")),
      &b"FOO=local".to_vec(),
    )
    .unwrap();
    fs.write(
      PathId::new(Path::new("/root/.env.production")),
      &b"FOO=production".to_vec(),
    )
    .unwrap();
    fs.write(
      PathId::new(Path::new("/root/.env.production.local")),
      &b"FOO=production-local".to_vec(),
    )
    .unwrap();

    let mut env = HashMap::new();
    env.insert("NODE_ENV".to_string(), "production".to_string());
    load_dotenv(PathId::new(Path::new("/root")), &fs, &mut env).unwrap();

    assert_eq!(env.get("FOO").map(String::as_str), Some("production-local"));
  }

  #[test]
  fn dotenv_defaults_to_development() {
    let fs = MemoryFileSystem::new();
    fs.create_dir(PathId::new(Path::new("/root"))).unwrap();
    fs.write(PathId::new(Path::new("/root/.env")), &b"FOO=base".to_vec())
      .unwrap();
    fs.write(
      PathId::new(Path::new("/root/.env.development")),
      &b"FOO=development\nBAR=development".to_vec(),
    )
    .unwrap();
    fs.write(
      PathId::new(Path::new("/root/.env.development.local")),
      &b"BAR=development-local".to_vec(),
    )
    .unwrap();

    let mut env = HashMap::new();
    load_dotenv(PathId::new(Path::new("/root")), &fs, &mut env).unwrap();

    assert_eq!(env.get("FOO").map(String::as_str), Some("development"));
    assert_eq!(
      env.get("BAR").map(String::as_str),
      Some("development-local")
    );
    assert_eq!(env.get("NODE_ENV"), None);
  }

  #[test]
  fn dotenv_local_skipped_in_test() {
    let fs = MemoryFileSystem::new();
    fs.create_dir(PathId::new(Path::new("/root"))).unwrap();
    fs.write(PathId::new(Path::new("/root/.env")), &b"FOO=base".to_vec())
      .unwrap();
    fs.write(
      PathId::new(Path::new("/root/.env.local")),
      &b"FOO=local".to_vec(),
    )
    .unwrap();
    fs.write(
      PathId::new(Path::new("/root/.env.test.local")),
      &b"BAR=test-local".to_vec(),
    )
    .unwrap();

    let mut env = HashMap::new();
    env.insert("NODE_ENV".to_string(), "test".to_string());
    load_dotenv(PathId::new(Path::new("/root")), &fs, &mut env).unwrap();

    assert_eq!(env.get("FOO").map(String::as_str), Some("base"));
    assert_eq!(env.get("BAR").map(String::as_str), Some("test-local"));
  }
}

#[cfg(test)]
#[path = "../tests/support/mod.rs"]
mod test_utils;
