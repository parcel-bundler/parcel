// A small framework: one plugin that is an entry resolver, a transformer, a
// resolver and a linker, working together.
//
// - As a transformer (configured for `*.server.js`), it tags each module as a
//   server module.
// - As a linker, it links two kinds of dependency. Each export of a server module
//   that the importer uses becomes a reference that knows the module's id, and
//   calls the original. A lazy import of a page resolves to its bundle's URL, and a
//   tag that preloads it.
// - As a resolver, it resolves `virtual:pages` as linked, and generates it as a
//   linker: the URLs of the bundles of every page, and the names of the server
//   modules, which only the complete bundle graph knows.
// - As an entry resolver, it resolves the project directory to the app's client
//   entry, and a server entry, which it generates when the project doesn't have its
//   own `server.js`. Once the build is finished, it generates a manifest naming the
//   client's bundle.
//
//   swift build -c release --product ServerFunctionLinker
//
// Then name the library in a .parcelrc for each kind of plugin it is used as:
//
//   {
//     "extends": "@parcel/config-default",
//     "entryResolvers": ["./libServerFunctionLinker.dylib", "..."],
//     "resolvers": ["./libServerFunctionLinker.dylib", "..."],
//     "transformers": {"*.server.js": ["./libServerFunctionLinker.dylib", "..."]},
//     "linkers": ["./libServerFunctionLinker.dylib", "..."]
//   }

import ParcelPlugin

struct ServerFunctionLinker: EntryResolver, Transformer, Resolver, Linker {
  /// The module listing every page's URL and every server module.
  static let pagesSpecifier = "virtual:pages"

  /// Marks a module whose exports are server functions.
  static let serverModule = Tag("server-module")

  init(config: NoConfig, context: InitContext) {}

  // ── Entry resolver ───────────────────────────────────────────────────────

  func resolveEntry(_ path: String, options: Options) async throws -> [EntryOptions]? {
    // Through Parcel, so the checks are tracked: creating `server.js` resolves the
    // entries again.
    guard options.fileSystem.kind(of: path).contains(.directory) else { return nil }

    let serverPath = "\(path)/server.js"
    let hasServer = options.fileSystem.kind(of: serverPath).contains(.file)
    return [
      EntryOptions("\(path)/src/app.js", target: TargetOptions(.browser, publicURL: "/static/")),
      EntryOptions(
        serverPath,
        target: TargetOptions(
          .node, outputFormat: .commonJS, engines: Engines(node: Version(major: 18))),
        code: hasServer ? nil : .string("module.exports = 'generated server';\n")),
    ]
  }

  func generateOutputs(for path: String, in bundleGraph: BundleGraph, options: Options)
    async throws -> [OutputFile]
  {
    // Written once bundles have their final names.
    guard
      let client = bundleGraph.bundles.first(where: {
        $0.target.environment == .browser && $0.type == "js"
      })
    else { return [] }
    guard let name = client.name else { throw Diagnostic("the client bundle has no name") }
    return [
      OutputFile(
        path: "\(client.target.distDir)/manifest.json",
        contents: .string(#"{"name": "app", "client": \#(stringLiteral(name))}"#))
    ]
  }

  // ── Transformer ──────────────────────────────────────────────────────────

  func transform(_ asset: Asset, options: Options) async throws {
    if asset.filePath.hasSuffix(".server.js") {
      asset.addTag(Self.serverModule)
    }
  }

  // ── Resolver ─────────────────────────────────────────────────────────────

  func resolve(
    _ dependency: Dependency, specifier: String, pipeline: String?, options: Options
  ) async throws -> ResolveResult {
    specifier == Self.pagesSpecifier ? .linked : .unresolved
  }

  // ── Linker ───────────────────────────────────────────────────────────────

  func generate(_ dependency: GenerateDependency, in bundleGraph: BundleGraph, options: Options)
    async throws -> LinkedModule?
  {
    let importer = bundleGraph.asset(at: dependency.importer)
    guard
      importer?.dependency(at: dependency.dependencyIndex)?.specifier == Self.pagesSpecifier
    else { return nil }

    // Sorted, so the module is the same in every build.
    let pages = (0..<bundleGraph.bundleCount).compactMap { index -> (path: String, bundle: Int)? in
      guard let entry = bundleGraph.bundle(at: index)?.mainEntryAsset,
        let path = bundleGraph.asset(at: entry)?.filePath, path.contains("/pages/")
      else { return nil }
      return (path, index)
    }.sorted { $0 < $1 }

    var code: LinkedCode = "exports.pages = ["
    for (index, page) in pages.enumerated() {
      if index > 0 { code += ", " }
      code += "\(bundleURL: page.bundle)"
    }
    code += "];\n"

    let serverModules = bundleGraph.assets(tagged: Self.serverModule).map { asset in
      let name = asset.filePath.split(separator: "/").last ?? ""
      return String(name.dropLast(".server.js".count))
    }.sorted()
    code +=
      "exports.serverModules = [\(serverModules.map(stringLiteral).joined(separator: ", "))];\n"
    return LinkedModule(code)
  }

  func link(_ dependency: LinkDependency, in bundleGraph: BundleGraph, options: Options)
    async throws -> LinkedModule?
  {
    guard let target = bundleGraph.asset(at: dependency.target) else { return nil }

    if target.hasTag(Self.serverModule) {
      var code = LinkedCode()
      for name in bundleGraph.usedExports(of: dependency.target) {
        let key = stringLiteral(name)
        code += "exports[\(key)] = {id: \(assetID: dependency.target), name: \(key), "
        code += "call: (...args) => \(require: dependency.target)[\(key)](...args)};\n"
      }
      return LinkedModule(code)
    }

    if let bundle = dependency.bundle, target.filePath.contains("/pages/") {
      let preload: LinkedCode = "<link rel=\"modulepreload\" href=\(bundleURL: bundle)>"
      return LinkedModule(
        """
        module.exports = Promise.resolve({
          __esModule: true,
          url: \(bundleURL: bundle),
          preload: \(quote: preload),
        });

        """)
    }

    return nil
  }
}

/// `string` as a JavaScript string literal, which is also valid JSON.
func stringLiteral(_ string: String) -> String {
  var literal = "\""
  for scalar in string.unicodeScalars {
    switch scalar {
    case "\"": literal += "\\\""
    case "\\": literal += "\\\\"
    case _ where scalar.value < 0x20:
      literal += "\\u00\(scalar.value < 0x10 ? "0" : "")\(String(scalar.value, radix: 16))"
    default: literal.unicodeScalars.append(scalar)
    }
  }
  return literal + "\""
}

#parcelPlugin(ServerFunctionLinker.self)
