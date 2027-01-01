import CParcelABI
import Testing

@testable import ParcelPlugin

/// The SDK's own copies of plugin.h's constants must match it.
@Suite struct ConstantsTests {
  @Test func enumerations() {
    #expect(SpecifierType.esm.rawValue == PARCEL_SPECIFIER_ESM.rawValue)
    #expect(SpecifierType.commonJS.rawValue == PARCEL_SPECIFIER_COMMONJS.rawValue)
    #expect(SpecifierType.url.rawValue == PARCEL_SPECIFIER_URL.rawValue)
    #expect(SpecifierType.custom.rawValue == PARCEL_SPECIFIER_CUSTOM.rawValue)

    #expect(Priority.sync.rawValue == PARCEL_PRIORITY_SYNC.rawValue)
    #expect(Priority.parallel.rawValue == PARCEL_PRIORITY_PARALLEL.rawValue)
    #expect(Priority.lazy.rawValue == PARCEL_PRIORITY_LAZY.rawValue)

    #expect(ImportType.javaScript.rawValue == PARCEL_IMPORT_TYPE_JAVASCRIPT.rawValue)
    #expect(ImportType.styleSheet.rawValue == PARCEL_IMPORT_TYPE_STYLESHEET.rawValue)
    #expect(ImportType.url.rawValue == PARCEL_IMPORT_TYPE_URL.rawValue)
    #expect(ImportType.text.rawValue == PARCEL_IMPORT_TYPE_TEXT.rawValue)
    #expect(ImportType.bytes.rawValue == PARCEL_IMPORT_TYPE_BYTES.rawValue)
    #expect(ImportType.none.rawValue == PARCEL_IMPORT_TYPE_NONE.rawValue)
    #expect(ImportType.assets.rawValue == PARCEL_IMPORT_TYPE_ASSETS.rawValue)

    #expect(BundleBehavior.none.rawValue == PARCEL_BUNDLE_BEHAVIOR_NONE.rawValue)
    #expect(BundleBehavior.inline.rawValue == PARCEL_BUNDLE_BEHAVIOR_INLINE.rawValue)
    #expect(BundleBehavior.isolated.rawValue == PARCEL_BUNDLE_BEHAVIOR_ISOLATED.rawValue)

    #expect(Environment.browser.rawValue == PARCEL_ENV_BROWSER.rawValue)
    #expect(Environment.webWorker.rawValue == PARCEL_ENV_WEB_WORKER.rawValue)
    #expect(Environment.serviceWorker.rawValue == PARCEL_ENV_SERVICE_WORKER.rawValue)
    #expect(Environment.worklet.rawValue == PARCEL_ENV_WORKLET.rawValue)
    #expect(Environment.node.rawValue == PARCEL_ENV_NODE.rawValue)
    #expect(Environment.electronMain.rawValue == PARCEL_ENV_ELECTRON_MAIN.rawValue)
    #expect(Environment.electronRenderer.rawValue == PARCEL_ENV_ELECTRON_RENDERER.rawValue)
    #expect(Environment.reactClient.rawValue == PARCEL_ENV_REACT_CLIENT.rawValue)
    #expect(Environment.reactServer.rawValue == PARCEL_ENV_REACT_SERVER.rawValue)
    #expect(Environment.bun.rawValue == PARCEL_ENV_BUN.rawValue)
    #expect(Environment.deno.rawValue == PARCEL_ENV_DENO.rawValue)
    #expect(Environment.workerd.rawValue == PARCEL_ENV_WORKERD.rawValue)

    #expect(OutputFormat.global.rawValue == PARCEL_OUTPUT_FORMAT_GLOBAL.rawValue)
    #expect(OutputFormat.commonJS.rawValue == PARCEL_OUTPUT_FORMAT_COMMONJS.rawValue)
    #expect(OutputFormat.esModule.rawValue == PARCEL_OUTPUT_FORMAT_ESMODULE.rawValue)

    #expect(SourceType.module.rawValue == PARCEL_SOURCE_TYPE_MODULE.rawValue)
    #expect(SourceType.script.rawValue == PARCEL_SOURCE_TYPE_SCRIPT.rawValue)

    #expect(LogLevel.none.rawValue == PARCEL_LOG_NONE.rawValue)
    #expect(LogLevel.error.rawValue == PARCEL_LOG_ERROR.rawValue)
    #expect(LogLevel.warn.rawValue == PARCEL_LOG_WARN.rawValue)
    #expect(LogLevel.info.rawValue == PARCEL_LOG_INFO.rawValue)
    #expect(LogLevel.verbose.rawValue == PARCEL_LOG_VERBOSE.rawValue)

    #expect(Severity.error.rawValue == PARCEL_SEVERITY_ERROR.rawValue)
    #expect(Severity.warning.rawValue == PARCEL_SEVERITY_WARNING.rawValue)
    #expect(Severity.sourceError.rawValue == PARCEL_SEVERITY_SOURCE_ERROR.rawValue)
    #expect(Severity.info.rawValue == PARCEL_SEVERITY_INFO.rawValue)
  }

  @Test func flags() {
    #expect(AssetFlags.isSource.rawValue == PARCEL_ASSET_IS_SOURCE.rawValue)
    #expect(AssetFlags.sideEffects.rawValue == PARCEL_ASSET_SIDE_EFFECTS.rawValue)
    #expect(AssetFlags.isBundleSplittable.rawValue == PARCEL_ASSET_IS_BUNDLE_SPLITTABLE.rawValue)
    #expect(AssetFlags.largeBlob.rawValue == PARCEL_ASSET_LARGE_BLOB.rawValue)
    #expect(AssetFlags.hasCJSExports.rawValue == PARCEL_ASSET_HAS_CJS_EXPORTS.rawValue)
    #expect(AssetFlags.staticExports.rawValue == PARCEL_ASSET_STATIC_EXPORTS.rawValue)
    #expect(AssetFlags.shouldWrap.rawValue == PARCEL_ASSET_SHOULD_WRAP.rawValue)
    #expect(AssetFlags.isConstantModule.rawValue == PARCEL_ASSET_IS_CONSTANT_MODULE.rawValue)
    #expect(
      AssetFlags.hasNodeReplacements.rawValue == PARCEL_ASSET_HAS_NODE_REPLACEMENTS.rawValue)
    #expect(AssetFlags.hasSymbols.rawValue == PARCEL_ASSET_HAS_SYMBOLS.rawValue)
    #expect(AssetFlags.isHTMLAttribute.rawValue == PARCEL_ASSET_IS_HTML_ATTR.rawValue)
    #expect(AssetFlags.isHTMLTag.rawValue == PARCEL_ASSET_IS_HTML_TAG.rawValue)
    #expect(AssetFlags.isESM.rawValue == PARCEL_ASSET_IS_ESM.rawValue)

    #expect(DependencyFlags.entry.rawValue == PARCEL_DEP_ENTRY.rawValue)
    #expect(DependencyFlags.optional.rawValue == PARCEL_DEP_OPTIONAL.rawValue)
    #expect(DependencyFlags.needsStableName.rawValue == PARCEL_DEP_NEEDS_STABLE_NAME.rawValue)
    #expect(DependencyFlags.isWebWorker.rawValue == PARCEL_DEP_IS_WEBWORKER.rawValue)
    #expect(DependencyFlags.sideEffects.rawValue == PARCEL_DEP_SIDE_EFFECTS.rawValue)
    #expect(DependencyFlags.macro.rawValue == PARCEL_DEP_MACRO.rawValue)

    #expect(ExportsConditions.import.rawValue == PARCEL_EXPORTS_CONDITION_IMPORT.rawValue)
    #expect(ExportsConditions.require.rawValue == PARCEL_EXPORTS_CONDITION_REQUIRE.rawValue)
    #expect(ExportsConditions.module.rawValue == PARCEL_EXPORTS_CONDITION_MODULE.rawValue)
    #expect(ExportsConditions.node.rawValue == PARCEL_EXPORTS_CONDITION_NODE.rawValue)
    #expect(ExportsConditions.browser.rawValue == PARCEL_EXPORTS_CONDITION_BROWSER.rawValue)
    #expect(ExportsConditions.worker.rawValue == PARCEL_EXPORTS_CONDITION_WORKER.rawValue)
    #expect(ExportsConditions.worklet.rawValue == PARCEL_EXPORTS_CONDITION_WORKLET.rawValue)
    #expect(ExportsConditions.electron.rawValue == PARCEL_EXPORTS_CONDITION_ELECTRON.rawValue)
    #expect(
      ExportsConditions.development.rawValue == PARCEL_EXPORTS_CONDITION_DEVELOPMENT.rawValue)
    #expect(ExportsConditions.production.rawValue == PARCEL_EXPORTS_CONDITION_PRODUCTION.rawValue)
    #expect(ExportsConditions.types.rawValue == PARCEL_EXPORTS_CONDITION_TYPES.rawValue)
    #expect(ExportsConditions.default.rawValue == PARCEL_EXPORTS_CONDITION_DEFAULT.rawValue)
    #expect(ExportsConditions.style.rawValue == PARCEL_EXPORTS_CONDITION_STYLE.rawValue)
    #expect(ExportsConditions.sass.rawValue == PARCEL_EXPORTS_CONDITION_SASS.rawValue)
    #expect(ExportsConditions.less.rawValue == PARCEL_EXPORTS_CONDITION_LESS.rawValue)
    #expect(ExportsConditions.stylus.rawValue == PARCEL_EXPORTS_CONDITION_STYLUS.rawValue)
    #expect(
      ExportsConditions.reactServer.rawValue == PARCEL_EXPORTS_CONDITION_REACT_SERVER.rawValue)
    #expect(ExportsConditions.source.rawValue == PARCEL_EXPORTS_CONDITION_SOURCE.rawValue)

    #expect(EnvironmentFlags.isLibrary.rawValue == PARCEL_ENV_FLAG_IS_LIBRARY.rawValue)
    #expect(EnvironmentFlags.shouldOptimize.rawValue == PARCEL_ENV_FLAG_SHOULD_OPTIMIZE.rawValue)
    #expect(
      EnvironmentFlags.shouldScopeHoist.rawValue == PARCEL_ENV_FLAG_SHOULD_SCOPE_HOIST.rawValue)
    #expect(
      EnvironmentFlags.moduleTypeExtension.rawValue
        == PARCEL_ENV_FLAG_MODULE_TYPE_EXTENSION.rawValue)
    #expect(EnvironmentFlags.isIsomorphic.rawValue == PARCEL_ENV_FLAG_IS_ISOMORPHIC.rawValue)

    #expect(BundleFlags.needsStableName.rawValue == PARCEL_BUNDLE_FLAG_NEEDS_STABLE_NAME.rawValue)
    #expect(BundleFlags.isSplittable.rawValue == PARCEL_BUNDLE_FLAG_IS_SPLITTABLE.rawValue)
    #expect(BundleFlags.isPlaceholder.rawValue == PARCEL_BUNDLE_FLAG_IS_PLACEHOLDER.rawValue)
    #expect(BundleFlags.entry.rawValue == PARCEL_BUNDLE_FLAG_ENTRY.rawValue)

    #expect(FileKind.file.rawValue == PARCEL_FILE_KIND_FILE.rawValue)
    #expect(FileKind.directory.rawValue == PARCEL_FILE_KIND_DIR.rawValue)
    #expect(FileKind.symlink.rawValue == PARCEL_FILE_KIND_SYMLINK.rawValue)

    #expect(
      TargetOptionFlags.outputFormat.rawValue == PARCEL_TARGET_HAS_OUTPUT_FORMAT.rawValue)
    #expect(TargetOptionFlags.sourceType.rawValue == PARCEL_TARGET_HAS_SOURCE_TYPE.rawValue)
    #expect(
      TargetOptionFlags.shouldOptimize.rawValue == PARCEL_TARGET_HAS_SHOULD_OPTIMIZE.rawValue)
    #expect(
      TargetOptionFlags.includeNodeModules.rawValue
        == PARCEL_TARGET_HAS_INCLUDE_NODE_MODULES.rawValue)
    #expect(TargetOptionFlags.defines.rawValue == PARCEL_TARGET_HAS_DEFINES.rawValue)
    #expect(TargetOptionFlags.conditions.rawValue == PARCEL_TARGET_HAS_CONDITIONS.rawValue)
  }

  /// Raw values the SDK writes or switches on without a Swift type.
  @Test func statuses() {
    #expect(PARCEL_INIT_OK.rawValue == 0)
    #expect(PARCEL_INIT_ERROR.rawValue == 1)
    #expect(PARCEL_INIT_INCOMPATIBLE.rawValue == 2)
    #expect(PARCEL_IO_OK.rawValue == 0)
    #expect(PARCEL_IO_NOT_FOUND.rawValue == 1)
    #expect(PARCEL_RESOLUTION_NONE.rawValue == 0)
    #expect(PARCEL_RESOLUTION_FILE_PATH.rawValue == 1)
    #expect(PARCEL_RESOLUTION_EXTERNAL.rawValue == 2)
    #expect(PARCEL_RESOLUTION_EXCLUDED.rawValue == 3)
    #expect(PARCEL_RESOLUTION_GENERATED.rawValue == 4)
    #expect(PARCEL_EVENT_BUILD_START.rawValue == 0)
    #expect(PARCEL_EVENT_BUILD_SUCCESS.rawValue == 1)
    #expect(PARCEL_EVENT_BUILD_FAILURE.rawValue == 2)
    #expect(PARCEL_EVENT_LOG.rawValue == 3)
    #expect(PARCEL_BUNDLE_GRAPH_RESOLUTION_NONE.rawValue == 1)
    #expect(PARCEL_BUNDLE_GRAPH_RESOLUTION_ASSET.rawValue == 5)
    #expect(PARCEL_BUNDLE_GRAPH_RESOLUTION_INTERNALIZED.rawValue == 7)
    #expect(PARCEL_BUNDLE_GRAPH_RESOLUTION_GENERATED.rawValue == 8)
  }

  @Test func codePartParts() {
    #expect(Int32(GeneratedCode.Part.text.rawValue) == PARCEL_CODE_TEXT)
    #expect(Int32(GeneratedCode.Part.require.rawValue) == PARCEL_CODE_REQUIRE)
    #expect(Int32(GeneratedCode.Part.assetID.rawValue) == PARCEL_CODE_ASSET_ID)
    #expect(Int32(GeneratedCode.Part.bundleName.rawValue) == PARCEL_CODE_BUNDLE_NAME)
    #expect(Int32(GeneratedCode.Part.bundleURL.rawValue) == PARCEL_CODE_BUNDLE_URL)
    #expect(Int32(GeneratedCode.Part.importMap.rawValue) == PARCEL_CODE_IMPORT_MAP)
    #expect(Int32(GeneratedCode.Part.quoteStart.rawValue) == PARCEL_CODE_QUOTE_START)
    #expect(Int32(GeneratedCode.Part.quoteEnd.rawValue) == PARCEL_CODE_QUOTE_END)
    #expect(Int32(GeneratedCode.Part.importSymbol.rawValue) == PARCEL_CODE_IMPORT_SYMBOL)
  }
}

@Suite struct ContentTypeIDTests {
  @Test func sha256() {
    let digest = SHA256.hash(Array("abc".utf8))
    #expect(
      digest.map {
        String($0, radix: 16).count == 1 ? "0\(String($0, radix: 16))" : String($0, radix: 16)
      }.joined()
        == "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
    // Crosses a block boundary.
    let long = SHA256.hash(Array(String(repeating: "a", count: 1000).utf8))
    #expect(long.prefix(4) == [0x41, 0xed, 0xec, 0xe4])
  }

  /// Every SDK derives ids the same way. This is the id the Rust SDK gives a
  /// type named TestContent in its own package (see the golden value in
  /// crates/parcel-plugin/src/lib.rs), so the derivations cannot drift apart.
  /// If it changes, every plugin's cache and bundle ids change with it.
  @Test func derivationMatchesTheOtherSDKs() {
    let id = ContentTypeID("TestContent", fileID: "parcel-plugin/lib.swift")
    #expect(ContentTypeID(bytes: id.bytes) == id)
    #expect(
      id.bytes == [
        0xd8, 0x71, 0x00, 0x6b, 0x60, 0x16, 0x0e, 0x55, 0xaf, 0xdc, 0xbb, 0x06, 0x0b, 0x0d, 0xb0,
        0xd2,
      ])
  }

  /// The same name in two plugins is two content types.
  @Test func namesAreNamespacedByTheCallersModule() {
    #expect(
      ContentTypeID("AST", fileID: "PluginA/AST.swift")
        != ContentTypeID("AST", fileID: "PluginB/AST.swift"))
    #expect(
      ContentTypeID("AST", fileID: "PluginA/AST.swift")
        == ContentTypeID("AST", fileID: "PluginA/Other.swift"))
    #expect(ContentTypeID("AST") == ContentTypeID(namespace: "ParcelPluginTests", name: "AST"))
  }
}

@Suite struct TagTests {
  /// Every SDK, and Parcel for JS plugins, derives ids the same way: the first 16
  /// bytes of the SHA-256 of "parcel.tag.v1", the owner and the name, separated by
  /// NUL bytes. Computed with `printf 'parcel.tag.v1\\0parcel-plugin\\0routes' | shasum -a 256`.
  @Test func derivationMatchesTheOtherSDKs() {
    #expect(Tag("routes", owner: "parcel-plugin").id == [
        0x5d, 0x94, 0x2c, 0xd5, 0x71, 0xcb, 0xdb, 0x2c, 0x31, 0x5d, 0x7a, 0x3d, 0x96, 0xe1, 0xa6,
        0xd9,
      ])
  }

  @Test func namesAreNamespacedByTheOwner() {
    #expect(Tag("bc", owner: "a") != Tag("c", owner: "ab"))
    #expect(Tag("route") == Tag("route", owner: "ParcelPluginTests"))
    #expect(Tag("route", fileID: "PluginA/A.swift") == Tag("route", fileID: "PluginA/B.swift"))
    #expect(Tag("route", fileID: "PluginA/A.swift") != Tag("route", fileID: "PluginB/A.swift"))
  }
}

@Suite struct GeneratedCodeTests {
  private func text(_ text: String) -> [UInt8] {
    [0, UInt8(text.utf8.count), 0, 0, 0] + Array(text.utf8)
  }

  @Test func encodesTextAsOnePart() {
    var code = GeneratedCode()
    #expect(code.encoded == [])
    code.write("let é = ")
    code += "\(1 + 1)"
    code.append(";")
    print("exports.a = 1;", to: &code)
    #expect(code.encoded == text("let é = 2;exports.a = 1;\n"))
    let string = "a"
    #expect(GeneratedCode(string).encoded == text("a"))
  }

  @Test func encodesReferences() {
    let code: GeneratedCode =
      "a\(require: 1)b\(assetID: 0x0102_0304)\(bundleName: 2)\(bundleURL: 3)c"
    let expected: [[UInt8]] = [
      text("a"), [1, 1, 0, 0, 0], text("b"), [2, 4, 3, 2, 1], [3, 2, 0, 0, 0, 0, 0, 0, 0],
      [4, 3, 0, 0, 0, 0, 0, 0, 0], text("c"),
    ]
    #expect(code.encoded == Array(expected.joined()))
  }

  @Test func encodesImportMaps() {
    let code: GeneratedCode = "\(importMap: [1, 2])"
    #expect(
      code.encoded == [5, 2, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0])
    let empty: GeneratedCode = "\(importMap: [])"
    #expect(empty.encoded == [5, 0, 0, 0, 0])
  }

  @Test func encodesNestedQuotes() {
    let inner: GeneratedCode = "x\(assetID: 1)"
    let outer: GeneratedCode = "<\(quote: inner)>"
    let code: GeneratedCode = "f(\(quote: outer));"
    let id: [UInt8] = [2, 1, 0, 0, 0]
    let expected: [[UInt8]] = [
      text("f("), [6], text("<"), [6], text("x"), id, [7], text(">"), [7], text(");"),
    ]
    #expect(code.encoded == Array(expected.joined()))
  }

  @Test func insertsOtherCode() {
    let reference: GeneratedCode = "\(require: 1).b"
    let code = "a" + reference + " + \(reference)"
    let expected: [[UInt8]] = [
      text("a"), [1, 1, 0, 0, 0], text(".b"), text(" + "), [1, 1, 0, 0, 0], text(".b"),
    ]
    #expect(code.encoded == Array(expected.joined()))
  }

  /// Parcel reports a bundle that isn't in the graph; the SDK must not trap on one.
  @Test func negativeBundlesReachParcel() {
    let code: GeneratedCode = "\(bundleURL: -1)"
    #expect(code.encoded == [4] + Array(repeating: 0xff, count: 8))
  }
}

@Suite struct DiagnosticTests {
  struct Config: Decodable {
    var prefix: String
    var nested: Nested
    struct Nested: Decodable { var count: Int }
  }

  @Test func decodingErrorsNameThePath() {
    #expect(throws: (any Error).self) {
      do {
        _ = try JSONDecoder().decode(
          Config.self, from: Data(#"{"prefix":"","nested":{"count":"x"}}"#.utf8))
      } catch {
        #expect(
          ParcelPlugin.Diagnostic(error).message.hasPrefix("Invalid plugin config at nested.count:")
        )
        throw error
      }
    }
  }

  @Test func otherErrorsUseTheirDescription() {
    struct Plain: Error, CustomStringConvertible { var description: String { "plain" } }
    struct Localized: LocalizedError { var errorDescription: String? { "localized" } }
    #expect(ParcelPlugin.Diagnostic(Plain()).message == "plain")
    #expect(ParcelPlugin.Diagnostic(Localized()).message == "localized")
    #expect(
      ParcelPlugin.Diagnostic(FileSystemError.notFound(path: "/x")).message
        == "/x: no such file or directory")
    let diagnostic = ParcelPlugin.Diagnostic.warning("careful", hints: ["hint"])
    #expect(ParcelPlugin.Diagnostic(diagnostic) == diagnostic)
  }
}

#if canImport(FoundationEssentials)
  import FoundationEssentials
#else
  import Foundation
#endif

/// Paths in a plugin's options resolve against the .parcelrc they came from.
@Suite struct InitContextTests {
  @Test func resolvePath() {
    let scope = CallScope("test")
    defer { scope.close() }
    let context = InitContext(
      configPath: "/project/config/.parcelrc", options: Options(raw: 0, scope: scope))
    #expect(context.resolvePath("./banner.txt") == "/project/config/banner.txt")
    #expect(context.resolvePath("banner.txt") == "/project/config/banner.txt")
    #expect(context.resolvePath("../src/./a b.txt") == "/project/src/a b.txt")
    #expect(context.resolvePath("/elsewhere/../banner.txt") == "/banner.txt")
  }
}

@Suite struct ResolveResultTests {
  @Test func virtualModulesAreFilesTheLoaderGenerates() {
    #expect(
      ResolveResult.virtual("/a.js", pipeline: "url")
        == .file(ResolvedFile(path: "/a.js", pipeline: "url", isVirtual: true)))
    #expect(ResolveResult.file("/a.js") == .file(ResolvedFile(path: "/a.js", isVirtual: false)))
    let tag = Tag("generated")
    #expect(
      ResolveResult.file("/a.js", code: .string("1;"), tags: [tag])
        == .file(ResolvedFile(path: "/a.js", code: .string("1;"), tags: [tag])))
    #expect(
      ResolveResult.virtual("/a.js", tags: [tag])
        == .file(ResolvedFile(path: "/a.js", isVirtual: true, tags: [tag])))
  }
}
