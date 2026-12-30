# Parcel plugin SDK for Swift

Write native Parcel transformers, resolvers, entry resolvers, namers, linkers,
optimizers, and reporters in Swift. Plugins are dynamic libraries that Parcel loads through its C plugin ABI,
just like plugins built with the Rust (`crates/parcel-plugin`) and Go
(`plugin-go`) SDKs.

Requires Swift 6.2.3 or later, for `@nonexhaustive` enums (SE-0487), and macOS 15
or later at runtime. Parcel may add cases to the SDK's enums, such as
`ResolveResult` and `DependencyResolution`, so a `switch` over one needs an
`@unknown default`.

## A plugin

```swift
// Package.swift
let package = Package(
  name: "TxtTransformer",
  platforms: [.macOS(.v15)],
  products: [.library(name: "TxtTransformer", type: .dynamic, targets: ["TxtTransformer"])],
  dependencies: [.package(url: "https://github.com/parcel-bundler/parcel", branch: "v3")],
  targets: [
    .target(
      name: "TxtTransformer",
      dependencies: [.product(name: "ParcelPlugin", package: "parcel")])
  ]
)
```

```swift
// Sources/TxtTransformer/TxtTransformer.swift
import ParcelPlugin

struct TxtTransformer: Transformer {
  struct Config: Decodable {
    var prefix: String?
  }

  let prefix: String

  init(config: Config, context: InitContext) {
    prefix = config.prefix ?? ""
  }

  func transform(_ asset: Asset, options: Options) async throws {
    // javaScriptString escapes a string literal; see Examples/Sources/TxtTransformer.
    asset.setContent("export default \(javaScriptString(prefix + (try asset.content())));")
    asset.type = "js"
  }
}

#parcelPlugin(TxtTransformer.self)
```

Then build it with `swift build -c release`, and add `.build/release/libTxtTransformer.dylib` to a
`.parcelrc`:

```json
{
  "extends": "@parcel/config-default",
  "transformers": { "*.txt": ["./libTxtTransformer.dylib"] }
}
```

A plugin conforms to one or more of `Transformer`, `Resolver`, `EntryResolver`,
`Namer`, `Linker`, `Optimizer`, and `Reporter`. A resolver that returns `.virtual`
results also conforms to `Loader`, whose `load` generates each virtual module's
contents when it's transformed. Its `Config` is decoded from the plugin's options in
the `.parcelrc` with `JSONDecoder`. A plugin without options declares
`init(config: NoConfig, context: InitContext)`. `#parcelPlugin` exports the type, and must appear
exactly once in a library.

The [examples](Examples/Sources) cover every kind of plugin, as well as custom
asset content and async code. Parcel's integration tests build them all; see
`crates/parcel-plugin/tests/swift_plugins.rs`.

## Frameworks

Several kinds of plugin work together to build a framework. The
[ServerFunctionLinker example](Examples/Sources/ServerFunctionLinker) uses all of
them in one plugin.

### Entry resolvers

An `EntryResolver` resolves an entry the build was given, such as the project
directory, to the entries to build. Each has a target of its own, and `code` when the
plugin generates it. What a `TargetOptions` leaves out is filled in as for any entry.
Name it under `entryResolvers` in the `.parcelrc`.

```swift
struct Framework: EntryResolver {
  init(config: NoConfig, context: InitContext) {}

  func resolveEntry(_ path: String, options: Options) async throws -> [EntryOptions]? {
    // `nil` leaves the entry to the next resolver.
    guard options.fileSystem.kind(of: path).contains(.directory) else { return nil }
    let server = "\(path)/server.js"
    return [
      EntryOptions("\(path)/src/app.js", target: TargetOptions(.browser, publicURL: "/static/")),
      EntryOptions(
        server,
        target: TargetOptions(.node, outputFormat: .commonJS),
        code: options.fileSystem.exists(server) ? nil : .string(defaultServer)),
    ]
  }

  // Optional. Runs after every bundle is written, so bundle names are final.
  // Each entry has its bundle, in the order `resolveEntry` returned them.
  func generateOutputs(for entries: [BuiltEntry], in bundleGraph: BundleGraph, options: Options)
    async throws -> [OutputFile]
  {
    entries.compactMap { bundleGraph.bundle(at: $0.bundle) }.map { bundle in
      OutputFile(
        path: "\(bundle.target.distDir)/\(bundle.name ?? "").txt", contents: .string("Built"))
    }
  }
}
```

`TargetOptions.environments` configures the targets of other environments the entry's
code switches to, such as the browser target of a server entry's client components.

### Linkers

A `Linker` generates modules once the bundle graph is complete. All of its methods are
optional, and return `nil` to leave a dependency to the next linker. Name it under
`linkers` in the `.parcelrc`.

- `link(_:in:options:)` replaces what an importer sees for a dependency.
- `linkEntry(_:in:options:)` returns a module that runs when a bundle starts.

A `Resolver` can generate modules from the bundle graph too, such as a list of every
route: resolve the dependency as `.generated`, and implement `generate(_:in:options:)`.

The code is `GeneratedCode`, a string literal that can refer to assets and bundles, whose
final ids and names Parcel fills in later:

```swift
func link(_ dependency: LinkDependency, in bundleGraph: BundleGraph, options: Options)
  async throws -> GeneratedModule?
{
  var isLinked = false
  var exports: [String: GeneratedCode] = [:]
  for symbol in bundleGraph.symbols(
    ofDependency: dependency.dependencyIndex, of: dependency.importer)
  {
    guard let asset = symbol.asset else { continue }
    exports[symbol.name] = "\(importSymbol: symbol.exportName, from: asset)"
    if bundleGraph.asset(at: asset)?.hasTag(Self.serverModule) == true {
      isLinked = true
      exports[symbol.name] = "{id: \(assetID: asset)}"
    }
  }
  return isLinked ? GeneratedModule(exports: exports) : nil
}
```

`symbols(ofDependency:of:)` has the symbols an import uses, and the assets they come from,
which may be ones the imported file re-exports. The module replaces all of them, so pass
through those the linker doesn't handle with `\(importSymbol:from:)`.

`\(require:)` evaluates a module where it's written instead, for loading it later. There are
also `\(bundleName:)`, `\(bundleURL:)`, `\(importMap:)`, and `\(quote:)`,
which makes a string literal of other `GeneratedCode`. Anything without a label is
inserted as code, unescaped, so make a value a JavaScript string literal first.

### Tags

A `Tag` marks an asset for a plugin to find later. A transformer adds one with
`asset.addTag(_:)`, or a resolver with the `tags` of its result, and a linker finds the
assets with `bundleGraph.assets(tagged:)`, or checks one with `hasTag(_:)`.

`Tag("server-module")` is namespaced by your module, so other plugins can use the same
name. `Tag("route", owner: "some-router-plugin")` is another plugin's: `owner` is a JS
plugin's package name, a Rust plugin's crate name, or a Swift plugin's module name.

## Concurrency

Every plugin method is `async`, but Parcel calls plugins synchronously, from many
threads at once. The SDK runs each call as a task whose work runs on the thread
Parcel called in on, and that thread works through the task's jobs until the
task finishes. As a result:

- **Plugins are `Sendable`.** One instance serves every thread. Keep shared
  mutable state in an actor, or behind a `Mutex`.
- **`await` works as usual.** When you await an actor, I/O, or a `@concurrent`
  function, that work runs elsewhere, and the call then resumes on Parcel's
  thread.
- **Child tasks run on Parcel's thread too, one at a time.** Parcel already runs
  one call per core, so that's usually what you want. To run CPU-bound work in
  parallel, add it to a task group with
  `addTask(executorPreference: globalConcurrentExecutor)`.
- **Never wait on the main actor.** Parcel's main thread doesn't run Swift's main
  executor, so `@MainActor` code never runs, and the call hangs forever. Don't
  set `defaultIsolation(MainActor.self)` on a plugin target.

## Handles

`Asset`, `Options`, `Dependency`, `BundleGraph`, `OutputBundle`, and the other
handles are valid only for the duration of the call they were passed to. Using
one after the call returns traps, with a message naming the handle.

Binary content can come from any byte container: `asset.setContent(data)`
takes `[UInt8]`, `Data`, or any other `DataProtocol`, and passes contiguous
storage to Parcel without copying it.

`Asset` is not `Sendable`, so the compiler keeps it inside the transform call's
own task. The SDK also checks at runtime that it is only used on that call's
thread. The read-only handles are `Sendable`, so they can be read from several
tasks at once.

## Errors

Throw a `Diagnostic` to fail a call with code frames and hints. Any other
`Error` is reported with its description. To warn without failing, use
`options.log(.warning("..."))`.

Swift can't recover from a trap the way Rust and Go recover from a panic. A failed
force unwrap, an out-of-bounds index, or `fatalError` aborts Parcel itself, so
throw instead.

## Custom content

`asset.setCustomContent(_:)` stores a Swift value of your own (an `AssetContent`)
on an asset in place of its content. Parcel calls the value's `read()` and
`package(_:in:options:)` later, from any thread, so it must be `Sendable`. See
the [CustomContentTransformer example](Examples/Sources/CustomContentTransformer).

Each content type declares a `contentTypeID`, e.g.
`static let contentTypeID = ContentTypeID("UppercaseContent")`. Parcel groups
assets by it to package them and hashes it into bundle ids, so keep it the same
across builds. It is namespaced by your module, so other plugins can use the
same name.

## Publishing

A native plugin is published as a metadata package, plus one package per
platform holding the library. The reusable
[`native-plugin` workflow](../.github/workflows/native-plugin.yml) builds and
publishes Swift plugins in the same way as Rust and Go ones, for macOS (arm64 and
x86_64) and Linux glibc (x64 and arm64). See
[its README](../.github/scripts/native-plugin/README.md#swift) for details.
While developing, point `parcel.devLibrary` at the build output instead, e.g.
`./.build/debug/libMyPlugin`.

Set `engines.parcel` in your package.json to the Parcel versions your plugin was
built for: at least the version whose source the SDK came from. The SDK carries
that Parcel's `plugin.h`, and a plugin built against it needs a Parcel that
implements every host function it calls.

## Development

Work on the SDK through `plugin-swift/Package.swift`, which the examples depend
on by path. The root `Package.swift` must declare the same targets: keep the two
in sync.

`Sources/CParcelABI/include/plugin.h` is a copy of
`crates/parcel-plugin-abi/plugin.h`, which that crate's build script keeps up to
date. `swift test` runs the SDK's unit tests. The SDK keeps its own copies of the
header's constants, and the unit tests check them against the header.
