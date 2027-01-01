internal import CParcelABI

/// An entry to build, which an ``EntryResolver`` resolves an entry the build was
/// given to.
///
/// ```swift
/// EntryOptions(
///   "\(root)/src/server.js",
///   target: TargetOptions(.node),
///   code: .string("export default () => 'hello';"))
/// ```
public struct EntryOptions: Hashable, Sendable {
  /// The absolute path of the entry's file.
  public var filePath: String
  /// What to build the entry for. Defaults to a browser target with every default.
  public var target: TargetOptions
  /// The entry's contents, for one the plugin generates, e.g. a framework's default
  /// when the project doesn't have its own, or `nil` to read the file.
  /// ``filePath`` then only names it: its type comes from the extension, and
  /// imports in it resolve from its directory, but the file need not exist.
  public var code: Content?
  /// The absolute path to write the entry's bundle to, in place of a name a namer
  /// chooses.
  public var distEntry: String?

  public init(
    _ filePath: String, target: TargetOptions = TargetOptions(), code: Content? = nil,
    distEntry: String? = nil
  ) {
    self.filePath = filePath
    self.target = target
    self.code = code
    self.distEntry = distEntry
  }

  /// Adds the entry to the `Entries` handle of a `parcel_plugin_resolve_entry` call.
  func add(to entries: UInt64) throws(Diagnostic) {
    guard target.environments.allSatisfy(\.environments.isEmpty) else {
      throw Diagnostic(
        "A target configured for another environment can't configure environments of its own")
    }
    let added = withCallMemory { memory in
      let raw = memory.sized(CParcelABI.EntryOptions.self)
      (raw.pointee.file_path, raw.pointee.file_path_len) = memory.bytes(filePath)
      if let code {
        (raw.pointee.code, raw.pointee.code_len) = memory.bytes(code)
      }
      if let distEntry {
        (raw.pointee.dist_entry, raw.pointee.dist_entry_len) = memory.bytes(distEntry)
      }
      let target = memory.sized(CParcelABI.TargetOptions.self)
      self.target.write(to: target, in: memory)
      raw.pointee.target = UnsafePointer(target)
      return parcel_entries_add(entries, raw)
    }
    guard added else {
      throw Diagnostic(
        "Parcel could not add the entry \(filePath): its paths must be absolute, and its target "
          + "only use options this version of Parcel supports")
    }
  }
}

/// The target of an ``EntryOptions``.
///
/// Whatever is left `nil` is filled in as for any entry: the output format from the
/// entry's extension and its package.json `type`, the engines from the package.json,
/// and the dist directory, public URL and optimization from the build's options (see
/// ``Options/distDir`` and so on).
public struct TargetOptions: Hashable, Sendable {
  public var environment: Environment
  public var outputFormat: OutputFormat?
  public var sourceType: SourceType?
  /// The minimum engine versions. `Engines()` for none.
  public var engines: Engines?
  /// The absolute path of the output directory.
  public var distDir: String?
  /// The URL the output is served from.
  public var publicURL: String?
  /// Whether to bundle packages from node_modules, rather than leave them to be
  /// imported at runtime.
  public var includeNodeModules: Bool?
  public var shouldOptimize: Bool?
  /// Globals, and member paths such as `process.env.API_URL` or
  /// `import.meta.env.API_URL`, the target's code has replaced by JavaScript
  /// expressions, given as source code:
  /// `["__DEV__": "false", "VERSION": "\"1.2.3\""]`. Code for other environments
  /// derived from this target has them too, unless their own targets set theirs.
  public var defines: [String: String]?
  /// Conditions to resolve packages' `exports` with, besides the environment's, e.g.
  /// ``ExportsConditions/reactServer``. Code for other environments of the same kind
  /// (server or browser) derived from this target has them too, unless their own
  /// targets set theirs, or ``customConditions``.
  public var conditions: ExportsConditions?
  /// Conditions like ``conditions`` that have no flag, e.g. a framework's.
  public var customConditions: [String]?
  public var isLibrary: Bool
  /// Whether servers run the target's code too, e.g. components a server renders to
  /// HTML. Server code can then import it with `env: 'browser'` and run it. Only for
  /// ``Environment/browser``.
  public var isIsomorphic: Bool
  /// The targets of other environments the entry's code switches to, e.g. the
  /// browser target of a server entry's client components:
  /// `TargetOptions(.node, environments: [TargetOptions(.browser, publicURL: "/static/")])`.
  ///
  /// What they leave `nil` is that of the target derived from this one, not filled in
  /// as for an entry. They can't be libraries or configure environments of their own,
  /// nor configure this target's environment, or another one twice.
  public var environments: [TargetOptions]

  public init(
    _ environment: Environment = .browser,
    outputFormat: OutputFormat? = nil,
    sourceType: SourceType? = nil,
    engines: Engines? = nil,
    distDir: String? = nil,
    publicURL: String? = nil,
    includeNodeModules: Bool? = nil,
    shouldOptimize: Bool? = nil,
    defines: [String: String]? = nil,
    conditions: ExportsConditions? = nil,
    customConditions: [String]? = nil,
    isLibrary: Bool = false,
    isIsomorphic: Bool = false,
    environments: [TargetOptions] = []
  ) {
    self.environment = environment
    self.outputFormat = outputFormat
    self.sourceType = sourceType
    self.engines = engines
    self.distDir = distDir
    self.publicURL = publicURL
    self.includeNodeModules = includeNodeModules
    self.shouldOptimize = shouldOptimize
    self.defines = defines
    self.conditions = conditions
    self.customConditions = customConditions
    self.isLibrary = isLibrary
    self.isIsomorphic = isIsomorphic
    self.environments = environments
  }

  /// Fills in `raw`, from ``CallMemory/sized(_:count:)``, with what it points to in
  /// `memory`.
  func write(to raw: UnsafeMutablePointer<CParcelABI.TargetOptions>, in memory: CallMemory) {
    raw.pointee.environment = environment.rawValue
    var flags: TargetOptionFlags = []
    if let outputFormat {
      flags.insert(.outputFormat)
      raw.pointee.output_format = outputFormat.rawValue
    }
    if let sourceType {
      flags.insert(.sourceType)
      raw.pointee.source_type = sourceType.rawValue
    }
    if let shouldOptimize {
      flags.insert(.shouldOptimize)
      raw.pointee.should_optimize = shouldOptimize
    }
    if let includeNodeModules {
      flags.insert(.includeNodeModules)
      raw.pointee.include_node_modules = includeNodeModules
    }
    if let defines {
      flags.insert(.defines)
      (raw.pointee.defines, raw.pointee.defines_len) = memory.array(
        defines.map { name, value in
          let (name, value) = (memory.bytes(name), memory.bytes(value))
          return TargetDefine(name: name.0, name_len: name.1, value: value.0, value_len: value.1)
        })
    }
    // One flag covers both kinds of condition.
    if conditions != nil || customConditions != nil {
      flags.insert(.conditions)
      raw.pointee.conditions = conditions?.rawValue ?? 0
      (raw.pointee.custom_conditions, raw.pointee.custom_conditions_len) =
        memory.customConditions(customConditions ?? [])
    }
    raw.pointee.flags = flags.rawValue
    raw.pointee.is_library = isLibrary
    raw.pointee.is_isomorphic = isIsomorphic
    if let engines {
      let rawEngines = memory.sized(CParcelABI.Engines.self)
      engines.write(to: rawEngines)
      raw.pointee.engines = UnsafePointer(rawEngines)
    }
    if let distDir {
      (raw.pointee.dist_dir, raw.pointee.dist_dir_len) = memory.bytes(distDir)
    }
    if let publicURL {
      (raw.pointee.public_url, raw.pointee.public_url_len) = memory.bytes(publicURL)
    }
    if !environments.isEmpty {
      let others = memory.sized(CParcelABI.TargetOptions.self, count: environments.count)
      for (index, target) in environments.enumerated() {
        target.write(to: others + index, in: memory)
      }
      raw.pointee.environments = UnsafePointer(others)
      raw.pointee.environments_len = UInt(environments.count)
    }
  }
}

/// Which optional fields of the ABI's `TargetOptions` are set.
struct TargetOptionFlags: OptionSet {
  var rawValue: UInt8

  static let outputFormat = Self(rawValue: 1 << 0)
  static let sourceType = Self(rawValue: 1 << 1)
  static let shouldOptimize = Self(rawValue: 1 << 2)
  static let includeNodeModules = Self(rawValue: 1 << 3)
  static let defines = Self(rawValue: 1 << 4)
  static let conditions = Self(rawValue: 1 << 5)
}

/// An entry an ``EntryResolver`` resolved, once it's built. See
/// ``EntryResolver/generateOutputs(for:in:options:)``.
public struct BuiltEntry: Hashable, Sendable {
  /// The path the build was given, which the resolver resolved to the entry.
  public let path: String
  /// The entry's bundle, for ``BundleGraph/bundle(at:)``.
  public let bundle: BundleIndex

  init(_ raw: CParcelABI.BuiltEntry) {
    path = decodeString(raw.path, Int(raw.path_len))
    bundle = BundleIndex(raw.bundle)
  }
}

/// A file an ``EntryResolver`` generates from the finished build. See
/// ``EntryResolver/generateOutputs(for:in:options:)``.
public struct OutputFile: Hashable, Sendable {
  /// The absolute path to write the file to.
  public var path: String
  public var contents: Content

  public init(path: String, contents: Content) {
    self.path = path
    self.contents = contents
  }

  /// Adds the file to the `Outputs` handle of a `parcel_plugin_generate_outputs`
  /// call.
  func add(to outputs: UInt64) throws(Diagnostic) {
    let added = withBytes(path) { path, pathCount in
      switch contents {
      case .string(let string):
        withBytes(string) { parcel_outputs_add(outputs, path, pathCount, $0, $1) }
      case .bytes(let bytes):
        withBytes(bytes) { parcel_outputs_add(outputs, path, pathCount, $0, $1) }
      }
    }
    guard added else {
      throw Diagnostic(
        "Parcel could not write the generated file \(path): its path must be absolute")
    }
  }
}
