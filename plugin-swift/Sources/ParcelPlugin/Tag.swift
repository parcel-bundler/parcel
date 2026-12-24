/// A marker for assets, for plugins to find them by later.
///
/// A transformer tags an asset with ``Asset/addTag(_:)``, or a resolver the module
/// it resolves to with ``ResolvedFile/tags``, and a linker finds the assets that
/// have the tag with ``BundleGraph/assets(tagged:)``, or checks one with
/// ``AssetView/hasTag(_:)``.
///
/// A tag is an id hashed from the name of the plugin that owns it and the tag's
/// own, so two plugins' tags never collide, whatever they're named. Declare each
/// once, since creating one hashes its name:
///
/// ```swift
/// /// Modules that register server functions.
/// static let serverFunctions = Tag("server-functions")
/// /// Modules another plugin found routes in.
/// static let route = Tag("route", owner: "some-router-plugin")
/// ```
///
/// To keep data on an asset for your own packager, use ``AssetContent`` instead.
public struct Tag: Hashable, Sendable {
  private let high: UInt64
  private let low: UInt64

  /// The tag `name` of the plugin whose code calls this initializer, namespaced by
  /// its module, taken from `fileID`. Another plugin finds it with that module's
  /// name as the `owner`.
  public init(_ name: String, fileID: StaticString = #fileID) {
    self.init(name, owner: moduleName(fileID))
  }

  /// The tag `name` of the plugin `owner`: a JS plugin's package name, a Rust
  /// plugin's crate name, or a Swift plugin's module name.
  public init(_ name: String, owner: String) {
    let digest = SHA256.hash(Array("parcel.tag.v1\0\(owner)\0\(name)".utf8))
    high = digest[0..<8].reduce(0) { $0 << 8 | UInt64($1) }
    low = digest[8..<16].reduce(0) { $0 << 8 | UInt64($1) }
  }

  /// The tag's 16-byte id, as Parcel identifies it.
  public var id: [UInt8] {
    withRaw { withUnsafeBytes(of: $0.pointee) { Array($0) } }
  }

  /// Calls `body` with the id as the ABI takes it.
  func withRaw<R>(_ body: (UnsafePointer<RawID>) -> R) -> R {
    withUnsafeBytes(of: (high.bigEndian, low.bigEndian)) {
      $0.withMemoryRebound(to: RawID.self) { body($0.baseAddress!) }
    }
  }
}
