internal import CParcelABI

/// A dependency to link, and what it resolved to. See
/// ``Linker/link(_:in:options:)``.
public struct LinkDependency: Hashable, Sendable {
  /// The asset whose dependency it is.
  public let importer: AssetIndex
  /// The index of the dependency among the importer's.
  public let dependencyIndex: Int
  /// The asset the dependency resolved to.
  public let target: AssetIndex
  /// The bundle the dependency loads, when it resolved to an asset in another
  /// bundle.
  public let bundle: BundleIndex?

  init(_ raw: CParcelABI.LinkDependency) {
    importer = raw.importer
    dependencyIndex = Int(raw.dependency_index)
    target = raw.target
    // Parcel's invalid index is `UINTPTR_MAX`, which no `Int` can hold.
    bundle = BundleIndex(exactly: raw.bundle)
  }
}

/// A dependency a resolver resolved as ``ResolveResult/generated``, for its
/// ``Resolver/generate(_:in:options:)`` to generate a module for. It has no target.
public struct GenerateDependency: Hashable, Sendable {
  /// The asset whose dependency it is.
  public let importer: AssetIndex
  /// The index of the dependency among the importer's.
  public let dependencyIndex: Int

  init(_ raw: CParcelABI.GenerateDependency) {
    importer = raw.importer
    dependencyIndex = Int(raw.dependency_index)
  }
}

/// A module a ``Linker`` or ``Resolver`` generated from the bundle graph.
public struct GeneratedModule: Sendable {
  public var code: GeneratedCode
  /// The module's id in the output, which must be unique and stable between builds.
  /// `nil` for one Parcel derives from the plugin and what the module was generated
  /// for.
  public var id: String?

  public init(_ code: GeneratedCode, id: String? = nil) {
    self.code = code
    self.id = id
  }
}

/// The code of a ``GeneratedModule``, in CommonJS form.
///
/// It can refer to assets and bundles whose final ids and names Parcel only knows
/// when it packages the module. Write it as a string literal, with labelled
/// interpolations for those references, which Parcel fills in:
///
/// ```swift
/// var code: GeneratedCode = "exports.id = \(assetID: dependency.target);\n"
/// code += "exports.url = \(bundleURL: bundle);\n"
/// code += "exports.call = (...args) => \(require: dependency.target).default(...args);\n"
/// ```
///
/// - `\(require: asset)`: an expression for the asset's exports. Parcel makes sure
///   the asset's bundle is loaded before the module runs. An asset that uses
///   top-level await is evaluated first too, but only a module that replaces a
///   static import can require one.
/// - `\(assetID: asset)`: a string literal of the asset's id, which it keeps in the
///   output, e.g. to load it by id later.
/// - `\(bundleName: bundle)`: a string literal of the bundle's final name, relative
///   to its target's dist directory.
/// - `\(bundleURL: bundle)`: a string literal of the bundle's final URL.
/// - `\(importMap: bundles)`: an object literal mapping the stable keys of the
///   bundles whose final names differ from them, i.e. content hashed ones, to their
///   final names.
/// - `\(quote: code)`: a string literal of other `GeneratedCode`, once the ids and names
///   it refers to are filled in.
///
/// Anything else is inserted as code, as it is, including other `GeneratedCode`. It is
/// not escaped: make a string value a JavaScript string literal first. For text that
/// isn't a literal, use ``init(_:)`` or ``write(_:)``.
public struct GeneratedCode: ExpressibleByStringInterpolation, TextOutputStream, Sendable {
  /// The parts so far, encoded for the ABI (see `GeneratedModule::code` in plugin.h).
  private var parts: [UInt8] = []
  /// Text not encoded yet, so consecutive text becomes one part.
  private var text: [UInt8] = []

  public init() {}

  /// Code without any references.
  public init(_ code: some StringProtocol) {
    text = Array(code.utf8)
  }

  public init(stringLiteral code: String) {
    self.init(code)
  }

  public init(stringInterpolation: StringInterpolation) {
    self = stringInterpolation.code
  }

  /// Appends code without any references.
  public mutating func write(_ code: String) {
    text.append(contentsOf: code.utf8)
  }

  public mutating func append(_ code: GeneratedCode) {
    if !code.parts.isEmpty {
      flushText()
      parts.append(contentsOf: code.parts)
    }
    text.append(contentsOf: code.text)
  }

  public static func += (lhs: inout GeneratedCode, rhs: GeneratedCode) {
    lhs.append(rhs)
  }

  public static func + (lhs: GeneratedCode, rhs: GeneratedCode) -> GeneratedCode {
    var code = lhs
    code.append(rhs)
    return code
  }

  public struct StringInterpolation: StringInterpolationProtocol {
    fileprivate var code = GeneratedCode()

    public init(literalCapacity: Int, interpolationCount: Int) {
      code.text.reserveCapacity(literalCapacity)
    }

    public mutating func appendLiteral(_ literal: String) {
      code.write(literal)
    }

    public mutating func appendInterpolation(_ value: some CustomStringConvertible) {
      code.write(value.description)
    }

    public mutating func appendInterpolation(_ code: GeneratedCode) {
      self.code.append(code)
    }

    public mutating func appendInterpolation(require asset: AssetIndex) {
      code.appendPart(.require)
      code.appendInteger(asset)
    }

    public mutating func appendInterpolation(assetID asset: AssetIndex) {
      code.appendPart(.assetID)
      code.appendInteger(asset)
    }

    public mutating func appendInterpolation(bundleName bundle: BundleIndex) {
      code.appendPart(.bundleName)
      code.appendBundle(bundle)
    }

    public mutating func appendInterpolation(bundleURL bundle: BundleIndex) {
      code.appendPart(.bundleURL)
      code.appendBundle(bundle)
    }

    public mutating func appendInterpolation(importMap bundles: some Collection<BundleIndex>) {
      code.appendPart(.importMap)
      code.appendInteger(UInt32(bundles.count))
      for bundle in bundles {
        code.appendBundle(bundle)
      }
    }

    public mutating func appendInterpolation(quote quoted: GeneratedCode) {
      code.appendPart(.quoteStart)
      code.append(quoted)
      code.appendPart(.quoteEnd)
    }
  }

  // ── Encoding ─────────────────────────────────────────────────────────────

  /// The kinds of part: the ABI's `PARCEL_CODE_*`.
  enum Part: UInt8 {
    case text = 0
    case require = 1
    case assetID = 2
    case bundleName = 3
    case bundleURL = 4
    case importMap = 5
    case quoteStart = 6
    case quoteEnd = 7
  }

  /// The code, encoded for the ABI.
  var encoded: [UInt8] {
    var code = self
    code.flushText()
    return code.parts
  }

  /// Starts a part of `kind`, after any text before it.
  private mutating func appendPart(_ kind: Part) {
    flushText()
    parts.append(kind.rawValue)
  }

  private mutating func appendInteger(_ value: some FixedWidthInteger) {
    withUnsafeBytes(of: value.littleEndian) { parts.append(contentsOf: $0) }
  }

  /// A negative index becomes one no graph has, which Parcel reports, rather than a
  /// trap here.
  private mutating func appendBundle(_ bundle: BundleIndex) {
    appendInteger(UInt64(bitPattern: Int64(bundle)))
  }

  private mutating func flushText() {
    var rest = text[...]
    while !rest.isEmpty {
      // A text part's length is 32 bits, so longer text is split, between characters:
      // UTF-8 continuation bytes start with the bits 10.
      var end = min(rest.count, Int(UInt32.max)) + rest.startIndex
      while end < rest.endIndex, rest[end] & 0b1100_0000 == 0b1000_0000 {
        end -= 1
      }
      let part = rest[..<end]
      parts.append(Part.text.rawValue)
      appendInteger(UInt32(part.count))
      parts.append(contentsOf: part)
      rest = rest[end...]
    }
    text.removeAll()
  }
}
