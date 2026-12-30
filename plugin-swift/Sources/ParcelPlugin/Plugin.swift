#if canImport(FoundationEssentials)
  import FoundationEssentials
#else
  import Foundation
#endif

/// A native Parcel plugin.
///
/// Conform to one or more of ``Transformer``, ``Resolver``, ``EntryResolver``,
/// ``Namer``, ``Linker``, ``Optimizer``, and ``Reporter``, then export the type with
/// ``parcelPlugin(_:)`` once, at file scope:
///
/// ```swift
/// struct LineCounter: Transformer {
///   init(config: NoConfig, context: InitContext) {}
///
///   func transform(_ asset: Asset, options: Options) async throws {
///     let lines = try asset.content().split(separator: "\n").count
///     asset.setContent("export default \(lines);")
///     asset.type = "js"
///   }
/// }
///
/// #parcelPlugin(LineCounter.self)
/// ```
///
/// ## Concurrency
///
/// Parcel calls one instance from many threads at once, so plugins are
/// `Sendable`; keep shared mutable state in an actor or a `Mutex`.
///
/// Each call runs as a task on the thread Parcel called in on, which runs the
/// task's work until it finishes. Awaiting an actor, I/O, or a `@concurrent`
/// function works as usual: the work happens elsewhere, and the call resumes on
/// that thread. Structured child tasks run on that thread too, one at a time; to
/// run CPU-bound work in parallel, give it to a task group with
/// `executorPreference: globalConcurrentExecutor`.
///
/// Never wait on the main actor. Parcel's main thread does not run Swift's main
/// executor, so `@MainActor` code never runs, and the call hangs.
///
/// ## Errors
///
/// Throw a ``Diagnostic`` — or any `Error` — to fail a call. Unlike Rust and Go,
/// Swift cannot recover from a trap: a failed force unwrap, an out-of-bounds
/// index, or `fatalError` aborts Parcel itself, so prefer throwing.
public protocol Plugin: Sendable {
  /// The plugin's options from the `.parcelrc`, decoded from JSON. A plugin with
  /// no options decodes from `{}`.
  associatedtype Config: Decodable & Sendable = NoConfig

  /// Called once per `.parcelrc` entry naming this plugin, when Parcel loads it.
  ///
  /// Files read through `context.options`, such as with ``Options/read(_:)``,
  /// are tracked: when one changes, Parcel starts over and initializes the plugin
  /// again, so read configuration files that way rather than with Foundation.
  init(config: Config, context: InitContext) async throws
}

/// Where a plugin's ``Plugin/Config`` came from, and the build it is
/// initializing for. Valid only until ``Plugin/init(config:context:)`` returns.
public struct InitContext: Sendable {
  /// The absolute path of the `.parcelrc` file whose entry named the plugin.
  /// When the entry comes from a config that file `extends`, this is that
  /// config's path.
  public let configPath: String
  /// The build's options. Never keep them past initialization.
  public let options: Options

  init(configPath: String, options: Options) {
    self.configPath = configPath
    self.options = options
  }

  /// Resolves `path`, as written in the options, against the directory of the
  /// `.parcelrc` they came from. An absolute `path` replaces it. Either way,
  /// `.` and `..` are resolved lexically, without following symlinks.
  public func resolvePath(_ path: String) -> String {
    URL(filePath: path, relativeTo: URL(filePath: configPath))
      .standardizedFileURL
      .path(percentEncoded: false)
  }
}

/// The ``Plugin/Config`` of a plugin that takes no options.
public struct NoConfig: Decodable, Hashable, Sendable {
  public init() {}
}

/// Transforms assets: compiles them, and records their dependencies.
public protocol Transformer: Plugin {
  /// Called once for each asset matching the plugin's glob in the `.parcelrc`.
  func transform(_ asset: Asset, options: Options) async throws
}

/// Resolves dependency specifiers to files.
public protocol Resolver: Plugin {
  /// Called for each dependency that reaches this resolver. Return
  /// ``ResolveResult/unresolved`` to pass it to the next one.
  func resolve(
    _ dependency: Dependency, specifier: String, pipeline: String?, options: Options
  ) async throws -> ResolveResult

  /// Returns the module for `dependency`, which this resolver resolved as
  /// ``ResolveResult/generated``, generated from the complete bundle graph. Called
  /// after bundling and before packaging, in parallel. It's an error to return
  /// `nil`, as the default implementation does. Library targets cannot use
  /// ``ResolveResult/generated``.
  func generate(_ dependency: GenerateDependency, in bundleGraph: BundleGraph, options: Options)
    async throws -> GeneratedModule?
}

extension Resolver {
  public func generate(
    _ dependency: GenerateDependency, in bundleGraph: BundleGraph, options: Options
  ) async throws -> GeneratedModule? { nil }
}

/// Generates the contents of the virtual modules a resolver resolves to with
/// ``ResolveResult/virtual(_:pipeline:tags:)``.
public protocol Loader: Resolver {
  /// Called when a virtual module is transformed, before its transformers, once
  /// however many dependencies resolve to it: set its contents on `asset`. Files
  /// read through `options` invalidate only the module: a change to one loads and
  /// transforms it again, without resolving the dependencies on it again.
  func load(_ asset: Asset, options: Options) async throws
}

/// Resolves the entries a build was given, e.g. a framework resolving the project
/// directory to its server and browser entries.
public protocol EntryResolver: Plugin {
  /// Resolves the entry at the absolute `path`, a file or directory, to the entries
  /// to build, generating any the project doesn't have (see ``EntryOptions/code``).
  /// Return `nil` to leave it to the next entry resolver.
  ///
  /// Files read through `options` are tracked: a change to one resolves the entries
  /// again, as does creating one that was missing.
  func resolveEntry(_ path: String, options: Options) async throws -> [EntryOptions]?

  /// Generates files from the finished build, e.g. a deployment platform's
  /// configuration naming the server's modules and the browser's assets. Generates
  /// none by default.
  ///
  /// `entries` are all those ``resolveEntry(_:options:)`` returned, in order, for each
  /// path the build was given in turn. Called once per build, after every bundle is
  /// written, so bundle names are final. Parcel writes the files, skipping those whose
  /// contents didn't change, and deletes those a later build no longer generates. Files
  /// read through `options` are tracked: a change to one generates the files again.
  func generateOutputs(for entries: [BuiltEntry], in bundleGraph: BundleGraph, options: Options)
    async throws -> [OutputFile]
}

extension EntryResolver {
  public func generateOutputs(for entries: [BuiltEntry], in bundleGraph: BundleGraph, options: Options)
    async throws -> [OutputFile]
  {
    []
  }
}

/// Names output bundles.
public protocol Namer: Plugin {
  /// Returns the bundle's path relative to its target's dist directory, or `nil`
  /// to pass it to the next namer.
  func name(_ bundle: OutputBundle, in bundleGraph: BundleGraph, options: Options) async throws
    -> String?
}

/// Generates modules once the bundle graph is complete, before packaging: in place
/// of what an importer sees for a dependency, or to run before a bundle's entries.
///
/// Every method generates nothing by default; implement those you need. Parcel
/// calls them in parallel.
public protocol Linker: Plugin {
  /// Returns the module the importer of `dependency` sees in place of what it
  /// resolved to, or `nil` to leave the dependency to the next linker. The module
  /// replaces all of the symbols the dependency requests: see
  /// ``BundleGraph/symbols(ofDependency:of:)``.
  ///
  /// For application targets, called for each dependency that resolves to an
  /// asset, so return quickly for those the linker doesn't handle.
  func link(_ dependency: LinkDependency, in bundleGraph: BundleGraph, options: Options)
    async throws -> GeneratedModule?

  /// Returns a module that runs when the bundle at index `bundle` starts, before
  /// its entries, or `nil` for none. Called once for each application bundle.
  func linkEntry(_ bundle: BundleIndex, in bundleGraph: BundleGraph, options: Options)
    async throws -> GeneratedModule?
}

extension Linker {
  public func link(_ dependency: LinkDependency, in bundleGraph: BundleGraph, options: Options)
    async throws -> GeneratedModule?
  { nil }

  public func linkEntry(_ bundle: BundleIndex, in bundleGraph: BundleGraph, options: Options)
    async throws -> GeneratedModule?
  { nil }
}

/// The output of an ``Optimizer``.
public struct OptimizeResult: Sendable {
  public var contents: Content
  /// The source map for `contents`. `nil` removes the bundle's source map.
  public var sourceMap: [UInt8]?

  public init(contents: Content, sourceMap: [UInt8]?) {
    self.contents = contents
    self.sourceMap = sourceMap
  }
}

/// Optimizes packaged bundles, e.g. by minifying them.
public protocol Optimizer: Plugin {
  /// Called for each bundle matching the plugin's glob in the `.parcelrc`, with
  /// its packaged contents and its source map, if it has one.
  func optimize(
    _ bundle: OutputBundle, in bundleGraph: BundleGraph, contents: [UInt8], sourceMap: [UInt8]?,
    options: Options
  ) async throws -> OptimizeResult
}

/// Observes builds.
///
/// Every method does nothing by default; implement those for the events you
/// want. Parcel may add events in future, which reach no method here. Errors a
/// reporter throws are reported, but cannot fail the build.
public protocol Reporter: Plugin {
  /// A build is about to start, including each rebuild.
  func buildStart(options: Options) async throws

  /// A build finished and wrote its output.
  func buildSuccess(_ event: BuildSuccess, options: Options) async throws

  /// A build failed. The same diagnostics are returned to whoever asked for it.
  func buildFailure(_ event: BuildFailure, options: Options) async throws

  /// Parcel or another plugin logged something.
  func log(_ event: Log, options: Options) async throws
}

extension Reporter {
  public func buildStart(options: Options) async throws {}
  public func buildSuccess(_ event: BuildSuccess, options: Options) async throws {}
  public func buildFailure(_ event: BuildFailure, options: Options) async throws {}
  public func log(_ event: Log, options: Options) async throws {}
}

/// Content a plugin produces: text, or arbitrary bytes.
///
/// Parcel may add cases, so a `switch` over one needs an `@unknown default`.
@nonexhaustive
public enum Content: Hashable, Sendable {
  case string(String)
  case bytes([UInt8])
}
