internal import CParcelABI

#if canImport(FoundationEssentials)
  import FoundationEssentials
#else
  import Foundation
#endif

/// The implementations of the C entry points Parcel calls, which
/// ``parcelPlugin(_:)`` exports for `P`.
///
/// Each entry point runs the plugin method as a task on the calling thread (see
/// ``Plugin``), and closes the handles it passed in before returning.
///
/// Not part of the SDK's API: public only so the expansion of
/// ``parcelPlugin(_:)`` can call it, and free to change with any release. Export
/// a plugin with the macro rather than calling these.
public enum PluginExports<P: Plugin> {
  // ── Init ─────────────────────────────────────────────────────────────────

  public static func initialize(
    _ args: UnsafeRawPointer?,
    _ state: UnsafeMutablePointer<UnsafeMutableRawPointer?>?,
    _ diagnostic: UnsafeMutableRawPointer?
  ) -> UInt8 {
    // Copied up to the `size` Parcel reports, since a Parcel built before a
    // field this SDK knows was appended allocates less. Every field read here is
    // in the first layout, which any Parcel calling `parcel_plugin_init2` fills in.
    let minSize = MemoryLayout<InitArgs>.offset(of: \.options)! + MemoryLayout<UInt64>.size
    guard let args, let args = readSized(args, as: InitArgs.self, minSize: minSize) else {
      return 2  // PARCEL_INIT_INCOMPATIBLE
    }
    // Must come first: every other SDK call, including writing a diagnostic,
    // goes through this table. Parcel describes the mismatch itself.
    guard installAPI(UnsafeRawPointer(args.api)) else {
      return 2  // PARCEL_INIT_INCOMPATIBLE
    }

    let json: [UInt8] =
      if let config = args.config, args.config_len > 0 {
        Array(UnsafeBufferPointer(start: config, count: Int(args.config_len)))
      } else {
        Array("{}".utf8)
      }
    let configPath: String =
      if let path = args.config_path, args.config_path_len > 0 {
        String(
          decoding: UnsafeBufferPointer(start: path, count: Int(args.config_path_len)),
          as: UTF8.self)
      } else {
        ""
      }
    let rawOptions = args.options
    let scope = CallScope("init")
    defer { scope.close() }
    let result = runOnHostThread { () async throws -> PluginState in
      let config = try JSONDecoder().decode(P.Config.self, from: Data(json))
      let context = InitContext(
        configPath: configPath, options: Options(raw: rawOptions, scope: scope))
      return PluginState(try await P(config: config, context: context))
    }

    switch result {
    case .success(let plugin):
      state?.pointee = Unmanaged.passRetained(plugin).toOpaque()
      return 0  // PARCEL_INIT_OK
    case .failure(let error):
      reportError(error, to: diagnostic)
      return 1  // PARCEL_INIT_ERROR
    }
  }

  public static func deinitialize(_ state: UnsafeMutableRawPointer?) {
    guard let state else { return }
    Unmanaged<PluginState>.fromOpaque(state).release()
  }

  // ── Transform ────────────────────────────────────────────────────────────

  public static func transform(
    _ asset: UInt64,
    _ options: UInt64,
    _ state: UnsafeMutableRawPointer?,
    _ diagnostic: UnsafeMutableRawPointer?
  ) {
    guard let transformer = role(state, diagnostic, \.transformer, "a transformer") else { return }
    let scope = CallScope("transform")
    defer { scope.close() }

    let result = runOnHostThread {
      let options = Options(raw: options, scope: scope)
      try await transformer.transform(Asset(raw: asset, options: options), options: options)
    }
    if case .failure(let error) = result {
      reportError(error, to: diagnostic)
    }
  }

  // ── Resolve ──────────────────────────────────────────────────────────────

  public static func resolve(
    _ dependency: UInt64,
    _ specifier: UnsafePointer<UInt8>?,
    _ specifierLength: Int,
    _ pipeline: UnsafePointer<UInt8>?,
    _ pipelineLength: Int,
    _ options: UInt64,
    _ output: UnsafeMutableRawPointer?,
    _ state: UnsafeMutableRawPointer?,
    _ diagnostic: UnsafeMutableRawPointer?
  ) {
    guard let resolver = role(state, diagnostic, \.resolver, "a resolver") else { return }
    let specifier = decodeString(specifier, specifierLength)
    let pipeline = pipeline.map { decodeString($0, pipelineLength) }
    let scope = CallScope("resolve")
    defer { scope.close() }

    let result = runOnHostThread {
      let options = Options(raw: options, scope: scope)
      return try await resolver.resolve(
        Dependency(raw: dependency, options: options), specifier: specifier, pipeline: pipeline,
        options: options)
    }

    switch result {
    case .success(let resolution):
      guard let output = output?.assumingMemoryBound(to: CParcelABI.ResolveResult.self) else {
        return
      }
      // Parcel allocated and sized this, so it is written field by field. Every
      // field here is in the first layout but `code`, `tags` and `load`, which are
      // checked against `size` first, so an error leaves nothing written.
      if case .file(let file) = resolution,
        let unsupported = unsupportedFeature(of: file, size: output.pointee.size)
      {
        reportError(
          Diagnostic("This version of Parcel does not support resolvers that \(unsupported)"),
          to: diagnostic)
        return
      }
      switch resolution {
      case .unresolved:
        output.pointee.resolution_type = 0
      case .file(let file):
        output.pointee.resolution_type = 1
        output.pointee.file_path = allocBuffer(file.path)
        if let pipeline = file.pipeline, !pipeline.isEmpty {
          output.pointee.pipeline = allocBuffer(pipeline)
        }
        if let code = file.code {
          write(code, to: &output.pointee.code)
          // An empty buffer is the same as none.
          if output.pointee.code.data == nil {
            output.pointee.has_code = true
          }
        }
        if !file.tags.isEmpty {
          withBytes(file.tags.flatMap(\.id)) { parcel_buffer_write(&output.pointee.tags, $0, $1) }
        }
        if file.isVirtual {
          output.pointee.load = true
        }
      case .external:
        output.pointee.resolution_type = 2
      case .excluded:
        output.pointee.resolution_type = 3
      case .generated:
        output.pointee.resolution_type = 4
      }
    case .failure(let error):
      reportError(error, to: diagnostic)
    }
  }

  /// What `file` uses that a Parcel whose `ResolveResult` is `size` bytes predates.
  private static func unsupportedFeature(of file: ResolvedFile, size: UInt) -> String? {
    typealias Raw = CParcelABI.ResolveResult
    func has<T>(_ field: KeyPath<Raw, T>) -> Bool {
      size >= UInt(MemoryLayout<Raw>.offset(of: field)! + MemoryLayout<T>.stride)
    }
    if file.isVirtual, !has(\.load) { return "load virtual modules" }
    if file.code != nil, !has(\.code) { return "generate code" }
    if file.code == .string("") || file.code == .bytes([]), !has(\.has_code) {
      return "generate empty code"
    }
    if !file.tags.isEmpty, !has(\.tags) { return "tag assets" }
    return nil
  }

  // ── Load ─────────────────────────────────────────────────────────────────

  public static func load(
    _ args: UnsafeRawPointer?,
    _ state: UnsafeMutableRawPointer?,
    _ diagnostic: UnsafeMutableRawPointer?
  ) {
    guard let loader = role(state, diagnostic, \.loader, "a loader") else { return }
    // Every field read here is in the first layout, which any Parcel calling
    // `parcel_plugin_load` fills in.
    guard let args = args?.assumingMemoryBound(to: LoadArgs.self).pointee else {
      reportError(Diagnostic("Parcel passed no arguments to load"), to: diagnostic)
      return
    }
    let scope = CallScope("load")
    defer { scope.close() }

    let result = runOnHostThread {
      let options = Options(raw: args.options, scope: scope)
      try await loader.load(Asset(raw: args.asset, options: options), options: options)
    }
    if case .failure(let error) = result {
      reportError(error, to: diagnostic)
    }
  }

  // ── Resolve entry ────────────────────────────────────────────────────────

  public static func resolveEntry(
    _ path: UnsafePointer<UInt8>?,
    _ pathLength: Int,
    _ options: UInt64,
    _ entries: UInt64,
    _ state: UnsafeMutableRawPointer?,
    _ diagnostic: UnsafeMutableRawPointer?
  ) -> Bool {
    guard let resolver = role(state, diagnostic, \.entryResolver, "an entry resolver") else {
      return false
    }
    let path = decodeString(path, pathLength)
    let scope = CallScope("resolveEntry")
    defer { scope.close() }

    let result = runOnHostThread {
      try await resolver.resolveEntry(path, options: Options(raw: options, scope: scope))
    }
    do {
      guard let resolved = try result.get() else { return false }
      for entry in resolved {
        try entry.add(to: entries)
      }
      return true
    } catch {
      reportError(error, to: diagnostic)
      return false
    }
  }

  // ── Generate outputs ─────────────────────────────────────────────────────

  public static func generateOutputs(
    _ entries: UnsafeRawPointer?,
    _ entryCount: Int,
    _ bundleGraph: UInt64,
    _ options: UInt64,
    _ outputs: UInt64,
    _ state: UnsafeMutableRawPointer?,
    _ diagnostic: UnsafeMutableRawPointer?
  ) {
    guard let resolver = role(state, diagnostic, \.entryResolver, "an entry resolver") else {
      return
    }
    let entries = UnsafeBufferPointer(
      start: entries?.assumingMemoryBound(to: CParcelABI.BuiltEntry.self), count: entryCount
    ).map(BuiltEntry.init)
    let scope = CallScope("generateOutputs")
    defer { scope.close() }

    let result = runOnHostThread {
      let options = Options(raw: options, scope: scope)
      return try await resolver.generateOutputs(
        for: entries, in: BundleGraph(raw: bundleGraph, options: options), options: options)
    }
    do {
      for output in try result.get() {
        try output.add(to: outputs)
      }
    } catch {
      reportError(error, to: diagnostic)
    }
  }

  // ── Link ─────────────────────────────────────────────────────────────────

  public static func link(
    _ bundleGraph: UInt64,
    _ dependency: UnsafeRawPointer?,
    _ options: UInt64,
    _ output: UnsafeMutableRawPointer?,
    _ state: UnsafeMutableRawPointer?,
    _ diagnostic: UnsafeMutableRawPointer?
  ) {
    let minSize =
      MemoryLayout<CParcelABI.LinkDependency>.offset(of: \.bundle)! + MemoryLayout<UInt>.size
    guard
      let raw = dependency.flatMap({
        readSized($0, as: CParcelABI.LinkDependency.self, minSize: minSize)
      })
    else {
      reportError(Diagnostic("Parcel passed no dependency to link"), to: diagnostic)
      return
    }
    let dependency = LinkDependency(raw)
    generateModule("link", \.linker, "a linker", bundleGraph, options, output, state, diagnostic) {
      try await $0.link(dependency, in: $1, options: $2)
    }
  }

  public static func generate(
    _ bundleGraph: UInt64,
    _ dependency: UnsafeRawPointer?,
    _ options: UInt64,
    _ output: UnsafeMutableRawPointer?,
    _ state: UnsafeMutableRawPointer?,
    _ diagnostic: UnsafeMutableRawPointer?
  ) {
    let minSize =
      MemoryLayout<CParcelABI.GenerateDependency>.offset(of: \.dependency_index)!
      + MemoryLayout<UInt>.size
    guard
      let raw = dependency.flatMap({
        readSized($0, as: CParcelABI.GenerateDependency.self, minSize: minSize)
      })
    else {
      reportError(Diagnostic("Parcel passed no dependency to generate"), to: diagnostic)
      return
    }
    let dependency = GenerateDependency(raw)
    generateModule(
      "generate", \.resolver, "a resolver", bundleGraph, options, output, state, diagnostic
    ) {
      try await $0.generate(dependency, in: $1, options: $2)
    }
  }

  public static func linkEntry(
    _ bundleGraph: UInt64,
    _ bundle: Int,
    _ options: UInt64,
    _ output: UnsafeMutableRawPointer?,
    _ state: UnsafeMutableRawPointer?,
    _ diagnostic: UnsafeMutableRawPointer?
  ) {
    generateModule(
      "linkEntry", \.linker, "a linker", bundleGraph, options, output, state, diagnostic
    ) {
      try await $0.linkEntry(bundle, in: $1, options: $2)
    }
  }

  /// Runs `body` with the plugin as `role`, and writes the module it returns, if any,
  /// to the `GeneratedModule` at `output`.
  private static func generateModule<Role: Sendable>(
    _ entry: StaticString,
    _ role: KeyPath<PluginState, Role?>,
    _ description: String,
    _ bundleGraph: UInt64,
    _ options: UInt64,
    _ output: UnsafeMutableRawPointer?,
    _ state: UnsafeMutableRawPointer?,
    _ diagnostic: UnsafeMutableRawPointer?,
    _ body: @escaping @Sendable (Role, BundleGraph, Options) async throws -> GeneratedModule?
  ) {
    guard let plugin = self.role(state, diagnostic, role, description) else { return }
    let scope = CallScope(entry)
    defer { scope.close() }

    let result = runOnHostThread {
      let options = Options(raw: options, scope: scope)
      return try await body(plugin, BundleGraph(raw: bundleGraph, options: options), options)
    }
    switch result {
    case .success(let module):
      guard let module,
        let output = output?.assumingMemoryBound(to: CParcelABI.GeneratedModule.self)
      else {
        return
      }
      // Parcel allocated and sized this, so it is written field by field. Every
      // field here is in the first layout; one added later must check `size` first.
      withBytes(module.code.encoded) { parcel_buffer_write(&output.pointee.code, $0, $1) }
      withBytes(module.encodedExports) {
        parcel_buffer_write(&output.pointee.exports, $0, $1)
      }
      if let id = module.id, !id.isEmpty {
        withBytes(id) { parcel_buffer_write_utf8(&output.pointee.id, $0, $1) }
      }
      output.pointee.generated = true
    case .failure(let error):
      reportError(error, to: diagnostic)
    }
  }

  // ── Name ─────────────────────────────────────────────────────────────────

  public static func name(
    _ bundleGraph: UInt64,
    _ bundle: UInt64,
    _ options: UInt64,
    _ output: UnsafeMutableRawPointer?,
    _ state: UnsafeMutableRawPointer?,
    _ diagnostic: UnsafeMutableRawPointer?
  ) {
    guard let namer = role(state, diagnostic, \.namer, "a namer") else { return }
    let scope = CallScope("name")
    defer { scope.close() }

    let result = runOnHostThread {
      let options = Options(raw: options, scope: scope)
      return try await namer.name(
        OutputBundle(raw: bundle, options: options),
        in: BundleGraph(raw: bundleGraph, options: options), options: options)
    }

    switch result {
    case .success(let name):
      if let name, !name.isEmpty,
        let output = output?.assumingMemoryBound(to: CParcelABI.Buffer.self)
      {
        withBytes(name) { parcel_buffer_write_utf8(output, $0, $1) }
      }
    case .failure(let error):
      reportError(error, to: diagnostic)
    }
  }

  // ── Optimize ─────────────────────────────────────────────────────────────

  public static func optimize(
    _ bundleGraph: UInt64,
    _ bundle: UInt64,
    _ contents: UnsafePointer<UInt8>?,
    _ contentsLength: Int,
    _ sourceMap: UnsafePointer<UInt8>?,
    _ sourceMapLength: Int,
    _ options: UInt64,
    _ output: UnsafeMutableRawPointer?,
    _ state: UnsafeMutableRawPointer?,
    _ diagnostic: UnsafeMutableRawPointer?
  ) {
    guard let optimizer = role(state, diagnostic, \.optimizer, "an optimizer") else { return }
    let contents =
      contents.map { Array(UnsafeBufferPointer(start: $0, count: contentsLength)) } ?? []
    // A null pointer means no source map; a non-null empty one is an empty map.
    let sourceMap = sourceMap.map { Array(UnsafeBufferPointer(start: $0, count: sourceMapLength)) }
    let scope = CallScope("optimize")
    defer { scope.close() }

    let result = runOnHostThread {
      let options = Options(raw: options, scope: scope)
      return try await optimizer.optimize(
        OutputBundle(raw: bundle, options: options),
        in: BundleGraph(raw: bundleGraph, options: options), contents: contents,
        sourceMap: sourceMap, options: options)
    }

    switch result {
    case .success(let optimized):
      guard let output = output?.assumingMemoryBound(to: CParcelABI.OptimizeResult.self) else {
        return
      }
      // Parcel allocated and sized this, so it is written field by field. Every
      // field here is in the first layout; one added later must check `size` first.
      write(optimized.contents, to: &output.pointee.contents)
      if let sourceMap = optimized.sourceMap {
        withBytes(sourceMap) { parcel_buffer_write(&output.pointee.source_map, $0, $1) }
      }
    case .failure(let error):
      reportError(error, to: diagnostic)
    }
  }

  // ── Report ───────────────────────────────────────────────────────────────

  public static func report(
    _ event: UnsafeRawPointer?,
    _ options: UInt64,
    _ state: UnsafeMutableRawPointer?,
    _ diagnostic: UnsafeMutableRawPointer?
  ) {
    // Read up to the size Parcel reported. Every field read here is in the first layout,
    // so an event too small to hold them all is not one this SDK can read.
    let minSize =
      MemoryLayout<CParcelABI.ReportEvent>.offset(of: \.changed_asset_count)!
      + MemoryLayout<UInt>.size
    guard let event, let event = readSized(event, as: CParcelABI.ReportEvent.self, minSize: minSize)
    else {
      return
    }
    guard let reporter = role(state, diagnostic, \.reporter, "a reporter") else { return }
    let scope = CallScope("report")
    defer { scope.close() }

    let diagnostics =
      event.diagnostics == 0 ? nil : Diagnostics(raw: event.diagnostics, scope: scope)
    let changedAssets: [AssetIndex] =
      if let changed = event.changed_assets, event.changed_asset_count > 0 {
        Array(UnsafeBufferPointer(start: changed, count: Int(event.changed_asset_count)))
      } else {
        []
      }
    let message = event.message.map { decodeString($0, Int(event.message_len)) }
    let (eventType, level) = (event.event_type, LogLevel(rawValue: event.level))
    let (bundleGraph, buildTime) = (
      event.bundle_graph, Duration.milliseconds(Int64(event.build_time_ms))
    )

    let result = runOnHostThread { () async throws -> Void in
      let options = Options(raw: options, scope: scope)
      switch eventType {
      case 0:
        try await reporter.buildStart(options: options)
      case 1:
        let event = BuildSuccess(
          bundleGraph: BundleGraph(raw: bundleGraph, options: options),
          buildTime: buildTime,
          changedAssets: changedAssets)
        try await reporter.buildSuccess(event, options: options)
      case 2:
        let event = BuildFailure(diagnostics: diagnostics ?? Diagnostics(raw: 0, scope: scope))
        try await reporter.buildFailure(event, options: options)
      case 3:
        let event = Log(
          level: level,
          message: message.map { .text($0) }
            ?? .diagnostics(diagnostics ?? Diagnostics(raw: 0, scope: scope)))
        try await reporter.log(event, options: options)
      default:
        // An event added to Parcel after this SDK was built. Reporting nothing
        // beats reporting it as the wrong kind of event.
        break
      }
    }
    if case .failure(let error) = result {
      reportError(error, to: diagnostic)
    }
  }

  // ── Helpers ──────────────────────────────────────────────────────────────

  /// The plugin's conformance to the protocol for an entry point, or a
  /// diagnostic saying it has none: the `.parcelrc` uses it for something it is
  /// not.
  private static func role<R>(
    _ state: UnsafeMutableRawPointer?,
    _ diagnostic: UnsafeMutableRawPointer?,
    _ role: KeyPath<PluginState, R?>,
    _ description: String
  ) -> R? {
    guard let state else {
      reportError(Diagnostic("plugin was not initialized"), to: diagnostic)
      return nil
    }
    let plugin = Unmanaged<PluginState>.fromOpaque(state).takeUnretainedValue()
    guard let conformance = plugin[keyPath: role] else {
      reportError(
        Diagnostic(
          "\(plugin.typeName) is configured as \(description), but is not one",
          hints: ["Conform \(plugin.typeName) to \(Self.protocolName(description))."]),
        to: diagnostic)
      return nil
    }
    return conformance
  }

  private static func protocolName(_ description: String) -> String {
    switch description {
    case "a transformer": "Transformer"
    case "a resolver": "Resolver"
    case "a loader": "Loader"
    case "an entry resolver": "EntryResolver"
    case "a namer": "Namer"
    case "a linker": "Linker"
    case "an optimizer": "Optimizer"
    default: "Reporter"
    }
  }
}

/// A plugin instance, with its conformances looked up once.
final class PluginState: Sendable {
  let typeName: String
  let transformer: (any Transformer)?
  let resolver: (any Resolver)?
  let loader: (any Loader)?
  let entryResolver: (any EntryResolver)?
  let namer: (any Namer)?
  let linker: (any Linker)?
  let optimizer: (any Optimizer)?
  let reporter: (any Reporter)?

  init(_ plugin: some Plugin) {
    typeName = String(describing: type(of: plugin))
    transformer = plugin as? any Transformer
    resolver = plugin as? any Resolver
    loader = plugin as? any Loader
    entryResolver = plugin as? any EntryResolver
    namer = plugin as? any Namer
    linker = plugin as? any Linker
    optimizer = plugin as? any Optimizer
    reporter = plugin as? any Reporter
  }
}
