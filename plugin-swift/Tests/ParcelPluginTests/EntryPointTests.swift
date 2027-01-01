import CParcelABI
import Synchronization
import Testing

@testable import ParcelPlugin

// The entry points as Parcel calls them: `#parcelPlugin` exports them from this
// test bundle, and the tests call them through plugin.h's own declarations, so
// each one's signature is checked against the header's.

#parcelPlugin(FrameworkPlugin.self)

/// An entry resolver, linker and resolver, whose behavior each test picks with
/// the path, specifier or index it passes.
private struct FrameworkPlugin: EntryResolver, Linker, Resolver {
  static let generated = Tag("generated")

  init(config: NoConfig, context: InitContext) {}

  func resolveEntry(_ path: String, options: ParcelPlugin.Options) async throws
    -> [ParcelPlugin.EntryOptions]?
  {
    switch path {
    case "/app":
      return [
        EntryOptions(
          "/app/client.js",
          target: TargetOptions(
            engines: Engines(browsers: Browsers(safari: Version(major: 15, minor: 4))),
            publicURL: "")),
        EntryOptions(
          "/app/server.js",
          target: TargetOptions(
            .node,
            outputFormat: .commonJS,
            sourceType: .script,
            distDir: "/out",
            publicURL: "/static/",
            includeNodeModules: true,
            shouldOptimize: false,
            defines: ["__DEV__": "false", "VERSION": "\"1.2.3\""],
            conditions: .reactServer,
            customConditions: ["my-framework"],
            isLibrary: true,
            environments: [
              TargetOptions(.browser, publicURL: "/client/", isIsomorphic: true),
              TargetOptions(.reactServer, defines: [:], customConditions: []),
            ]),
          code: .string(""),
          distEntry: "/out/main.js"),
      ]
    case "/relative":
      return [EntryOptions("/app/ok.js"), EntryOptions("app.js")]
    case "/nested":
      let nested = TargetOptions(.browser, environments: [TargetOptions(.reactServer)])
      return [EntryOptions("/app.js", target: TargetOptions(.node, environments: [nested]))]
    case "/empty":
      return []
    case "/throws":
      throw ParcelPlugin.Diagnostic("no app here")
    default:
      return nil
    }
  }

  func generateOutputs(
    for entries: [ParcelPlugin.BuiltEntry], in bundleGraph: ParcelPlugin.BundleGraph,
    options: ParcelPlugin.Options
  ) async throws -> [OutputFile] {
    switch entries.first?.path {
    case "/entries":
      return entries.map { OutputFile(path: "\($0.path)/\($0.bundle)", contents: .string("")) }
    case "/app":
      return [
        OutputFile(path: "/out/a.json", contents: .string("{}")),
        OutputFile(path: "/out/b.bin", contents: .bytes([0, 0xff])),
        OutputFile(path: "/out/empty", contents: .string("")),
      ]
    case "/relative":
      return [OutputFile(path: "a.json", contents: .string("{}"))]
    case "/escape":
      escapedGraph.withLock { $0 = bundleGraph }
      return []
    default:
      throw ParcelPlugin.Diagnostic("no outputs")
    }
  }

  func link(
    _ dependency: ParcelPlugin.LinkDependency, in bundleGraph: ParcelPlugin.BundleGraph,
    options: ParcelPlugin.Options
  ) async throws -> ParcelPlugin.GeneratedModule? {
    switch dependency.dependencyIndex {
    case 0:
      #expect(dependency.importer == 7)
      #expect(dependency.bundle == nil)
      return ParcelPlugin.GeneratedModule("module.exports = \(require: 3);")
    case 1:
      return ParcelPlugin.GeneratedModule("\(bundleURL: dependency.bundle ?? -1)", id: "my-id")
    case 2:
      throw ParcelPlugin.Diagnostic("cannot link")
    case 3:
      return ParcelPlugin.GeneratedModule(exports: ["b": "1", "a": "\(importSymbol: "x", from: 2)"])
    default:
      return nil
    }
  }

  func generate(
    _ dependency: ParcelPlugin.GenerateDependency, in bundleGraph: ParcelPlugin.BundleGraph,
    options: ParcelPlugin.Options
  ) async throws -> ParcelPlugin.GeneratedModule? {
    switch dependency.dependencyIndex {
    case 0: ParcelPlugin.GeneratedModule("\(assetID: dependency.importer)")
    case 1: nil
    default: throw ParcelPlugin.Diagnostic("cannot generate")
    }
  }

  func linkEntry(
    _ bundle: ParcelPlugin.BundleIndex, in bundleGraph: ParcelPlugin.BundleGraph,
    options: ParcelPlugin.Options
  ) async throws -> ParcelPlugin.GeneratedModule? {
    switch bundle {
    case 0: ParcelPlugin.GeneratedModule("\(bundleName: bundle)")
    case 1: nil
    default: throw ParcelPlugin.Diagnostic("cannot link entry")
    }
  }

  func resolve(
    _ dependency: ParcelPlugin.Dependency, specifier: String, pipeline: String?,
    options: ParcelPlugin.Options
  ) async throws -> ParcelPlugin.ResolveResult {
    switch specifier {
    case "module": .generated
    case "generated":
      .file(
        "/a.js", code: .bytes([1, 2]), tags: [Self.generated, Tag("other", owner: "p")])
    case "empty": .file("/e.js", code: .string(""))
    case "virtual": .virtual("/v.js", tags: [Self.generated])
    default: .file("/b.js")
    }
  }
}

/// A plugin that is none of the roles the tests use it as.
private struct NotOne: Reporter {
  init(config: NoConfig, context: InitContext) {}
}

/// A resolver, entry resolver and linker relying on the default for everything optional.
private struct Minimal: Resolver, EntryResolver, Linker {
  init(config: NoConfig, context: InitContext) {}

  func resolve(
    _ dependency: ParcelPlugin.Dependency, specifier: String, pipeline: String?,
    options: ParcelPlugin.Options
  ) async throws -> ParcelPlugin.ResolveResult { .unresolved }

  func resolveEntry(_ path: String, options: ParcelPlugin.Options) async throws
    -> [ParcelPlugin.EntryOptions]?
  { nil }
}

private let escapedGraph = Mutex<ParcelPlugin.BundleGraph?>(nil)

// ── Mock host ───────────────────────────────────────────────────────────────

/// What the mock host read from a target, copied out while the call lasted.
private struct RecordedTarget: Equatable {
  var environment: UInt8
  var flags: UInt8
  var outputFormat: UInt8
  var sourceType: UInt8
  var shouldOptimize: Bool
  var includeNodeModules: Bool
  var isLibrary: Bool
  var isIsomorphic: Bool
  var safari: UInt16?
  var distDir: String?
  var publicURL: String?
  var defines: [String: String]?
  var conditions: UInt32
  var customConditions: [String]
  var environments: [RecordedTarget]
}

private struct RecordedEntry {
  var filePath: String
  var code: String?
  var distEntry: String?
  var target: RecordedTarget
}

private struct RecordedOutput: Equatable {
  var path: String
  var contents: [UInt8]
}

private let entries = Mutex<[UInt64: [RecordedEntry]]>([:])
private let outputs = Mutex<[UInt64: [RecordedOutput]]>([:])
/// The messages pushed to each diagnostics list.
private let diagnostics = Mutex<[UInt64: [String]]>([:])
/// The ids of the tags on each asset handle.
private let tags = Mutex<[UInt64: Set<[UInt8]>]>([:])
/// The handle each buffer the mock host allocated was for, by address.
private let liveBuffers = Mutex<[UInt: UInt64]>([:])

/// How many of the buffers allocated for `owner` have not been freed.
private func liveBufferCount(of owner: UInt64) -> Int {
  liveBuffers.withLock { live in live.values.count { $0 == owner } }
}

/// A buffer holding `string`, which the mock host's `buffer_free` frees.
func hostBuffer(_ string: String, owner: UInt64 = 0) -> Buffer {
  hostBuffer(Array(string.utf8), isUTF8: true, owner: owner)
}

private func hostBuffer(_ bytes: [UInt8], isUTF8: Bool, owner: UInt64 = 0) -> Buffer {
  let data = UnsafeMutablePointer<UInt8>.allocate(capacity: max(bytes.count, 1))
  data.initialize(from: bytes, count: bytes.count)
  liveBuffers.withLock { $0[UInt(bitPattern: data)] = owner }
  return Buffer(data: data, len: UInt(bytes.count), cap: UInt(bytes.count), is_utf8: isUTF8)
}

private func freeHostBuffer(_ buffer: UnsafeMutablePointer<Buffer>?) {
  guard let buffer else { return }
  if let data = buffer.pointee.data {
    let known = liveBuffers.withLock { $0.removeValue(forKey: UInt(bitPattern: data)) != nil }
    #expect(known, "freed a buffer the host did not allocate, or freed it twice")
    data.deallocate()
  }
  buffer.pointee = Buffer()
}

/// Like Parcel, leaves the buffer null for no bytes.
private func writeHostBuffer(
  _ buffer: UnsafeMutablePointer<Buffer>?, _ data: UnsafePointer<UInt8>?, _ count: UInt,
  isUTF8: Bool
) {
  guard let buffer, let data else { return }
  let bytes = Array(UnsafeBufferPointer(start: data, count: Int(count)))
  freeHostBuffer(buffer)
  if !bytes.isEmpty {
    buffer.pointee = hostBuffer(bytes, isUTF8: isUTF8)
  }
}

private func string(_ data: UnsafePointer<UInt8>?, _ count: UInt) -> String? {
  data.map { String(decoding: UnsafeBufferPointer(start: $0, count: Int(count)), as: UTF8.self) }
}

func readConditions(_ conditions: UnsafePointer<CustomCondition>?, _ count: UInt) -> [String] {
  #expect((conditions == nil) == (count == 0))
  return UnsafeBufferPointer(start: conditions, count: Int(count)).map {
    string($0.name, $0.name_len) ?? "null"
  }
}

/// Reads a target as Parcel does, or nil for one it rejects: one with a wrong size,
/// or anything but zeros in its padding, where a newer field may go.
private func readTarget(_ raw: UnsafePointer<CParcelABI.TargetOptions>) -> RecordedTarget? {
  typealias Raw = CParcelABI.TargetOptions
  func offset<T>(_ field: KeyPath<Raw, T>) -> Int { MemoryLayout<Raw>.offset(of: field)! }
  let target = raw.pointee
  let bytes = UnsafeRawBufferPointer(start: raw, count: MemoryLayout<Raw>.size)
  let padding = [
    offset(\.is_library) + 1..<offset(\.engines),
    offset(\.conditions) + 4..<offset(\.custom_conditions),
    offset(\.is_isomorphic) + 1..<MemoryLayout<Raw>.stride,
  ]
  guard target.size == UInt(MemoryLayout<Raw>.size),
    padding.allSatisfy({ bytes[$0].allSatisfy { $0 == 0 } })
  else { return nil }

  var others: [RecordedTarget] = []
  for index in 0..<Int(target.environments_len) {
    guard let other = readTarget(target.environments + index) else { return nil }
    others.append(other)
  }
  if let engines = target.engines,
    engines.pointee.size != UInt(MemoryLayout<CParcelABI.Engines>.size)
  {
    return nil
  }
  return RecordedTarget(
    environment: target.environment, flags: target.flags, outputFormat: target.output_format,
    sourceType: target.source_type, shouldOptimize: target.should_optimize,
    includeNodeModules: target.include_node_modules, isLibrary: target.is_library,
    isIsomorphic: target.is_isomorphic,
    safari: target.engines?.pointee.safari,
    distDir: string(target.dist_dir, target.dist_dir_len),
    publicURL: string(target.public_url, target.public_url_len),
    defines: target.flags & UInt8(PARCEL_TARGET_HAS_DEFINES.rawValue) == 0
      ? nil
      : Dictionary(
        uniqueKeysWithValues: UnsafeBufferPointer(
          start: target.defines, count: Int(target.defines_len)
        ).map { (string($0.name, $0.name_len)!, string($0.value, $0.value_len)!) }),
    conditions: target.conditions,
    customConditions: readConditions(target.custom_conditions, target.custom_conditions_len),
    environments: others)
}

/// Adds what the entry points call to the mock host's table.
func mockEntryPointFunctions(_ api: inout ParcelApi) {
  api.buffer_free = { freeHostBuffer($0) }
  api.buffer_write = { writeHostBuffer($0, $1, $2, isUTF8: false) }
  api.buffer_write_utf8 = { writeHostBuffer($0, $1, $2, isUTF8: true) }
  api.buffer_alloc = { data, count in
    var buffer = Buffer()
    writeHostBuffer(&buffer, data, count, isUTF8: false)
    return buffer
  }
  api.diagnostics_push = { list, entry in
    guard let entry, let message = string(entry.pointee.message, entry.pointee.message_len)
    else { return false }
    diagnostics.withLock { $0[list, default: []].append(message) }
    return true
  }
  api.diagnostics_add_hint = { _, _, _ in true }
  // Like Parcel, rejects paths that aren't absolute.
  api.entries_add = { handle, entry in
    guard let entry, let path = string(entry.pointee.file_path, entry.pointee.file_path_len),
      entry.pointee.size == UInt(MemoryLayout<CParcelABI.EntryOptions>.size),
      path.hasPrefix("/"), let target = entry.pointee.target.flatMap({ readTarget($0) })
    else { return false }
    let recorded = RecordedEntry(
      filePath: path, code: string(entry.pointee.code, entry.pointee.code_len),
      distEntry: string(entry.pointee.dist_entry, entry.pointee.dist_entry_len), target: target)
    entries.withLock { $0[handle, default: []].append(recorded) }
    return true
  }
  api.outputs_add = { handle, path, pathCount, contents, count in
    guard let path = string(path, pathCount), path.hasPrefix("/") else { return false }
    let contents = Array(UnsafeBufferPointer(start: contents, count: Int(count)))
    outputs.withLock {
      $0[handle, default: []].append(RecordedOutput(path: path, contents: contents))
    }
    return true
  }
  api.asset_add_tag = { asset, tag in
    guard let tag else { return }
    let id = withUnsafeBytes(of: tag.pointee) { Array($0) }
    tags.withLock { _ = $0[asset, default: []].insert(id) }
  }
  api.asset_remove_tag = { asset, tag in
    guard let tag else { return }
    let id = withUnsafeBytes(of: tag.pointee) { Array($0) }
    tags.withLock { _ = $0[asset]?.remove(id) }
  }
  api.asset_has_tag = { asset, tag in
    guard let tag else { return false }
    let id = withUnsafeBytes(of: tag.pointee) { Array($0) }
    return tags.withLock { $0[asset]?.contains(id) ?? false }
  }
  // Every graph has three assets, whose handles are the graph's times 1000, plus
  // their index.
  api.bundle_graph_get_asset_count = { _ in 3 }
  api.bundle_graph_get_asset = { graph, index in index < 3 ? graph * 1000 + UInt64(index) : 0 }
  api.bundle_graph_get_assets_with_tag = { buffer, graph, tag in
    guard let buffer, let tag else { return false }
    let id = withUnsafeBytes(of: tag.pointee) { Array($0) }
    let indices = (0..<3).filter { index in
      tags.withLock { $0[graph * 1000 + UInt64(index)]?.contains(id) ?? false }
    }.flatMap { index in
      withUnsafeBytes(of: UInt32(index).littleEndian) { Array($0) }
    }
    buffer.pointee = hostBuffer(indices, isUTF8: false, owner: graph)
    return true
  }
  // Loading bundle n loads those from n to 3.
  api.bundle_graph_get_referenced_bundles = { buffer, graph, bundle in
    guard let buffer, bundle <= 3 else { return false }
    let indices = (bundle...3).flatMap { index in
      withUnsafeBytes(of: UInt64(index).littleEndian) { Array($0) }
    }
    buffer.pointee = hostBuffer(indices, isUTF8: false, owner: graph)
    return true
  }
  // Asset n uses n exports.
  // Dependency 4 of asset 1 requests "a" from asset 2, where it's "b", and "x", which
  // nothing provides.
  api.bundle_graph_get_dependency_symbols = { buffer, graph, asset, dependency in
    guard let buffer, asset == 1, dependency == 4 else { return false }
    let symbols: [UInt8] =
      [1, 0, 0, 0, 0x61, 2, 0, 0, 0, 1, 0, 0, 0, 0x62]
      + [1, 0, 0, 0, 0x78, 0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0]
    buffer.pointee = hostBuffer(symbols, isUTF8: false, owner: graph)
    return true
  }
  api.bundle_graph_get_used_exports = { buffer, graph, asset in
    guard let buffer, asset < 3 else { return false }
    let names = (0..<asset).flatMap { index in
      let name = Array("export\(index)".utf8)
      return withUnsafeBytes(of: UInt32(name.count).littleEndian) { Array($0) } + name
    }
    buffer.pointee = hostBuffer(names, isUTF8: false, owner: graph)
    return true
  }
  api.fs_glob = { buffer, options, pattern, count in
    guard let buffer, let pattern = string(pattern, count) else {
      return IoStatus(PARCEL_IO_ERROR.rawValue)
    }
    guard pattern.hasPrefix("/") else {
      buffer.pointee = hostBuffer("Expected an absolute pattern", owner: options)
      return IoStatus(PARCEL_IO_ERROR.rawValue)
    }
    if pattern != "/none/*" {
      buffer.pointee = hostBuffer("/app/a.js\0/app/b c.js\0", owner: options)
    }
    return IoStatus(PARCEL_IO_OK.rawValue)
  }
  // Even options handles have a dist dir, and optimize.
  api.options_get_dist_dir = { buffer, options in
    if options % 2 == 0 { buffer?.pointee = hostBuffer("/out", owner: options) }
  }
  api.options_get_public_url = { $0?.pointee = hostBuffer("/public/", owner: $1) }
  api.options_get_should_optimize = { $0 % 2 == 0 }
}

// ── Calling entry points ────────────────────────────────────────────────────

/// Runs `body` with an initialized `P`'s state, which it then deinitializes.
private func withState<P: Plugin, R>(
  of plugin: P.Type, _ body: (UnsafeMutableRawPointer?) throws -> R
) rethrows -> R {
  var state: UnsafeMutableRawPointer?
  withSized(InitArgs.self) { args in
    args.pointee.api = UnsafePointer(mockAPI)
    args.pointee.options = 1
    #expect(PluginExports<P>.initialize(args, &state, nil) == 0)
  }
  defer { PluginExports<P>.deinitialize(state) }
  return try body(state)
}

/// Calls `body` with a diagnostic out-param like Parcel's, and returns the messages
/// it was failed with along with what `body` returned.
private func withDiagnostic<R>(
  _ body: (UnsafeMutablePointer<CParcelABI.DiagnosticOptions>) -> R
) -> (R, [String]) {
  let list = nextHandle.add(1, ordering: .relaxed).newValue
  return withSized(CParcelABI.DiagnosticOptions.self) { raw in
    raw.pointee.diagnostics = list
    let result = body(raw)
    #expect(raw.pointee.message.data == nil)
    return (result, diagnostics.withLock { $0[list] } ?? [])
  }
}

/// What an entry point wrote to a `GeneratedModule`, whose buffers this frees as Parcel
/// does.
private struct LinkOutcome: Equatable {
  var generated = false
  var code: [UInt8]?
  var exports: [UInt8]?
  var id: String?
  var errors: [String] = []
}

private func linkOutcome(
  _ body: (
    UnsafeMutablePointer<CParcelABI.GeneratedModule>,
    UnsafeMutablePointer<CParcelABI.DiagnosticOptions>
  ) -> Void
) -> LinkOutcome {
  withSized(CParcelABI.GeneratedModule.self) { result in
    let ((), errors) = withDiagnostic { body(result, $0) }
    return LinkOutcome(
      generated: result.pointee.generated, code: takeBytes(&result.pointee.code),
      exports: takeBytes(&result.pointee.exports),
      id: takeString(&result.pointee.id), errors: errors)
  }
}

@Suite struct EntryResolverEntryPointTests {
  private func resolveEntry<P: Plugin>(_ path: String, with plugin: P.Type) -> (
    resolved: Bool, entries: [RecordedEntry], errors: [String]
  ) {
    let handle = nextHandle.add(1, ordering: .relaxed).newValue
    let (resolved, errors) = withState(of: plugin) { state in
      withDiagnostic { diagnostic in
        withBytes(path) { path, count in
          plugin == FrameworkPlugin.self
            ? parcel_plugin_resolve_entry(path, count, 1, handle, state, diagnostic)
            : PluginExports<P>.resolveEntry(path, Int(count), 1, handle, state, diagnostic)
        }
      }
    }
    return (resolved, entries.withLock { $0[handle] } ?? [], errors)
  }

  @Test func addsEachEntry() throws {
    let (resolved, entries, errors) = resolveEntry("/app", with: FrameworkPlugin.self)
    #expect(resolved)
    #expect(errors == [])
    try #require(entries.count == 2)

    // Whatever is unset is left for Parcel to fill in, but an empty URL is set.
    let client = entries[0]
    #expect(client.filePath == "/app/client.js")
    #expect(client.code == nil && client.distEntry == nil)
    #expect(
      client.target
        == RecordedTarget(
          environment: 0, flags: 0, outputFormat: 0, sourceType: 0, shouldOptimize: false,
          includeNodeModules: false, isLibrary: false, isIsomorphic: false, safari: 15 << 8 | 4, distDir: nil,
          publicURL: "", defines: nil, conditions: 0, customConditions: [], environments: []))

    let server = entries[1]
    #expect(server.filePath == "/app/server.js")
    #expect(server.code == "")  // Generated, as an empty file, rather than unset.
    #expect(server.distEntry == "/out/main.js")
    let target = server.target
    #expect(target.environment == Environment.node.rawValue)
    #expect(target.flags == 0b11_1111)
    #expect(target.outputFormat == OutputFormat.commonJS.rawValue)
    #expect(target.sourceType == SourceType.script.rawValue)
    #expect(!target.shouldOptimize && target.includeNodeModules && target.isLibrary)
    #expect(!target.isIsomorphic && target.environments.first?.isIsomorphic == true)
    #expect(target.safari == nil)
    #expect(target.distDir == "/out")
    #expect(target.publicURL == "/static/")
    #expect(target.defines == ["__DEV__": "false", "VERSION": "\"1.2.3\""])
    #expect(target.conditions == ExportsConditions.reactServer.rawValue)
    #expect(target.customConditions == ["my-framework"])

    try #require(target.environments.count == 2)
    #expect(target.environments[0].environment == Environment.browser.rawValue)
    #expect(target.environments[0].flags == 0)
    #expect(target.environments[0].publicURL == "/client/")
    // Set, but empty: none, rather than the entry's.
    #expect(target.environments[1].environment == Environment.reactServer.rawValue)
    #expect(target.environments[1].defines == [:])
    #expect(
      target.environments[1].flags
        == UInt8(PARCEL_TARGET_HAS_DEFINES.rawValue | PARCEL_TARGET_HAS_CONDITIONS.rawValue))
  }

  @Test func leavesOtherPathsToTheNextResolver() {
    let (resolved, entries, errors) = resolveEntry("/other", with: FrameworkPlugin.self)
    #expect(!resolved && entries.isEmpty && errors.isEmpty)
  }

  @Test func resolvesToNoEntries() {
    let (resolved, entries, errors) = resolveEntry("/empty", with: FrameworkPlugin.self)
    #expect(resolved && entries.isEmpty && errors.isEmpty)
  }

  @Test func reportsWhatItThrows() {
    let (resolved, _, errors) = resolveEntry("/throws", with: FrameworkPlugin.self)
    #expect(!resolved)
    #expect(errors == ["no app here"])
  }

  @Test func reportsAnEntryParcelRejects() {
    let (resolved, _, errors) = resolveEntry("/relative", with: FrameworkPlugin.self)
    #expect(!resolved)
    #expect(errors.count == 1 && errors[0].contains("could not add the entry app.js"))
  }

  @Test func reportsNestedEnvironments() {
    let (resolved, entries, errors) = resolveEntry("/nested", with: FrameworkPlugin.self)
    #expect(!resolved && entries.isEmpty)
    #expect(errors.count == 1 && errors[0].contains("environments of its own"))
  }

  @Test func reportsAPluginThatIsNotOne() {
    let (resolved, _, errors) = resolveEntry("/app", with: NotOne.self)
    #expect(!resolved)
    #expect(errors == ["NotOne is configured as an entry resolver, but is not one"])
  }

  private func generateOutputs<P: Plugin>(
    for entries: [(path: StaticString, bundle: UInt)], with plugin: P.Type
  ) -> (outputs: [RecordedOutput], errors: [String]) {
    let raw = entries.map {
      CParcelABI.BuiltEntry(
        path: $0.path.utf8Start, path_len: UInt($0.path.utf8CodeUnitCount), bundle: $0.bundle)
    }
    let handle = nextHandle.add(1, ordering: .relaxed).newValue
    let ((), errors) = withState(of: plugin) { state in
      withDiagnostic { diagnostic in
        if plugin == FrameworkPlugin.self {
          parcel_plugin_generate_outputs(raw, UInt(raw.count), 1, 1, handle, state, diagnostic)
        } else {
          PluginExports<P>.generateOutputs(raw, raw.count, 1, 1, handle, state, diagnostic)
        }
      }
    }
    return (outputs.withLock { $0[handle] } ?? [], errors)
  }

  @Test func generatesOutputs() {
    let (outputs, errors) = generateOutputs(for: [("/app", 0)], with: FrameworkPlugin.self)
    #expect(errors == [])
    #expect(
      outputs == [
        RecordedOutput(path: "/out/a.json", contents: Array("{}".utf8)),
        RecordedOutput(path: "/out/b.bin", contents: [0, 0xff]),
        RecordedOutput(path: "/out/empty", contents: []),
      ])
  }

  @Test func passesEveryEntry() {
    let (outputs, errors) = generateOutputs(
      for: [("/entries", 2), ("/entries", 0), ("/other.js", 1)], with: FrameworkPlugin.self)
    #expect(errors == [])
    #expect(outputs.map(\.path) == ["/entries/2", "/entries/0", "/other.js/1"])
  }

  @Test func generatesNoOutputsByDefault() {
    let (outputs, errors) = generateOutputs(for: [("/app", 0)], with: Minimal.self)
    #expect(outputs == [] && errors == [])
  }

  @Test func reportsOutputErrors() {
    #expect(generateOutputs(for: [("/x", 0)], with: FrameworkPlugin.self).errors == ["no outputs"])
    let errors = generateOutputs(for: [("/relative", 0)], with: FrameworkPlugin.self).errors
    #expect(errors.count == 1 && errors[0].contains("a.json: its path must be absolute"))
  }

  /// The graph is valid only until the call that received it returns.
  @Test func usingAnEscapedBundleGraphTraps() async throws {
    let result = try await #require(
      processExitsWith: .failure, observing: [\.standardErrorContent]
    ) {
      withState(of: FrameworkPlugin.self) { state in
        let path: StaticString = "/escape"
        var entry = CParcelABI.BuiltEntry(
          path: path.utf8Start, path_len: UInt(path.utf8CodeUnitCount), bundle: 0)
        parcel_plugin_generate_outputs(&entry, 1, 1, 1, 1, state, nil)
      }
      _ = escapedGraph.withLock { $0 }?.assetCount
    }
    #if DEBUG  // Release builds don't print why they trap.
      let message = String(decoding: result.standardErrorContent, as: UTF8.self)
      #expect(message.contains("BundleGraph used after the generateOutputs call"))
    #endif
  }
}

@Suite struct LinkerEntryPointTests {
  private func link(
    _ index: UInt, bundle: UInt = .max, size: Int = MemoryLayout<CParcelABI.LinkDependency>.size
  ) -> LinkOutcome {
    withState(of: FrameworkPlugin.self) { state in
      linkOutcome { result, diagnostic in
        withSized(CParcelABI.LinkDependency.self) { dependency in
          dependency.pointee.size = UInt(size)
          dependency.pointee.importer = 7
          dependency.pointee.dependency_index = index
          dependency.pointee.bundle = bundle
          parcel_plugin_link(1, dependency, 1, result, state, diagnostic)
        }
      }
    }
  }

  @Test func linksADependency() {
    let code: GeneratedCode = "module.exports = \(require: 3);"
    #expect(link(0) == LinkOutcome(generated: true, code: code.encoded))
  }

  @Test func linksWithAnID() {
    let code: GeneratedCode = "\(bundleURL: 5)"
    #expect(link(1, bundle: 5) == LinkOutcome(generated: true, code: code.encoded, id: "my-id"))
  }

  @Test func linksWithExports() {
    let symbol: [UInt8] = [8, 2, 0, 0, 0, 1, 0, 0, 0, 0x78]
    let text: [UInt8] = [0, 1, 0, 0, 0, 0x31]
    // Sorted by name.
    let exports = [1, 0, 0, 0, 0x61, 10, 0, 0, 0] + symbol + [1, 0, 0, 0, 0x62, 6, 0, 0, 0] + text
    #expect(link(3) == LinkOutcome(generated: true, exports: exports))
  }

  @Test func leavesOtherDependenciesAlone() {
    #expect(link(9) == LinkOutcome())
  }

  @Test func reportsWhatItThrows() {
    #expect(link(2) == LinkOutcome(errors: ["cannot link"]))
  }

  /// A size no Parcel with linkers reports: nothing past it may be read.
  @Test func reportsADependencyThatIsTooSmall() {
    #expect(link(0, size: 16) == LinkOutcome(errors: ["Parcel passed no dependency to link"]))
  }

  @Test func generatesAModule() {
    func generate(_ index: UInt) -> LinkOutcome {
      withState(of: FrameworkPlugin.self) { state in
        linkOutcome { result, diagnostic in
          withSized(CParcelABI.GenerateDependency.self) { dependency in
            dependency.pointee.importer = 7
            dependency.pointee.dependency_index = index
            parcel_plugin_generate(1, dependency, 1, result, state, diagnostic)
          }
        }
      }
    }
    let code: GeneratedCode = "\(assetID: 7)"
    #expect(generate(0) == LinkOutcome(generated: true, code: code.encoded))
    #expect(generate(1) == LinkOutcome())
    #expect(generate(2) == LinkOutcome(errors: ["cannot generate"]))
  }

  @Test func linksAnEntry() {
    func linkEntry(_ bundle: UInt) -> LinkOutcome {
      withState(of: FrameworkPlugin.self) { state in
        linkOutcome { parcel_plugin_link_entry(1, bundle, 1, $0, state, $1) }
      }
    }
    let code: GeneratedCode = "\(bundleName: 0)"
    #expect(linkEntry(0) == LinkOutcome(generated: true, code: code.encoded))
    #expect(linkEntry(1) == LinkOutcome())
    #expect(linkEntry(2) == LinkOutcome(errors: ["cannot link entry"]))
  }

  @Test func linksNothingByDefault() {
    withState(of: Minimal.self) { state in
      withSized(CParcelABI.LinkDependency.self) { dependency in
        #expect(
          linkOutcome { PluginExports<Minimal>.link(1, dependency, 1, $0, state, $1) }
            == LinkOutcome())
      }
      withSized(CParcelABI.GenerateDependency.self) { dependency in
        #expect(
          linkOutcome { PluginExports<Minimal>.generate(1, dependency, 1, $0, state, $1) }
            == LinkOutcome())
      }
      #expect(
        linkOutcome { PluginExports<Minimal>.linkEntry(1, 0, 1, $0, state, $1) } == LinkOutcome())
    }
  }

  @Test func reportsAPluginThatIsNotOne() {
    let outcome = withState(of: NotOne.self) { state in
      linkOutcome { PluginExports<NotOne>.linkEntry(1, 0, 1, $0, state, $1) }
    }
    #expect(outcome.errors == ["NotOne is configured as a linker, but is not one"])
  }
}

@Suite struct ResolverEntryPointTests {
  /// Resolves `specifier` into a result of `size` bytes, and calls `body` with what
  /// was written and the errors, before freeing it as Parcel does.
  private func resolve(
    _ specifier: String, size: Int = MemoryLayout<CParcelABI.ResolveResult>.size,
    _ body: (inout CParcelABI.ResolveResult, [String]) -> Void
  ) {
    withState(of: FrameworkPlugin.self) { state in
      withSized(CParcelABI.ResolveResult.self) { result in
        result.pointee.size = UInt(size)
        let ((), errors) = withDiagnostic { diagnostic in
          withBytes(specifier) {
            parcel_plugin_resolve(1, $0, $1, nil, 0, 1, result, state, diagnostic)
          }
        }
        body(&result.pointee, errors)
        freeHostBuffer(&result.pointee.file_path)
        freeHostBuffer(&result.pointee.code)
        freeHostBuffer(&result.pointee.tags)
      }
    }
  }

  @Test func generatedModule() {
    resolve("module") { result, errors in
      #expect(errors == [])
      #expect(result.resolution_type == UInt8(PARCEL_RESOLUTION_GENERATED.rawValue))
      #expect(result.file_path.data == nil)
    }
  }

  @Test func generatedCodeAndTags() {
    resolve("generated") { result, errors in
      #expect(errors == [])
      #expect(result.resolution_type == UInt8(PARCEL_RESOLUTION_FILE_PATH.rawValue))
      #expect(takeBytes(&result.code) == [1, 2])
      #expect(
        takeBytes(&result.tags) == FrameworkPlugin.generated.id + Tag("other", owner: "p").id)
      #expect(!result.load)
    }
  }

  /// Parcel can't tell an empty buffer from none, so the result says it has code.
  @Test func generatedEmptyCode() {
    resolve("empty") { result, errors in
      #expect(errors == [])
      #expect(result.code.data == nil && result.has_code)
    }
    resolve("generated") { result, _ in #expect(!result.has_code) }
  }

  @Test func taggedVirtualModule() {
    resolve("virtual") { result, errors in
      #expect(errors == [])
      #expect(result.load && result.code.data == nil)
      #expect(takeBytes(&result.tags) == FrameworkPlugin.generated.id)
    }
  }

  /// A Parcel that predates a field allocated a smaller struct, so nothing at all is
  /// written.
  @Test(arguments: [
    ("generated", MemoryLayout<CParcelABI.ResolveResult>.offset(of: \.code)!, "generate code"),
    ("generated", MemoryLayout<CParcelABI.ResolveResult>.offset(of: \.tags)!, "tag assets"),
    (
      "virtual", MemoryLayout<CParcelABI.ResolveResult>.offset(of: \.load)!,
      "load virtual modules"
    ),
    (
      "empty", MemoryLayout<CParcelABI.ResolveResult>.offset(of: \.has_code)!, "generate empty code"
    ),
  ])
  func olderParcels(specifier: String, size: Int, feature: String) {
    resolve(specifier, size: size) { result, errors in
      #expect(errors == ["This version of Parcel does not support resolvers that \(feature)"])
      #expect(result.resolution_type == 0 && result.file_path.data == nil)
      #expect(result.code.data == nil && result.tags.data == nil && !result.load)
    }
  }

  @Test func plainFilesWorkWithOlderParcels() {
    let size = MemoryLayout<CParcelABI.ResolveResult>.offset(of: \.code)!
    resolve("file", size: size) { result, errors in
      #expect(errors == [] && takeString(&result.file_path) == "/b.js")
    }
  }
}

/// Host functions the new roles use, through the handles that expose them.
@Suite struct HostFunctionTests {
  private func withOptions<R>(even: Bool = true, _ body: (ParcelPlugin.Options) throws -> R)
    rethrows -> R
  {
    #expect(installAPI(UnsafeRawPointer(mockAPI)))
    let handle = nextHandle.add(1, ordering: .relaxed).newValue * 2 + (even ? 0 : 1)
    let scope = CallScope("test")
    defer { scope.close() }
    // Every buffer the host handed out for the call is freed.
    defer { #expect(liveBufferCount(of: handle) == 0) }
    return try body(ParcelPlugin.Options(raw: handle, scope: scope))
  }

  @Test func buildOptions() {
    withOptions { options in
      #expect(options.distDir == "/out")
      #expect(options.publicURL == "/public/")
      #expect(options.shouldOptimize)
    }
    withOptions(even: false) { options in
      #expect(options.distDir == nil)
      #expect(!options.shouldOptimize)
    }
  }

  @Test func glob() throws {
    try withOptions { (options) throws in
      #expect(try options.fileSystem.glob("/app/*") == ["/app/a.js", "/app/b c.js"])
      #expect(try options.fileSystem.glob("/none/*") == [])
      #expect(
        throws: FileSystemError.failed(path: "app/*", message: "Expected an absolute pattern")
      ) {
        try options.fileSystem.glob("app/*")
      }
    }
  }

  @Test func assetTags() {
    withOptions { options in
      let asset = ParcelPlugin.Asset(raw: options.raw, options: options)
      let (a, b) = (Tag("a"), Tag("b"))
      #expect(!asset.hasTag(a))
      asset.addTag(a)
      #expect(asset.hasTag(a) && !asset.hasTag(b))
      #expect(tags.withLock { $0[options.raw] } == [a.id])
      asset.removeTag(a)
      #expect(!asset.hasTag(a))
    }
  }

  @Test func bundleGraphQueries() {
    withOptions { options in
      let graph = ParcelPlugin.BundleGraph(raw: options.raw, options: options)
      let tag = Tag("found")
      tags.withLock { $0[options.raw * 1000 + 1] = [tag.id] }
      #expect(graph.assets(tagged: tag).map(\.index) == [1])
      #expect(graph.asset(at: 1)?.hasTag(tag) == true)
      #expect(graph.assets(tagged: Tag("missing")).isEmpty)

      #expect(graph.referencedBundles(of: 1) == [1, 2, 3])
      #expect(graph.referencedBundles(of: 4) == [])
      #expect(graph.referencedBundles(of: -1) == [])

      #expect(graph.usedExports(of: 2) == ["export0", "export1"])
      #expect(graph.usedExports(of: 0) == [])

      #expect(
        graph.symbols(ofDependency: 4, of: 1) == [
          DependencySymbol(name: "a", asset: 2, exportName: "b"),
          DependencySymbol(name: "x", asset: nil, exportName: ""),
        ])
      #expect(graph.symbols(ofDependency: 0, of: 9) == [])
      #expect(graph.symbols(ofDependency: -1, of: 1) == [])
    }
  }
}
