import SwiftCompilerPlugin
import SwiftDiagnostics
import SwiftSyntax
import SwiftSyntaxMacros

/// Expands `#parcelPlugin(MyPlugin.self)` to the C entry points Parcel loads,
/// each forwarding to `PluginExports<MyPlugin>`.
///
/// The expansion is deliberately trivial, so a plugin that would rather not
/// depend on swift-syntax can write it out by hand.
public struct ParcelPluginMacro: DeclarationMacro {
  public static func expansion(
    of node: some FreestandingMacroExpansionSyntax,
    in context: some MacroExpansionContext
  ) throws -> [DeclSyntax] {
    guard let argument = node.arguments.first?.expression,
      let member = argument.as(MemberAccessExprSyntax.self),
      member.declName.baseName.text == "self",
      let base = member.base
    else {
      context.diagnose(
        Diagnostic(node: Syntax(node), message: Message.expectedMetatype))
      return []
    }

    let exports = "ParcelPlugin.PluginExports<\(base.trimmedDescription)>"
    return [
      """
      @_cdecl("parcel_plugin_init2")
      public func __parcel_plugin_init2(
        _ args: UnsafeRawPointer?,
        _ state: UnsafeMutablePointer<UnsafeMutableRawPointer?>?,
        _ diagnostic: UnsafeMutableRawPointer?
      ) -> UInt8 {
        \(raw: exports).initialize(args, state, diagnostic)
      }
      """,
      """
      @_cdecl("parcel_plugin_deinit")
      public func __parcel_plugin_deinit(_ state: UnsafeMutableRawPointer?) {
        \(raw: exports).deinitialize(state)
      }
      """,
      """
      @_cdecl("parcel_plugin_transform")
      public func __parcel_plugin_transform(
        _ asset: UInt64,
        _ options: UInt64,
        _ state: UnsafeMutableRawPointer?,
        _ diagnostic: UnsafeMutableRawPointer?
      ) {
        \(raw: exports).transform(asset, options, state, diagnostic)
      }
      """,
      """
      @_cdecl("parcel_plugin_resolve")
      public func __parcel_plugin_resolve(
        _ dependency: UInt64,
        _ specifier: UnsafePointer<UInt8>?,
        _ specifierLength: Int,
        _ pipeline: UnsafePointer<UInt8>?,
        _ pipelineLength: Int,
        _ options: UInt64,
        _ result: UnsafeMutableRawPointer?,
        _ state: UnsafeMutableRawPointer?,
        _ diagnostic: UnsafeMutableRawPointer?
      ) {
        \(raw: exports).resolve(
          dependency, specifier, specifierLength, pipeline, pipelineLength, options, result, state,
          diagnostic)
      }
      """,
      """
      @_cdecl("parcel_plugin_load")
      public func __parcel_plugin_load(
        _ args: UnsafeRawPointer?,
        _ state: UnsafeMutableRawPointer?,
        _ diagnostic: UnsafeMutableRawPointer?
      ) {
        \(raw: exports).load(args, state, diagnostic)
      }
      """,
      """
      @_cdecl("parcel_plugin_resolve_entry")
      public func __parcel_plugin_resolve_entry(
        _ path: UnsafePointer<UInt8>?,
        _ pathLength: Int,
        _ options: UInt64,
        _ entries: UInt64,
        _ state: UnsafeMutableRawPointer?,
        _ diagnostic: UnsafeMutableRawPointer?
      ) -> Bool {
        \(raw: exports).resolveEntry(path, pathLength, options, entries, state, diagnostic)
      }
      """,
      """
      @_cdecl("parcel_plugin_generate_outputs")
      public func __parcel_plugin_generate_outputs(
        _ entries: UnsafeRawPointer?,
        _ entryCount: Int,
        _ bundleGraph: UInt64,
        _ options: UInt64,
        _ outputs: UInt64,
        _ state: UnsafeMutableRawPointer?,
        _ diagnostic: UnsafeMutableRawPointer?
      ) {
        \(raw: exports).generateOutputs(
          entries, entryCount, bundleGraph, options, outputs, state, diagnostic)
      }
      """,
      """
      @_cdecl("parcel_plugin_name")
      public func __parcel_plugin_name(
        _ bundleGraph: UInt64,
        _ bundle: UInt64,
        _ options: UInt64,
        _ result: UnsafeMutableRawPointer?,
        _ state: UnsafeMutableRawPointer?,
        _ diagnostic: UnsafeMutableRawPointer?
      ) {
        \(raw: exports).name(bundleGraph, bundle, options, result, state, diagnostic)
      }
      """,
      """
      @_cdecl("parcel_plugin_link")
      public func __parcel_plugin_link(
        _ bundleGraph: UInt64,
        _ dependency: UnsafeRawPointer?,
        _ options: UInt64,
        _ result: UnsafeMutableRawPointer?,
        _ state: UnsafeMutableRawPointer?,
        _ diagnostic: UnsafeMutableRawPointer?
      ) {
        \(raw: exports).link(bundleGraph, dependency, options, result, state, diagnostic)
      }
      """,
      """
      @_cdecl("parcel_plugin_generate")
      public func __parcel_plugin_generate(
        _ bundleGraph: UInt64,
        _ dependency: UnsafeRawPointer?,
        _ options: UInt64,
        _ result: UnsafeMutableRawPointer?,
        _ state: UnsafeMutableRawPointer?,
        _ diagnostic: UnsafeMutableRawPointer?
      ) {
        \(raw: exports).generate(bundleGraph, dependency, options, result, state, diagnostic)
      }
      """,
      """
      @_cdecl("parcel_plugin_link_entry")
      public func __parcel_plugin_link_entry(
        _ bundleGraph: UInt64,
        _ bundle: Int,
        _ options: UInt64,
        _ result: UnsafeMutableRawPointer?,
        _ state: UnsafeMutableRawPointer?,
        _ diagnostic: UnsafeMutableRawPointer?
      ) {
        \(raw: exports).linkEntry(bundleGraph, bundle, options, result, state, diagnostic)
      }
      """,
      """
      @_cdecl("parcel_plugin_optimize")
      public func __parcel_plugin_optimize(
        _ bundleGraph: UInt64,
        _ bundle: UInt64,
        _ contents: UnsafePointer<UInt8>?,
        _ contentsLength: Int,
        _ sourceMap: UnsafePointer<UInt8>?,
        _ sourceMapLength: Int,
        _ options: UInt64,
        _ result: UnsafeMutableRawPointer?,
        _ state: UnsafeMutableRawPointer?,
        _ diagnostic: UnsafeMutableRawPointer?
      ) {
        \(raw: exports).optimize(
          bundleGraph, bundle, contents, contentsLength, sourceMap, sourceMapLength, options, result,
          state, diagnostic)
      }
      """,
      """
      @_cdecl("parcel_plugin_report")
      public func __parcel_plugin_report(
        _ event: UnsafeRawPointer?,
        _ options: UInt64,
        _ state: UnsafeMutableRawPointer?,
        _ diagnostic: UnsafeMutableRawPointer?
      ) {
        \(raw: exports).report(event, options, state, diagnostic)
      }
      """,
    ]
  }

  enum Message: String, DiagnosticMessage {
    case expectedMetatype

    var message: String {
      switch self {
      case .expectedMetatype:
        "#parcelPlugin expects a plugin type, e.g. #parcelPlugin(MyPlugin.self)"
      }
    }

    var diagnosticID: MessageID { MessageID(domain: "ParcelPluginMacros", id: rawValue) }
    var severity: DiagnosticSeverity { .error }
  }
}

@main
struct ParcelPluginMacros: CompilerPlugin {
  let providingMacros: [any Macro.Type] = [ParcelPluginMacro.self]
}
