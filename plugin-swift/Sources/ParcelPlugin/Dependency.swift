internal import CParcelABI

/// A dependency to add to an asset, or to resolve, from a transformer.
public struct DependencyOptions: Hashable, Sendable {
  public var specifier: String
  public var specifierType: SpecifierType
  public var priority: Priority
  public var bundleBehavior: BundleBehavior
  public var flags: DependencyFlags
  public var conditions: ExportsConditions
  /// Package `exports` conditions without an `ExportsConditions` flag to resolve the dependency
  /// with, e.g. a framework's.
  public var customConditions: [String]
  public var importType: ImportType

  public init(
    _ specifier: String,
    specifierType: SpecifierType = .esm,
    priority: Priority = .sync,
    bundleBehavior: BundleBehavior = .none,
    flags: DependencyFlags = [],
    conditions: ExportsConditions = [],
    customConditions: [String] = [],
    importType: ImportType = .javaScript
  ) {
    self.specifier = specifier
    self.specifierType = specifierType
    self.priority = priority
    self.bundleBehavior = bundleBehavior
    self.flags = flags
    self.conditions = conditions
    self.customConditions = customConditions
    self.importType = importType
  }

  func withRaw<R>(_ body: (UnsafePointer<CParcelABI.DependencyOptions>) -> R) -> R {
    withBytes(specifier) { pointer, count in
      withSized(CParcelABI.DependencyOptions.self) { raw in
        raw.pointee.specifier = pointer
        raw.pointee.specifier_len = UInt(count)
        raw.pointee.specifier_type = specifierType.rawValue
        raw.pointee.priority = priority.rawValue
        raw.pointee.bundle_behavior = bundleBehavior.rawValue
        raw.pointee.flags = flags.rawValue
        raw.pointee.conditions = conditions.rawValue
        raw.pointee.import_type = importType.rawValue
        return withCustomConditions(customConditions) { custom, count in
          raw.pointee.custom_conditions = custom
          raw.pointee.custom_conditions_len = count
          return body(raw)
        }
      }
    }
  }
}

/// Calls `body` with `names` as Parcel reads them: an array of `CustomCondition`, or nil when
/// there are none.
private func withCustomConditions<R>(
  _ names: [String], _ body: (UnsafePointer<CustomCondition>?, UInt) -> R
) -> R {
  if names.isEmpty {
    return body(nil, 0)
  }
  let bytes = names.flatMap { Array($0.utf8) }
  return bytes.withUnsafeBufferPointer { bytes in
    var offset = 0
    let custom = names.map { name -> CustomCondition in
      let count = name.utf8.count
      defer { offset += count }
      return CustomCondition(name: bytes.baseAddress! + offset, name_len: UInt(count))
    }
    return custom.withUnsafeBufferPointer { body($0.baseAddress, UInt($0.count)) }
  }
}

/// The `count` names `get` returns into buffers.
func readCustomConditions(
  count: UInt, _ get: (UnsafeMutablePointer<CParcelABI.Buffer>, UInt) -> Void
) -> [String] {
  (0..<count).compactMap { index in hostString { get($0, index) } }
}

/// The outcome of resolving a dependency.
///
/// Parcel may add cases, so a `switch` over one needs an `@unknown default`.
@nonexhaustive
public enum ResolveResult: Hashable, Sendable {
  /// Not resolved: the next resolver gets a turn.
  case unresolved
  /// A file, built with Parcel's transformers.
  case file(ResolvedFile)
  /// Left out of the bundle, to be loaded at runtime.
  case external
  /// Silently excluded from the bundle.
  case excluded

  /// The file at the absolute `path`, optionally transformed with the named
  /// `pipeline`.
  public static func file(_ path: String, pipeline: String? = nil) -> Self {
    .file(ResolvedFile(path: path, pipeline: pipeline))
  }

  /// A virtual module at the absolute `path`, whose contents the plugin generates
  /// with ``Loader/load(_:options:)`` when it's transformed. The path only names
  /// it: Parcel takes its type from the extension and resolves relative imports
  /// in it from its directory, but never reads it, so the file need not exist.
  /// The contents are generated once however many dependencies resolve to the
  /// module, and what `load` reads invalidates only the module.
  public static func virtual(_ path: String, pipeline: String? = nil) -> Self {
    .file(ResolvedFile(path: path, pipeline: pipeline, isVirtual: true))
  }
}

/// The file a dependency resolved to.
///
/// A struct rather than the case's own associated values, so Parcel can add
/// details about the file without breaking plugins that match on the case.
public struct ResolvedFile: Hashable, Sendable {
  /// The file's absolute path.
  public var path: String
  /// The named pipeline to transform the file with, if any.
  public var pipeline: String?
  /// Whether the plugin's ``Loader`` generates the file's contents, rather than
  /// Parcel reading it: a virtual module.
  public var isVirtual: Bool

  public init(path: String, pipeline: String? = nil, isVirtual: Bool = false) {
    self.path = path
    self.pipeline = pipeline
    self.isVirtual = isVirtual
  }
}

/// Read-only access to a dependency.
///
/// Valid only for the duration of the plugin call it was passed to.
public struct Dependency: Sendable {
  let raw: UInt64
  let options: Options

  init(raw: UInt64, options: Options) {
    self.raw = raw
    self.options = options
  }

  @inline(__always)
  private func host<R>(_ body: () -> R) -> R {
    options.scope.shared("Dependency", body)
  }

  /// The module specifier as written, e.g. `"./foo.js"`.
  public var specifier: String {
    host { hostString { parcel_dep_get_specifier($0, raw) } ?? "" }
  }

  public var specifierType: SpecifierType {
    host { SpecifierType(rawValue: parcel_dep_get_specifier_type(raw)) }
  }

  public var priority: Priority {
    host { Priority(rawValue: parcel_dep_get_priority(raw)) }
  }

  public var bundleBehavior: BundleBehavior {
    host { BundleBehavior(rawValue: parcel_dep_get_bundle_behavior(raw)) }
  }

  public var flags: DependencyFlags {
    host { DependencyFlags(rawValue: parcel_dep_get_flags(raw)) }
  }

  /// The conditions for resolving package `exports` and `imports` fields.
  public var conditions: ExportsConditions {
    host { ExportsConditions(rawValue: parcel_dep_get_conditions(raw)) }
  }

  /// The names of the dependency's package `exports` conditions without a flag, e.g. a
  /// framework's. Empty when Parcel is too old to report them.
  public var customConditions: [String] {
    host {
      readCustomConditions(count: parcel_dep_get_custom_condition_count(raw)) {
        parcel_dep_get_custom_condition($0, raw, $1)
      }
    }
  }

  /// How the importing asset uses the resolved one.
  public var importType: ImportType {
    host { ImportType(rawValue: parcel_dep_get_import_type(raw)) }
  }

  /// The absolute path of the file containing the import.
  public var sourcePath: String {
    host { hostString { parcel_dep_get_source_path($0, raw, options.raw) } ?? "" }
  }

  /// The absolute path to resolve the specifier from.
  public var resolveFrom: String {
    host { hostString { parcel_dep_get_resolve_from($0, raw, options.raw) } ?? "" }
  }

  public var target: Target {
    host { Target(raw: parcel_dep_get_target(raw), options: options) }
  }
}

/// Read-only access to a build target.
///
/// Valid only for the duration of the plugin call it came from.
public struct Target: Sendable {
  let raw: UInt64
  let options: Options

  @inline(__always)
  private func host<R>(_ body: () -> R) -> R {
    options.scope.shared("Target", body)
  }

  public var environment: Environment {
    host { Environment(rawValue: parcel_target_get_environment(raw)) }
  }

  /// The package `exports` conditions the target's code is resolved with, besides its
  /// environment's, that have a flag.
  public var conditions: ExportsConditions {
    host { ExportsConditions(rawValue: parcel_target_get_conditions(raw)) }
  }

  /// The names of the target's package `exports` conditions without a flag, e.g. a framework's.
  public var customConditions: [String] {
    host {
      readCustomConditions(count: parcel_target_get_custom_condition_count(raw)) {
        parcel_target_get_custom_condition($0, raw, $1)
      }
    }
  }

  public var outputFormat: OutputFormat {
    host { OutputFormat(rawValue: parcel_target_get_output_format(raw)) }
  }

  public var sourceType: SourceType {
    host { SourceType(rawValue: parcel_target_get_source_type(raw)) }
  }

  public var environmentFlags: EnvironmentFlags {
    host { EnvironmentFlags(rawValue: parcel_target_get_env_flags(raw)) }
  }

  /// The public URL, e.g. `"/"` or `"https://cdn.example.com/"`.
  public var publicURL: String {
    host { hostString { parcel_target_get_public_url($0, raw) } ?? "" }
  }

  /// The absolute path of the dist directory.
  public var distDir: String {
    host { hostString { parcel_target_get_dist_dir($0, raw, options.raw) } ?? "" }
  }

  /// The minimum engine versions the target supports.
  public var engines: Engines {
    host {
      withSized(CParcelABI.Engines.self) { engines in
        parcel_target_get_engines(engines, raw)
        return Engines(engines.pointee)
      }
    }
  }
}

/// The minimum engine versions a ``Target`` supports. `nil` for an engine the
/// target does not specify.
public struct Engines: Hashable, Sendable {
  public var browsers: Browsers
  public var electron: Version?
  public var node: Version?
  public var parcel: Version?

  init(_ raw: CParcelABI.Engines) {
    browsers = Browsers(
      android: Version(raw: raw.android),
      chrome: Version(raw: raw.chrome),
      edge: Version(raw: raw.edge),
      firefox: Version(raw: raw.firefox),
      ie: Version(raw: raw.ie),
      iosSaf: Version(raw: raw.ios_saf),
      opera: Version(raw: raw.opera),
      safari: Version(raw: raw.safari),
      samsung: Version(raw: raw.samsung))
    electron = Version(raw: raw.electron)
    node = Version(raw: raw.node)
    parcel = Version(raw: raw.parcel)
  }
}

/// The minimum browser versions a ``Target`` supports, resolved from its
/// browserslist query. `nil` for a browser it does not support.
public struct Browsers: Hashable, Sendable {
  public var android: Version?
  public var chrome: Version?
  public var edge: Version?
  public var firefox: Version?
  public var ie: Version?
  public var iosSaf: Version?
  public var opera: Version?
  public var safari: Version?
  public var samsung: Version?
}

/// A `major.minor` engine version. Versions order by major, then minor.
public struct Version: Hashable, Comparable, Sendable, CustomStringConvertible {
  public var major: UInt8
  public var minor: UInt8

  public init(major: UInt8, minor: UInt8 = 0) {
    self.major = major
    self.minor = minor
  }

  /// Unpacks the ABI's `major << 8 | minor`, where zero means unset.
  init?(raw: UInt16) {
    guard raw != 0 else { return nil }
    self.init(major: UInt8(raw >> 8), minor: UInt8(raw & 0xff))
  }

  public static func < (lhs: Version, rhs: Version) -> Bool {
    (lhs.major, lhs.minor) < (rhs.major, rhs.minor)
  }

  public var description: String { "\(major).\(minor)" }
}
