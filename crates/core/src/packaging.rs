//! Packages bundles into output content.
//!
//! Packagers embed other bundles' names (URLs, import specifiers) into their output. Once names
//! contain content hashes, a bundle's name is only known after it has been packaged, so bundles
//! are packaged in dependency order: a bundle is packaged only once every bundle it declared in
//! `Content::bundle_dependencies` has its final name. Bundles that embed each other's names in a
//! cycle are packaged with provisional names first, named together, and packaged again.

use std::{
  borrow::Cow,
  collections::HashMap,
  sync::{
    Arc, Mutex, OnceLock, TryLockError,
    atomic::{AtomicBool, AtomicUsize, Ordering},
  },
};

use crossbeam_channel::Sender;
use rayon::iter::{IntoParallelRefIterator, ParallelIterator};
use xxhash_rust::xxh3::Xxh3;

use crate::{
  AssetIndex, BufferContent, Bundle, BundleBehavior, BundleGraph, Content, Diagnostic,
  DiagnosticList, LinkedModule, Optimizer, ParcelOptions, PathId, config::ParcelConfig,
};

/// Packaged inline bundles, keyed by bundle index and the directory the content was packaged for.
pub type InlineBundleCache = papaya::HashMap<(usize, PathId), Arc<InlineSlot>>;

/// An inline bundle's content for one directory, once packaged.
#[derive(Default)]
pub struct InlineSlot {
  content: OnceLock<Arc<dyn Content>>,
  /// Held while the content is packaged on demand (see `package_bundle`).
  packaging: Mutex<()>,
}

/// The directory a bundle is written to, which the inline bundles it embeds are packaged for.
fn bundle_dir(bundle: &Bundle) -> PathId {
  bundle
    .dist_path()
    .parent()
    .unwrap_or(bundle.target.dist_dir)
}

/// `inline`, as packaged for embedding in a bundle in `dir`: inline content is embedded in that
/// bundle, so relative URLs inside it must resolve from there rather than from the inline bundle's
/// own (never written) path.
fn relocate(inline: &Bundle, dir: PathId) -> Cow<'_, Bundle> {
  let inline_path = inline.dist_path();
  if inline_path.parent() == Some(dir) {
    Cow::Borrowed(inline)
  } else {
    Cow::Owned(Bundle {
      dist_path: Some(dir.child(inline_path.file_name())),
      ..inline.clone()
    })
  }
}

fn inline_bundle_cache() -> InlineBundleCache {
  crate::path::read_mostly_map()
}

/// The previous build's output for a bundle, keyed by its template dist path.
pub(crate) struct PrevBundle {
  /// The bundle's assets, sorted.
  pub assets: Vec<AssetIndex>,
  /// The path the bundle was written to.
  pub final_path: PathId,
  /// The hash of the content that named the bundle, if it was named by its own content.
  pub content_hash: Option<u128>,
  /// The hash of the modules its assets' dependencies were linked to (see `LinkTable::hash_assets`).
  pub links: u64,
}

/// Declares a bundle's dependencies for the duration of its packaging.
struct PackagingGuard<'a>(&'a Bundle);

impl<'a> PackagingGuard<'a> {
  fn new(bundle: &'a Bundle, declared: Vec<u64>) -> Self {
    bundle.begin_packaging(declared);
    PackagingGuard(bundle)
  }
}

impl Drop for PackagingGuard<'_> {
  fn drop(&mut self) {
    self.0.end_packaging();
  }
}

/// The content that packages `bundle`: its first asset's. Entry facades contain no modules of
/// their own but use the entry's packager to load the shared payload and execute the requested
/// entry module.
pub(crate) fn bundle_content<'a>(
  bundle_graph: &'a BundleGraph,
  bundle: &Bundle,
) -> Option<&'a Arc<dyn Content>> {
  let first_asset = bundle.assets.first().copied().or(bundle.main_entry_asset)?;
  Some(&bundle_graph.asset_graph.asset(first_asset).content)
}

/// The content that packages a generated entry's bundle: the output a linker generated for it.
fn generated_entry_content(
  bundle_graph: &BundleGraph,
  bundle: &Bundle,
) -> Option<Arc<dyn Content>> {
  let [asset] = bundle.assets[..] else {
    return None;
  };
  let module = bundle_graph.links().generated_entry(asset)?;
  Some(Arc::new(GeneratedEntryContent(module.clone())))
}

/// A generated entry's output (see `Linker::generate_entry`), packaged with the final names of the
/// bundles it refers to.
struct GeneratedEntryContent(Arc<LinkedModule>);

impl Content for GeneratedEntryContent {
  fn read(&self) -> Result<Vec<u8>, Diagnostic> {
    Err(Diagnostic::from_message(
      "A generated entry's output is only known once it's packaged".into(),
    ))
  }

  fn ty(&self) -> crate::ContentType {
    crate::content_type!("generated-entry")
  }

  fn bundle_dependencies(&self, _bundle_graph: &BundleGraph, _bundle: &Bundle) -> Vec<usize> {
    self.0.code.bundle_refs().collect()
  }

  fn embedded_bundles(&self, _bundle_graph: &BundleGraph, _bundle: &Bundle) -> Vec<usize> {
    Vec::new()
  }

  fn package(
    &self,
    bundle_graph: &BundleGraph,
    _bundle: &Bundle,
    _get_inline_bundle_content: &dyn Fn(usize) -> Result<Arc<dyn Content>, DiagnosticList>,
    _options: &ParcelOptions,
  ) -> Result<Arc<dyn Content>, DiagnosticList> {
    let mut output = String::new();
    self.0.code.write_text(&mut output, bundle_graph)?;
    Ok(Arc::new(BufferContent::new_string(output)))
  }
}

/// The optimizers that run on `bundle`, and the bundles its packager and optimizers declared.
fn packaging_plan(
  config: &ParcelConfig,
  bundle_graph: &BundleGraph,
  bundle: &Bundle,
) -> Result<(Arc<dyn Content>, Vec<Arc<dyn Optimizer>>, Vec<usize>), DiagnosticList> {
  let content = match generated_entry_content(bundle_graph, bundle) {
    Some(content) => content,
    None => bundle_content(bundle_graph, bundle)
      .ok_or_else(|| {
        Diagnostic::from_message("Cannot package a bundle with no assets".to_string())
      })?
      .clone(),
  };

  let mut pipeline = None;
  if let Some(main) = bundle.main_entry_asset {
    pipeline = bundle_graph.asset_graph.asset(main).pipeline.clone();
  }
  // Match optimizer globs against the dist-relative name, as they were written for bundle names
  // (e.g. "*.js"), not absolute dist paths.
  let name = bundle.dist_path.unwrap().relative(&bundle.target.dist_dir);
  let optimizers: Vec<_> = config
    .optimizers
    .get_or_unnamed(Cow::Borrowed(name.to_str().unwrap()), &pipeline)
    .collect();

  let mut declared = content.bundle_dependencies(bundle_graph, bundle);
  for optimizer in &optimizers {
    declared.extend(optimizer.bundle_dependencies(bundle_graph, bundle));
  }

  Ok((content, optimizers, declared))
}

pub fn get_bundle_content(
  config: &ParcelConfig,
  bundle_graph: &BundleGraph,
  bundle_index: usize,
  options: &ParcelOptions,
  cache: &InlineBundleCache,
) -> Result<Arc<dyn Content>, DiagnosticList> {
  let bundle = &bundle_graph.bundles[bundle_index];
  package_bundle(config, bundle_graph, bundle_index, bundle, options, cache)
}

/// Packages `bundle`, which is `bundle_graph.bundles[bundle_index]`, possibly relocated to the
/// directory of the bundle it is inlined into.
fn package_bundle(
  config: &ParcelConfig,
  bundle_graph: &BundleGraph,
  bundle_index: usize,
  bundle: &Bundle,
  options: &ParcelOptions,
  cache: &InlineBundleCache,
) -> Result<Arc<dyn Content>, DiagnosticList> {
  // An inline bundle may be embedded in many bundles, so its content is cached by bundle index
  // and directory. The scheduler usually packages it before the bundles that embed it (see
  // `package_bundles`), so it's already here. Otherwise (e.g. in a naming cycle with the bundle
  // embedding it), it's packaged on demand.
  //
  // If it's already being packaged on demand, it's packaged again rather than waiting, and the
  // result isn't cached. Waiting can deadlock: packagers use rayon, so while a thread packages it
  // and waits on parallel work, it may steal another bundle's job that needs this same bundle, and
  // block on itself (or two threads may each package a bundle the other's stolen job needs).
  // Packaging is deterministic, so the content is the same.
  let slot = (bundle.bundle_behavior == BundleBehavior::Inline).then(|| {
    cache
      .pin()
      .get_or_insert_with((bundle_index, bundle_dir(bundle)), Default::default)
      .clone()
  });
  if let Some(content) = slot.as_ref().and_then(|slot| slot.content.get()) {
    return Ok(content.clone());
  }
  let packaging = slot
    .as_ref()
    .and_then(|slot| match slot.packaging.try_lock() {
      Ok(guard) => Some(guard),
      Err(TryLockError::Poisoned(err)) => Some(err.into_inner()),
      Err(TryLockError::WouldBlock) => None,
    });
  // Another thread may have finished packaging it in the meantime.
  if let Some(content) = slot.as_ref().and_then(|slot| slot.content.get()) {
    return Ok(content.clone());
  }

  let (first_content, optimizers, declared) = packaging_plan(config, bundle_graph, bundle)?;

  // Name and inline content access is checked against the declared dependencies until packaging
  // ends.
  let declared = declared
    .into_iter()
    .map(|index| bundle_graph.bundles[index].id)
    .collect();
  let _packaging = PackagingGuard::new(bundle, declared);

  let get_inline_bundle_content = |inline_index: usize| {
    let inline = &bundle_graph.bundles[inline_index];
    if !bundle.may_access(inline) {
      return Err(
        Diagnostic::from_message(format!(
          "The packager for bundle {} accessed the content of bundle {}, which it did not declare in `Content::bundle_dependencies`.",
          bundle.stable_key(),
          inline.stable_key()
        ))
        .into(),
      );
    }

    if inline.bundle_behavior != BundleBehavior::Inline {
      return get_bundle_content(config, bundle_graph, inline_index, options, cache);
    }

    let inline = relocate(inline, bundle_dir(bundle));
    package_bundle(config, bundle_graph, inline_index, &inline, options, cache)
  };

  let mut content =
    first_content.package(&bundle_graph, &bundle, &get_inline_bundle_content, options)?;

  for optimizer in optimizers {
    content = optimizer.optimize(&bundle_graph, &bundle, content, options)?;
  }

  if let (Some(slot), Some(_)) = (&slot, &packaging) {
    let _ = slot.content.set(content.clone());
  }
  Ok(content)
}

/// What packaging produced, besides the content sent to be written.
pub(crate) struct Packaged {
  /// For each bundle, the hash of the content that named it, if it was named by its own content.
  pub content_hashes: Vec<Option<u128>>,
}

/// Whether a bundle's name contains a hash of its content, so it's only known once the bundle has
/// been packaged.
pub(crate) fn is_content_hashed(bundle: &Bundle, options: &ParcelOptions) -> bool {
  options.content_hash && bundle.may_be_content_hashed() && has_one_hash_reference(bundle)
}

/// Whether the bundle's file name contains its hash reference exactly once, so the reference can
/// be replaced by the content hash. Namers opt a bundle out of content hashing by omitting it.
fn has_one_hash_reference(bundle: &Bundle) -> bool {
  let template = bundle.dist_path.unwrap();
  template
    .file_name()
    .matches(&bundle.hash_reference())
    .count()
    == 1
}

/// The bundle's path with the hash reference in its file name replaced by `hash`, formatted as 8
/// lowercase base32 characters (40 bits). Lowercase so names can't differ only by case, which
/// would collide on case-insensitive file systems.
fn hashed_path(bundle: &Bundle, hash: u128) -> PathId {
  const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
  let hash = (0..8)
    .map(|i| ALPHABET[((hash >> (i * 5)) & 31) as usize] as char)
    .collect::<String>();
  let template = bundle.dist_path.unwrap();
  let file_name = template
    .file_name()
    .replacen(&bundle.hash_reference(), &hash, 1);
  template.parent().unwrap().child(&file_name)
}

/// Packages every bundle that is dirty, or that embeds a name which changed since the previous
/// build, in dependency order, and sends the content to be written to its final path. Every
/// pending bundle has its final path set when this returns successfully.
pub(crate) fn package_bundles(
  config: &ParcelConfig,
  bundle_graph: &BundleGraph,
  options: &ParcelOptions,
  dirty: &[bool],
  prev: &HashMap<PathId, PrevBundle>,
  sender: &Sender<(Arc<dyn Content>, PathId)>,
) -> Result<Packaged, DiagnosticList> {
  let bundles = &bundle_graph.bundles;

  // Only content hashed (pending) bundles constrain the order, since only their names wait on
  // packaging.
  let pending: Vec<bool> = bundles
    .iter()
    .map(|bundle| is_content_hashed(bundle, options))
    .collect();

  // Declared dependencies of every bundle, including inline bundles, which are embedded in other
  // bundles, so their name dependencies are also their embedders' dependencies.
  // Also the inline bundles each bundle's packager embeds, which are packaged ahead of it.
  let (declared, embedded): (Vec<_>, Vec<_>) = bundles
    .par_iter()
    .map(|bundle| {
      packaging_plan(config, bundle_graph, bundle).map(|(content, _, mut declared)| {
        // Only bundles that `package` may access at all (see `Content::embedded_bundles`).
        declared.sort_unstable();
        declared.dedup();
        let mut embedded = content.embedded_bundles(bundle_graph, bundle);
        embedded.retain(|index| declared.binary_search(index).is_ok());
        (declared, embedded)
      })
    })
    .collect::<Result<Vec<_>, _>>()?
    .into_iter()
    .unzip();
  let dependencies: Vec<Vec<usize>> = (0..bundles.len())
    .map(|index| {
      if bundles[index].bundle_behavior == BundleBehavior::Inline {
        return Vec::new();
      }
      dependencies_through_inline(index, bundles, &declared, &pending)
    })
    .collect();

  // Inline bundles are packaged once for each directory they're embedded in (see `relocate`),
  // ahead of the bundles that embed them, so those find the content already packaged. Each
  // inline bundle and directory is a unit, numbered after the bundles in the graph below. Only
  // bundles that packagers declare they embed (`Content::embedded_bundles`) are scheduled: others
  // may not be needed at all, and are packaged on demand.
  let mut units: Vec<(usize, PathId)> = Vec::new();
  let mut unit_ids: HashMap<(usize, PathId), usize> = HashMap::new();
  let mut edges: Vec<Vec<usize>> = dependencies.clone();
  for (index, bundle) in bundles.iter().enumerate() {
    if bundle.bundle_behavior == BundleBehavior::Inline {
      continue;
    }
    let dir = bundle_dir(bundle);
    let mut stack = vec![index];
    while let Some(node) = stack.pop() {
      let embedder = if node < bundles.len() {
        node
      } else {
        units[node - bundles.len()].0
      };
      for &dependency in &embedded[embedder] {
        if bundles[dependency].bundle_behavior != BundleBehavior::Inline {
          continue;
        }
        let unit = *unit_ids.entry((dependency, dir)).or_insert_with(|| {
          units.push((dependency, dir));
          // A unit waits on the pending names its inline bundle embeds, directly or through
          // the inline bundles it embeds in turn.
          edges.push(dependencies_through_inline(
            dependency, bundles, &declared, &pending,
          ));
          stack.push(bundles.len() + units.len() - 1);
          units.len() - 1
        });
        let unit_node = bundles.len() + unit;
        if !edges[node].contains(&unit_node) {
          edges[node].push(unit_node);
        }
      }
    }
  }

  // Only units embedded, directly or not, by a dirty bundle will be packaged.
  let mut unit_needed = vec![false; units.len()];
  let mut stack: Vec<usize> = (0..bundles.len())
    .filter(|&index| dirty[index] && bundles[index].bundle_behavior != BundleBehavior::Inline)
    .collect();
  while let Some(node) = stack.pop() {
    for &next in &edges[node] {
      if next >= bundles.len() && !std::mem::replace(&mut unit_needed[next - bundles.len()], true) {
        stack.push(next);
      }
    }
  }

  let nodes: Vec<usize> = (0..bundles.len())
    .filter(|&index| bundles[index].bundle_behavior != BundleBehavior::Inline)
    .chain(bundles.len()..bundles.len() + units.len())
    .collect();
  let components = strongly_connected_components(&nodes, &edges, edges.len());
  let mut component_of = vec![usize::MAX; edges.len()];
  for (component, members) in components.iter().enumerate() {
    for &member in members {
      component_of[member] = component;
    }
  }

  // Each component waits on the components its members depend on.
  let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); components.len()];
  let mut remaining: Vec<usize> = vec![0; components.len()];
  for (component, members) in components.iter().enumerate() {
    let mut waits_on: Vec<usize> = members
      .iter()
      .flat_map(|&member| &edges[member])
      .map(|&dependency| component_of[dependency])
      .filter(|&dependency| dependency != component)
      .collect();
    waits_on.sort_unstable();
    waits_on.dedup();
    remaining[component] = waits_on.len();
    for dependency in waits_on {
      dependents[dependency].push(component);
    }
  }

  // Paths are claimed as bundles are named, to catch two bundles written to the same file.
  // Bundles that aren't content hashed are written to their template path.
  let mut written_paths = HashMap::new();
  for (index, bundle) in bundles.iter().enumerate() {
    if pending[index] {
      bundle.name_state.mark_pending();
    } else if bundle.bundle_behavior != BundleBehavior::Inline {
      written_paths.insert(
        path_key(bundle.dist_path()),
        WrittenPath::Template(bundle.id),
      );
    }
  }

  let scheduler = Scheduler {
    config,
    bundle_graph,
    options,
    dirty,
    prev,
    sender,
    pending: &pending,
    dependencies: &dependencies,
    units: &units,
    unit_needed: &unit_needed,
    components: &components,
    dependents: &dependents,
    remaining: remaining.into_iter().map(AtomicUsize::new).collect(),
    cache: inline_bundle_cache(),
    content_hashes: (0..bundles.len()).map(|_| OnceLock::new()).collect(),
    written_paths: Mutex::new(written_paths),
    error: Mutex::new(None),
    aborted: AtomicBool::new(false),
  };

  // Find the components that are ready before starting any: once one runs, it decrements its
  // dependents' counts and starts those that become ready itself, so checking counts while
  // spawning could start a component twice.
  let ready: Vec<usize> = (0..components.len())
    .filter(|&component| scheduler.remaining[component].load(Ordering::Relaxed) == 0)
    .collect();
  rayon::scope(|scope| {
    for component in ready {
      let scheduler = &scheduler;
      scope.spawn(move |scope| scheduler.run(scope, component));
    }
  });

  if let Some(error) = scheduler.error.into_inner().unwrap() {
    return Err(error);
  }
  debug_assert!(
    nodes
      .iter()
      .filter(|&&index| index < bundles.len())
      .all(|&index| !pending[index] || bundles[index].has_final_path()),
    "every pending bundle must be named after packaging"
  );
  Ok(Packaged {
    content_hashes: scheduler
      .content_hashes
      .into_iter()
      .map(|hash| hash.into_inner())
      .collect(),
  })
}

/// The pending bundles that `index` depends on, directly or through the inline bundles it embeds.
fn dependencies_through_inline(
  index: usize,
  bundles: &[Bundle],
  declared: &[Vec<usize>],
  pending: &[bool],
) -> Vec<usize> {
  let mut dependencies = Vec::new();
  if !pending.contains(&true) || declared[index].is_empty() {
    return dependencies;
  }
  let mut visited = vec![false; bundles.len()];
  let mut stack = declared[index].clone();
  while let Some(dependency) = stack.pop() {
    if std::mem::replace(&mut visited[dependency], true) {
      continue;
    }
    if bundles[dependency].bundle_behavior == BundleBehavior::Inline {
      stack.extend(&declared[dependency]);
    } else if pending[dependency] && dependency != index {
      dependencies.push(dependency);
    }
  }
  dependencies.sort_unstable();
  dependencies
}

struct Scheduler<'a, 'g> {
  config: &'a ParcelConfig,
  bundle_graph: &'a BundleGraph<'g>,
  options: &'a ParcelOptions,
  dirty: &'a [bool],
  prev: &'a HashMap<PathId, PrevBundle>,
  sender: &'a Sender<(Arc<dyn Content>, PathId)>,
  pending: &'a [bool],
  /// Pending bundles each bundle depends on, including through inline bundles.
  dependencies: &'a [Vec<usize>],
  /// Inline bundles and the directory they're packaged for; graph nodes after the bundles.
  units: &'a [(usize, PathId)],
  unit_needed: &'a [bool],
  components: &'a [Vec<usize>],
  dependents: &'a [Vec<usize>],
  /// The number of components each component still waits on.
  remaining: Vec<AtomicUsize>,
  cache: InlineBundleCache,
  /// The hash of the content that named each bundle, if it was named by its own content.
  content_hashes: Vec<OnceLock<u128>>,
  /// Written paths (see `path_key`) and what is written to each.
  written_paths: Mutex<HashMap<String, WrittenPath>>,
  error: Mutex<Option<DiagnosticList>>,
  aborted: AtomicBool,
}

impl<'a, 'g> Scheduler<'a, 'g> {
  fn run<'s>(&'s self, scope: &rayon::Scope<'s>, component: usize) {
    if self.aborted.load(Ordering::Relaxed) {
      return;
    }

    if let Err(error) = self.process(component) {
      self.aborted.store(true, Ordering::Relaxed);
      self.error.lock().unwrap().get_or_insert(error);
      return;
    }

    for &dependent in &self.dependents[component] {
      if self.remaining[dependent].fetch_sub(1, Ordering::AcqRel) == 1 {
        scope.spawn(move |scope| self.run(scope, dependent));
      }
    }
  }

  fn process(&self, component: usize) -> Result<(), DiagnosticList> {
    let bundles = &self.bundle_graph.bundles;
    let (members, units): (Vec<usize>, Vec<usize>) = self.components[component]
      .iter()
      .partition(|&&node| node < bundles.len());

    // A component of inline bundles alone packages them for the bundles that embed them. Inline
    // bundles in a component with other bundles (e.g. one embedding the name of a bundle it's
    // embedded in) are packaged on demand, along with them.
    if members.is_empty() {
      for unit in units {
        let unit = unit - bundles.len();
        if self.unit_needed[unit] {
          let (index, dir) = self.units[unit];
          let bundle = relocate(&bundles[index], dir);
          package_bundle(
            self.config,
            self.bundle_graph,
            index,
            &bundle,
            self.options,
            &self.cache,
          )?;
        }
      }
      return Ok(());
    }
    let members = &members;

    // Reuse the previous output if nothing it contains could have changed.
    let needs_packaging = members.iter().any(|&member| {
      self.dirty[member]
        || self.dependencies[member]
          .iter()
          .any(|&dependency| !members.contains(&dependency) && self.name_changed(dependency))
    });
    if !needs_packaging {
      for &member in members {
        if self.pending[member] {
          let prev = &self.prev[&bundles[member].dist_path.unwrap()];
          self.claim_path(member, prev.final_path, prev.content_hash)?;
        }
      }
      return Ok(());
    }

    let is_cycle = members.len() > 1;
    if !is_cycle {
      let member = members[0];
      let content = self.package(member, &self.cache)?;
      if self.pending[member] {
        let hash = content.content_hash()?;
        let path = hashed_path(&bundles[member], hash);
        if !self.claim_path(member, path, Some(hash))? {
          return Ok(());
        }
      }
      return self.write(member, content);
    }

    // Package every member with each other's provisional names, then name them together.
    // Inline bundles are packaged separately for each pass, since they may embed members' names.
    for &member in members {
      bundles[member].name_state.mark_provisional();
    }
    let first_pass_cache = self.seeded_cache();
    let first_pass = members
      .par_iter()
      .map(|&member| self.package(member, &first_pass_cache))
      .collect::<Result<Vec<_>, _>>()?;

    // The first pass embeds every name outside the cycle, and members' provisional names, which
    // only depend on their ids. So together, the first pass contents of all members determine the
    // second pass contents, and one hash of them names every member.
    let mut member_hashes = members
      .iter()
      .zip(&first_pass)
      .map(|(&member, content)| Ok((bundles[member].id, content.content_hash()?)))
      .collect::<Result<Vec<_>, Diagnostic>>()?;
    member_hashes.sort_unstable();
    let mut hasher = Xxh3::new();
    for (id, hash) in &member_hashes {
      hasher.update(&id.to_le_bytes());
      hasher.update(&hash.to_le_bytes());
    }
    let cycle_hash = hasher.digest128();
    for &member in members {
      let mut hasher = Xxh3::new();
      hasher.update(&cycle_hash.to_le_bytes());
      hasher.update(&bundles[member].id.to_le_bytes());
      let path = hashed_path(&bundles[member], hasher.digest128());
      self.claim_path(member, path, None)?;
    }

    // A second pass is only needed if a member's name changed from the provisional one.
    let contents = if members
      .iter()
      .any(|&member| bundles[member].dist_path() != bundles[member].dist_path.unwrap())
    {
      let second_pass_cache = self.seeded_cache();
      members
        .par_iter()
        .map(|&member| self.package(member, &second_pass_cache))
        .collect::<Result<Vec<_>, _>>()?
    } else {
      first_pass
    };

    for (&member, content) in members.iter().zip(contents) {
      self.write(member, content)?;
    }
    Ok(())
  }

  /// A cache for one pass of packaging a naming cycle: inline bundles embedding members' names are
  /// packaged again for each pass, but those packaged ahead of the cycle can't embed its names.
  fn seeded_cache(&self) -> InlineBundleCache {
    let cache = inline_bundle_cache();
    {
      let cache = cache.pin();
      for (key, slot) in self.cache.pin().iter() {
        if slot.content.get().is_some() {
          cache.insert(*key, slot.clone());
        }
      }
    }
    cache
  }

  /// Whether a pending bundle's final path differs from the previous build's.
  fn name_changed(&self, index: usize) -> bool {
    let bundle = &self.bundle_graph.bundles[index];
    self
      .prev
      .get(&bundle.dist_path.unwrap())
      .is_none_or(|prev| prev.final_path != bundle.dist_path())
  }

  fn package(
    &self,
    index: usize,
    cache: &InlineBundleCache,
  ) -> Result<Arc<dyn Content>, DiagnosticList> {
    get_bundle_content(self.config, self.bundle_graph, index, self.options, cache)
  }

  /// Sets the final path of a pending bundle. `hash` is the hash of its content, if it was named
  /// by it. Bundles with identical content and names share a file, so this returns whether the
  /// bundle should write it; it's an error for a different bundle to be written to the same path.
  fn claim_path(
    &self,
    index: usize,
    path: PathId,
    hash: Option<u128>,
  ) -> Result<bool, DiagnosticList> {
    let bundle = &self.bundle_graph.bundles[index];
    bundle.set_final_path(path);
    if let Some(hash) = hash {
      self.content_hashes[index].set(hash).unwrap();
    }
    let claim = match hash {
      Some(hash) => WrittenPath::Content(hash),
      None => WrittenPath::Template(bundle.id),
    };
    let mut written_paths = self.written_paths.lock().unwrap();
    match written_paths.get(&path_key(path)) {
      None => {
        written_paths.insert(path_key(path), claim);
        Ok(true)
      }
      Some(existing) if *existing == claim && matches!(claim, WrittenPath::Content(_)) => Ok(false),
      Some(_) => Err(
        Diagnostic::from_message(format!(
          "Multiple bundles with the same name were found: {}",
          path.to_path_buf().display()
        ))
        .into(),
      ),
    }
  }

  fn write(&self, index: usize, content: Arc<dyn Content>) -> Result<(), DiagnosticList> {
    let path = self.bundle_graph.bundles[index].dist_path();
    self.sender.send((content, path)).map_err(|_| {
      DiagnosticList::from(Diagnostic::from_message(
        "Output writer pool stopped unexpectedly".into(),
      ))
    })
  }
}

/// What a bundle writes to a path.
#[derive(PartialEq)]
enum WrittenPath {
  /// A bundle named by the hash of its content. Bundles with the same content hash share it.
  Content(u128),
  /// A bundle that isn't named by its own content (a template, or a naming cycle's shared hash).
  Template(u64),
}

/// Paths compared case-insensitively, since file systems may be.
fn path_key(path: PathId) -> String {
  path.to_path_buf().to_string_lossy().to_lowercase()
}

/// Tarjan's algorithm over `nodes`, where `edges[node]` are the nodes it depends on. Returns
/// components in dependency order: every component comes after the components it depends on.
fn strongly_connected_components(
  nodes: &[usize],
  edges: &[Vec<usize>],
  node_count: usize,
) -> Vec<Vec<usize>> {
  const UNVISITED: usize = usize::MAX;
  let mut index = vec![UNVISITED; node_count];
  let mut low_link = vec![0; node_count];
  let mut on_stack = vec![false; node_count];
  let mut stack = Vec::new();
  let mut components = Vec::new();
  let mut next_index = 0;

  for &root in nodes {
    if index[root] != UNVISITED {
      continue;
    }

    // Each frame is a node and the position of the next edge to visit.
    let mut frames = vec![(root, 0)];
    index[root] = next_index;
    low_link[root] = next_index;
    next_index += 1;
    stack.push(root);
    on_stack[root] = true;

    while let Some(&mut (node, ref mut edge)) = frames.last_mut() {
      if let Some(&next) = edges[node].get(*edge) {
        *edge += 1;
        if index[next] == UNVISITED {
          index[next] = next_index;
          low_link[next] = next_index;
          next_index += 1;
          stack.push(next);
          on_stack[next] = true;
          frames.push((next, 0));
        } else if on_stack[next] {
          low_link[node] = low_link[node].min(index[next]);
        }
        continue;
      }

      frames.pop();
      if let Some(&(parent, _)) = frames.last() {
        low_link[parent] = low_link[parent].min(low_link[node]);
      }
      if low_link[node] == index[node] {
        let mut component = Vec::new();
        loop {
          let member = stack.pop().unwrap();
          on_stack[member] = false;
          component.push(member);
          if member == node {
            break;
          }
        }
        component.sort_unstable();
        components.push(component);
      }
    }
  }

  components
}

#[cfg(test)]
mod tests {
  use super::strongly_connected_components;

  fn components(edges: &[&[usize]]) -> Vec<Vec<usize>> {
    let edges: Vec<Vec<usize>> = edges.iter().map(|edges| edges.to_vec()).collect();
    let nodes: Vec<usize> = (0..edges.len()).collect();
    strongly_connected_components(&nodes, &edges, edges.len())
  }

  #[test]
  fn components_follow_dependency_order() {
    // 0 depends on 1, which depends on 2.
    assert_eq!(
      components(&[&[1], &[2], &[]]),
      vec![vec![2], vec![1], vec![0]]
    );
  }

  #[test]
  fn cycles_form_one_component() {
    // 0 depends on the cycle 1 <-> 2, which depends on 3.
    assert_eq!(
      components(&[&[1], &[2], &[1, 3], &[]]),
      vec![vec![3], vec![1, 2], vec![0]]
    );
  }

  #[test]
  fn nested_cycles_and_self_contained_nodes() {
    // 0 -> 1 -> 2 -> 0 and 2 -> 3 -> 4 -> 3, with 5 alone.
    assert_eq!(
      components(&[&[1], &[2], &[0, 3], &[4], &[3], &[]]),
      vec![vec![3, 4], vec![0, 1, 2], vec![5]]
    );
  }
}
