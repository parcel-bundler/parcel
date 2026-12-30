internal import CParcelABI

/// Read-only access to the bundle graph while naming, linking, optimizing,
/// packaging, generating outputs, or reporting.
///
/// It and everything obtained from it are valid only for the duration of the
/// plugin call it was passed to. Reads are safe from several tasks at once, so a
/// plugin may fan work out over the graph with a task group.
public struct BundleGraph: Sendable {
  let raw: UInt64
  let options: Options

  init(raw: UInt64, options: Options) {
    self.raw = raw
    self.options = options
  }

  @inline(__always)
  private func host<R>(_ body: () -> R) -> R {
    options.scope.shared("BundleGraph", body)
  }

  public var assetCount: Int {
    host { Int(parcel_bundle_graph_get_asset_count(raw)) }
  }

  /// The asset at `index`, or `nil` when it is out of range.
  public func asset(at index: AssetIndex) -> AssetView? {
    let asset = host { parcel_bundle_graph_get_asset(raw, index) }
    guard asset != 0 else { return nil }
    return AssetView(raw: asset, index: index, options: options)
  }

  /// Every asset in the graph, in index order.
  public var assets: [AssetView] {
    (0..<assetCount).compactMap { asset(at: AssetIndex($0)) }
  }

  /// The bundled assets that have `tag`, in index order, e.g. those a transformer marked
  /// for a linker to find. See ``Tag``.
  public func assets(tagged tag: Tag) -> [AssetView] {
    var buffer = CParcelABI.Buffer()
    guard host({ tag.withRaw { parcel_bundle_graph_get_assets_with_tag(&buffer, raw, $0) } }),
      let bytes = host({ takeBytes(&buffer) })
    else { return [] }
    return bytes.withUnsafeBytes { bytes in
      stride(from: 0, to: bytes.count - 3, by: 4).compactMap {
        asset(at: AssetIndex(littleEndian: bytes.loadUnaligned(fromByteOffset: $0, as: UInt32.self)))
      }
    }
  }

  public var bundleCount: Int {
    host { Int(parcel_bundle_graph_get_bundle_count(raw)) }
  }

  /// The bundle at `index`, or `nil` when it is out of range.
  public func bundle(at index: BundleIndex) -> OutputBundle? {
    guard index >= 0 else { return nil }
    let bundle = host { parcel_bundle_graph_get_bundle(raw, UInt(index)) }
    guard bundle != 0 else { return nil }
    return OutputBundle(raw: bundle, options: options)
  }

  /// Every bundle in the graph.
  public var bundles: [OutputBundle] {
    (0..<bundleCount).compactMap { bundle(at: $0) }
  }

  /// The indices of the bundles that loading the bundle at index `bundle` loads:
  /// `bundle` itself first, then those it references, transitively, in pre-order.
  /// Siblings keep their reference order, which is cascade order for CSS. Empty
  /// for an index out of range, and on a Parcel too old to provide it.
  public func referencedBundles(of bundle: BundleIndex) -> [BundleIndex] {
    guard bundle >= 0 else { return [] }
    var buffer = CParcelABI.Buffer()
    guard host({ parcel_bundle_graph_get_referenced_bundles(&buffer, raw, UInt(bundle)) }),
      let bytes = host({ takeBytes(&buffer) })
    else { return [] }
    return bytes.withUnsafeBytes { bytes in
      stride(from: 0, to: bytes.count - 7, by: 8).map {
        BundleIndex(UInt64(littleEndian: bytes.loadUnaligned(fromByteOffset: $0, as: UInt64.self)))
      }
    }
  }

  /// The names of the exports of the asset at index `asset` that something in the
  /// graph uses, including those it re-exports. Empty for an index out of range,
  /// and on a Parcel too old to provide it.
  public func usedExports(of asset: AssetIndex) -> [String] {
    var buffer = CParcelABI.Buffer()
    guard host({ parcel_bundle_graph_get_used_exports(&buffer, raw, asset) }),
      let bytes = host({ takeBytes(&buffer) })
    else { return [] }
    var reader = SymbolReader(bytes: bytes)
    var exports: [String] = []
    while let name = reader.text() {
      exports.append(name)
    }
    return exports
  }

  /// The symbols that the dependency at `dependencyIndex` of the asset at `asset`
  /// requests, and the asset each comes from: those the importer uses, or re-exports for
  /// something that does. There are none if the dependency is only imported for its side
  /// effects, for an index out of range, and on a Parcel too old to provide them.
  ///
  /// Symbols come from the asset that declares them, which may be one the dependency's
  /// own target re-exports. If the importer needs the whole module, e.g. for `import()` or
  /// `import * as ns`, these are all of its used exports, or a single `*` symbol if its
  /// exports aren't known, as for CommonJS modules.
  public func symbols(ofDependency dependencyIndex: Int, of asset: AssetIndex)
    -> [DependencySymbol]
  {
    guard dependencyIndex >= 0 else { return [] }
    var buffer = CParcelABI.Buffer()
    guard
      host({
        parcel_bundle_graph_get_dependency_symbols(&buffer, raw, asset, UInt(dependencyIndex))
      }),
      let bytes = host({ takeBytes(&buffer) })
    else { return [] }
    var reader = SymbolReader(bytes: bytes)
    var symbols: [DependencySymbol] = []
    while let name = reader.text(), let asset = reader.integer(), let exportName = reader.text() {
      symbols.append(
        DependencySymbol(
          name: name, asset: asset == AssetIndex.max ? nil : asset, exportName: exportName))
    }
    return symbols
  }

  /// What the dependency at `dependencyIndex` of the asset at `asset` resolved to.
  /// ``DependencyResolution/invalid`` for an index out of range, and for a kind
  /// of resolution this SDK predates.
  public func resolution(ofDependency dependencyIndex: Int, of asset: AssetIndex)
    -> DependencyResolution
  {
    guard dependencyIndex >= 0 else { return .invalid }
    let resolution = host {
      withSized(CParcelABI.BundleGraphDependencyResolution.self) { resolution in
        parcel_bundle_graph_get_dependency_resolution(
          resolution, raw, asset, UInt(dependencyIndex))
        return resolution.pointee
      }
    }
    switch resolution.resolution_type {
    case 1: return .none
    case 2: return .deferred
    case 3: return .external
    case 4: return .excluded
    case 5: return .asset(resolution.asset)
    case 6:
      return BundleIndex(exactly: resolution.bundle).map { .bundle($0, asset: resolution.asset) }
        ?? .invalid
    case 7: return .internalized(resolution.asset)
    case 8: return .generated
    default: return .invalid
    }
  }

  /// The assets `asset` depends on, in the order it depends on them: each
  /// dependency's own resolution when the asset needs it (it has side effects, or
  /// the asset re-exports through it), followed by the assets the symbols
  /// imported through it resolved to. The same asset may appear more than once.
  /// Empty for an index out of range, and on a Parcel too old to provide it.
  ///
  /// Lazy: each iteration walks the graph afresh, computing dependencies only as
  /// they are asked for. Like everything else from the graph, it is valid only
  /// for the duration of the plugin call.
  public func resolvedDependencies(of asset: AssetIndex) -> ResolvedDependencies {
    ResolvedDependencies(graph: self, asset: asset)
  }

  /// The next dependency after `cursor`, advancing it, or `nil` at the end.
  fileprivate func nextResolvedDependency(of asset: AssetIndex, cursor: inout UInt64)
    -> ResolvedDependency?
  {
    host {
      withSized(CParcelABI.ResolvedDependency.self) { dependency in
        guard parcel_bundle_graph_get_next_resolved_dependency(dependency, raw, asset, &cursor)
        else { return nil }
        return ResolvedDependency(
          dependencyIndex: Int(dependency.pointee.dependency_index),
          asset: dependency.pointee.asset)
      }
    }
  }
}

/// The assets an asset depends on. See ``BundleGraph/resolvedDependencies(of:)``.
public struct ResolvedDependencies: Sequence, Sendable {
  let graph: BundleGraph
  let asset: AssetIndex

  public func makeIterator() -> Iterator {
    Iterator(graph: graph, asset: asset)
  }

  public struct Iterator: IteratorProtocol {
    let graph: BundleGraph
    let asset: AssetIndex
    var cursor: UInt64 = 0
    var done = false

    public mutating func next() -> ResolvedDependency? {
      guard !done else { return nil }
      guard let dependency = graph.nextResolvedDependency(of: asset, cursor: &cursor) else {
        // Stay finished, rather than asking Parcel again.
        done = true
        return nil
      }
      return dependency
    }
  }
}

/// One of the assets an asset depends on. See
/// ``BundleGraph/resolvedDependencies(of:)``.
public struct ResolvedDependency: Hashable, Sendable {
  /// The index of the dependency, among the asset's, that ``asset`` was reached
  /// through. Pass it to ``BundleGraph/resolution(ofDependency:of:)`` to find out
  /// which bundle ``asset`` is in.
  public let dependencyIndex: Int
  /// The asset depended on. Not necessarily the one the dependency itself
  /// resolved to: a symbol imported through it may resolve past a side-effect
  /// free re-export.
  public let asset: AssetIndex
}

/// Reads names, and the assets they belong to, as Parcel encodes them.
private struct SymbolReader {
  let bytes: [UInt8]
  var offset = 0

  mutating func integer() -> UInt32? {
    guard offset + 4 <= bytes.count else { return nil }
    defer { offset += 4 }
    return bytes.withUnsafeBytes {
      UInt32(littleEndian: $0.loadUnaligned(fromByteOffset: offset, as: UInt32.self))
    }
  }

  /// Text, after its length.
  mutating func text() -> String? {
    guard let length = integer().map(Int.init), length <= bytes.count - offset else { return nil }
    defer { offset += length }
    return String(decoding: bytes[offset..<offset + length], as: UTF8.self)
  }
}

/// What a dependency in a ``BundleGraph`` resolved to.
///
/// Parcel may add cases, so a `switch` over one needs an `@unknown default`.
@nonexhaustive
public enum DependencyResolution: Hashable, Sendable {
  /// The asset or dependency index was out of range, or the dependency resolved
  /// to something this SDK predates.
  case invalid
  /// Not resolved to anything.
  case none
  /// Resolved lazily, and not yet built.
  case deferred
  case external
  case excluded
  /// An asset in the same bundle.
  case asset(AssetIndex)
  /// An asset in another bundle.
  case bundle(BundleIndex, asset: AssetIndex)
  /// An asset in a bundle that was inlined into this one.
  case internalized(AssetIndex)
  /// A module its resolver generates (see ``Resolver/generate(_:in:options:)``). There's
  /// no asset.
  case generated

  /// The asset for the file that the dependency's specifier resolved to, if any. The
  /// symbols the dependency requests may come from other assets, which the file
  /// re-exports: see ``BundleGraph/symbols(ofDependency:of:)``.
  public var asset: AssetIndex? {
    switch self {
    case .asset(let asset), .bundle(_, let asset), .internalized(let asset): asset
    case .invalid, .none, .deferred, .external, .excluded, .generated: nil
    }
  }
}

/// Read-only access to an asset in a ``BundleGraph``.
public struct AssetView: Sendable {
  let raw: UInt64
  let options: Options
  /// The asset's index in the graph.
  public let index: AssetIndex

  init(raw: UInt64, index: AssetIndex, options: Options) {
    self.raw = raw
    self.index = index
    self.options = options
  }

  @inline(__always)
  private func host<R>(_ body: () -> R) -> R {
    options.scope.shared("AssetView", body)
  }

  /// The JSON (v3) source map of the asset's content, or `nil` if it has none.
  /// See ``Asset/sourceMap``.
  public var sourceMap: String? {
    host { hostString { parcel_asset_get_map($0, raw) } }
  }

  /// Reads the asset's content as UTF-8 text. See ``Asset/content()``.
  public func content() throws -> String {
    try host { Result { try readContent(raw, options: options.raw) } }.get()
  }

  /// Reads the asset's content as bytes. See ``Asset/contentBytes()``.
  public func contentBytes() throws -> [UInt8] {
    try host { Result { try readContentBytes(raw, options: options.raw) } }.get()
  }

  /// The asset's custom content, when this plugin set it.
  public var customContent: (any AssetContent)? {
    host { CustomContentBox.content(of: raw) }
  }

  /// The asset's custom content, when this plugin set it as a `T`.
  public func customContent<T: AssetContent>(as type: T.Type) -> T? {
    customContent as? T
  }

  public var type: String {
    host { hostString { parcel_asset_get_type($0, raw) } ?? "" }
  }

  public var filePath: String {
    host { hostString { parcel_asset_get_file_path($0, raw, options.raw) } ?? "" }
  }

  public var query: String {
    host { hostString { parcel_asset_get_query($0, raw) } ?? "" }
  }

  public var pipeline: String? {
    host { hostString { parcel_asset_get_pipeline($0, raw) } }
  }

  public var bundleBehavior: BundleBehavior {
    host { BundleBehavior(rawValue: parcel_asset_get_bundle_behavior(raw)) }
  }

  public var flags: AssetFlags {
    host { AssetFlags(rawValue: parcel_asset_get_flags(raw)) }
  }

  public var uniqueKey: String? {
    host { hostString { parcel_asset_get_unique_key($0, raw) } }
  }

  /// Whether the asset has `tag`. See ``Tag``.
  public func hasTag(_ tag: Tag) -> Bool {
    host { tag.withRaw { parcel_asset_has_tag(raw, $0) } }
  }

  public var target: Target {
    host { Target(raw: parcel_asset_get_target(raw), options: options) }
  }

  public var dependencyCount: Int {
    host { Int(parcel_asset_get_dependency_count(raw)) }
  }

  /// The dependency at `index`, or `nil` when it is out of range.
  public func dependency(at index: Int) -> Dependency? {
    guard index >= 0 else { return nil }
    let dependency = host { parcel_asset_get_dependency(raw, UInt(index)) }
    guard dependency != 0 else { return nil }
    return Dependency(raw: dependency, options: options)
  }

  public var dependencies: [Dependency] {
    (0..<dependencyCount).compactMap { dependency(at: $0) }
  }
}

/// Read-only access to a bundle in a ``BundleGraph``.
///
/// (Named to avoid clashing with Foundation's `Bundle`.)
public struct OutputBundle: Sendable {
  let raw: UInt64
  let options: Options

  init(raw: UInt64, options: Options) {
    self.raw = raw
    self.options = options
  }

  @inline(__always)
  private func host<R>(_ body: () -> R) -> R {
    options.scope.shared("OutputBundle", body)
  }

  /// The bundle's type, as a file extension such as `"js"`.
  public var type: String {
    host { hostString { parcel_bundle_get_type($0, raw) } ?? "" }
  }

  public var target: Target {
    host { Target(raw: parcel_bundle_get_target(raw), options: options) }
  }

  public var bundleBehavior: BundleBehavior {
    host { BundleBehavior(rawValue: parcel_bundle_get_bundle_behavior(raw)) }
  }

  public var flags: BundleFlags {
    host { BundleFlags(rawValue: parcel_bundle_get_flags(raw)) }
  }

  /// The absolute output path, once the bundle has been named.
  public var distPath: String? {
    host { hostString { parcel_bundle_get_dist_path($0, raw) } }
  }

  /// The indices of the bundle's assets.
  public var assets: [AssetIndex] {
    host {
      (0..<parcel_bundle_get_asset_count(raw)).map { parcel_bundle_get_asset(raw, $0) }
    }
  }

  /// The indices of the bundle's entry assets.
  public var entryAssets: [AssetIndex] {
    host {
      (0..<parcel_bundle_get_entry_asset_count(raw)).map { parcel_bundle_get_entry_asset(raw, $0) }
    }
  }

  /// The index of the bundle's main entry asset, when it has one.
  public var mainEntryAsset: AssetIndex? {
    let index = host { parcel_bundle_get_main_entry_asset(raw) }
    return index == AssetIndex(PARCEL_INVALID_ASSET_INDEX) ? nil : index
  }

  /// The bundle's file name, once the bundle has been named.
  public var name: String? {
    host { hostString { parcel_bundle_get_name($0, raw) } }
  }

  public var absoluteURL: String? {
    host { hostString { parcel_bundle_get_absolute_url($0, raw) } }
  }

  /// The URL of this bundle relative to `bundle`.
  public func relativeURL(from bundle: OutputBundle) -> String? {
    host { hostString { parcel_bundle_get_relative_url($0, raw, bundle.raw) } }
  }

  /// The import specifier that loads this bundle from `bundle`.
  public func relativeSpecifier(from bundle: OutputBundle) -> String? {
    host { hostString { parcel_bundle_get_relative_specifier($0, raw, bundle.raw) } }
  }

  /// A key that identifies the bundle across builds.
  public var stableKey: String? {
    host { hostString { parcel_bundle_get_stable_key($0, raw) } }
  }

  /// The placeholder Parcel replaces with the bundle's content hash.
  public var hashReference: String {
    host { hostString { parcel_bundle_get_hash_reference($0, raw) } ?? "" }
  }
}
