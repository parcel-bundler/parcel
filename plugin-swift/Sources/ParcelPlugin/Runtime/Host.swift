internal import CParcelABI
import Synchronization

#if canImport(FoundationEssentials)
  import FoundationEssentials
#else
  import Foundation
#endif

/// The `ParcelApi` table this library was initialized with, as an address.
///
/// Parcel calls `parcel_plugin_init2` once per `.parcelrc` entry naming this
/// library, possibly concurrently, and always with the same table. A different
/// table means two Parcel instances are sharing this library, which cannot work:
/// whichever lost would be calling the other's functions.
private let installedAPI = Atomic<UInt>(0)

/// Checks and stores the table Parcel passed to `parcel_plugin_init2`.
///
/// Returns `false` when the table cannot be used, in which case no host function
/// may be called — not even to write a diagnostic, since allocating one goes
/// through the very table being rejected.
func installAPI(_ api: UnsafeRawPointer?) -> Bool {
  guard let api, parcel_api_compatible(api.assumingMemoryBound(to: ParcelApiHeader.self)) else {
    return false
  }
  let address = UInt(bitPattern: api)
  let (exchanged, original) = installedAPI.compareExchange(
    expected: 0, desired: address, ordering: .acquiringAndReleasing)
  guard exchanged || original == address else {
    return false
  }
  // Every caller that gets here stores the same value, so a concurrent init
  // racing on this store is benign. Assigning before returning means no caller
  // can reach a host function before the table is in place.
  parcel_swift_set_api(api.assumingMemoryBound(to: ParcelApi.self))
  return true
}

// ── Structs that carry their size ───────────────────────────────────────────
//
// Every struct passed to or from Parcel by pointer starts with `size`, set by
// whoever allocates it, so either side can append fields without breaking the
// other. Parcel may be newer or older than this SDK:
//
// - A struct this SDK hands Parcel is zeroed in full, padding included, before
//   its fields are set. A newer field lands where an older Parcel only expects
//   zero bytes, and it rejects anything else there rather than ignore a setting
//   it does not understand.
// - A struct Parcel filled in is read up to its `size`, with any field past it
//   left zeroed.
// - A struct Parcel allocated is written field by field through its pointer,
//   never wholesale, so only the fields Parcel declared are touched. Fields
//   appended to the first layout must check `size` before writing.

/// Calls `body` with a zeroed `T` whose `size` is set, in memory Swift does not
/// copy, so its padding stays zeroed. Set fields through the pointer.
///
/// `T` must be one of the ABI structs, which start with `size` and are valid
/// zeroed. For these, `MemoryLayout<T>.size` is C's `sizeof`, tail padding
/// included.
func withSized<T, R>(_ type: T.Type, _ body: (UnsafeMutablePointer<T>) throws -> R) rethrows -> R
{
  try withUnsafeTemporaryAllocation(
    byteCount: MemoryLayout<T>.stride, alignment: MemoryLayout<T>.alignment
  ) { bytes in
    bytes.initializeMemory(as: UInt8.self, repeating: 0)
    bytes.storeBytes(of: UInt(MemoryLayout<T>.size), as: UInt.self)
    return try body(bytes.baseAddress!.bindMemory(to: T.self, capacity: 1))
  }
}

/// Reads a struct Parcel filled in, up to the `size` it reported, leaving any
/// field past that zeroed. `nil` when `size` is too small to be any version of
/// the struct, i.e. smaller than `minSize`.
///
/// `raw` must point to `size` readable bytes, and `T` must be one of the ABI
/// structs, for which any bit pattern is valid.
func readSized<T>(_ raw: UnsafeRawPointer, as type: T.Type, minSize: Int) -> T? {
  let size = raw.loadUnaligned(as: UInt.self)
  guard size >= UInt(minSize) else { return nil }
  return withUnsafeTemporaryAllocation(
    byteCount: MemoryLayout<T>.stride, alignment: MemoryLayout<T>.alignment
  ) { bytes in
    bytes.initializeMemory(as: UInt8.self, repeating: 0)
    bytes.baseAddress!.copyMemory(
      from: raw, byteCount: Int(min(size, UInt(MemoryLayout<T>.size))))
    return bytes.load(as: T.self)
  }
}

/// Memory Parcel borrows for the duration of a host call: strings, arrays and
/// structs that point at each other, freed together once
/// ``withCallMemory(_:)`` returns.
final class CallMemory {
  private var allocations: [UnsafeMutableRawPointer] = []

  fileprivate init() {}

  fileprivate func free() {
    for allocation in allocations {
      allocation.deallocate()
    }
    allocations = []
  }

  private func allocate(byteCount: Int, alignment: Int) -> UnsafeMutableRawPointer {
    let memory = UnsafeMutableRawPointer.allocate(
      byteCount: max(byteCount, 1), alignment: alignment)
    memory.initializeMemory(as: UInt8.self, repeating: 0, count: max(byteCount, 1))
    allocations.append(memory)
    return memory
  }

  /// A copy of `string`'s UTF-8 bytes. Never null, since Parcel reads an optional
  /// string that is null as unset, rather than empty.
  func bytes(_ string: String) -> (UnsafePointer<UInt8>?, UInt) {
    withBytes(string) { copy($0, $1) }
  }

  /// A copy of `content`'s bytes. Never null, like ``bytes(_:)-(String)``.
  func bytes(_ content: Content) -> (UnsafePointer<UInt8>?, UInt) {
    switch content {
    case .string(let string): bytes(string)
    case .bytes(let bytes): withBytes(bytes) { copy($0, $1) }
    }
  }

  private func copy(_ bytes: UnsafePointer<UInt8>, _ count: UInt) -> (UnsafePointer<UInt8>?, UInt) {
    let memory = allocate(byteCount: Int(count), alignment: 1)
    memory.copyMemory(from: bytes, byteCount: Int(count))
    return (UnsafePointer(memory.assumingMemoryBound(to: UInt8.self)), count)
  }

  /// A copy of `elements`, or nil and 0 when there are none. For structs without
  /// a `size`; make those that have one with ``sized(_:count:)``.
  func array<T>(_ elements: [T]) -> (UnsafePointer<T>?, UInt) {
    guard !elements.isEmpty else { return (nil, 0) }
    let memory = allocate(
      byteCount: elements.count * MemoryLayout<T>.stride, alignment: MemoryLayout<T>.alignment
    ).bindMemory(to: T.self, capacity: elements.count)
    memory.initialize(from: elements, count: elements.count)
    return (UnsafePointer(memory), UInt(elements.count))
  }

  /// `count` zeroed structs whose `size` is set, like ``withSized(_:_:)``. Set
  /// their fields in place, so their padding stays zeroed.
  func sized<T>(_ type: T.Type, count: Int = 1) -> UnsafeMutablePointer<T> {
    let memory = allocate(
      byteCount: count * MemoryLayout<T>.stride, alignment: MemoryLayout<T>.alignment)
    for index in 0..<count {
      memory.storeBytes(
        of: UInt(MemoryLayout<T>.size), toByteOffset: index * MemoryLayout<T>.stride, as: UInt.self)
    }
    return memory.bindMemory(to: T.self, capacity: count)
  }
}

/// Calls `body` with memory for the structs and strings it passes Parcel, which
/// is freed when it returns.
func withCallMemory<R>(_ body: (CallMemory) throws -> R) rethrows -> R {
  let memory = CallMemory()
  defer { memory.free() }
  return try body(memory)
}

/// A 16-byte id, as the ABI's `const uint8_t (*)[16]` points to.
typealias RawID = (
  UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
  UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8
)

// ── Buffers ─────────────────────────────────────────────────────────────────

/// Calls `fill` with an empty host buffer, and copies out and frees whatever the
/// host wrote. `nil` when the host wrote nothing.
func hostBytes(_ fill: (UnsafeMutablePointer<CParcelABI.Buffer>) -> Void) -> [UInt8]? {
  var buffer = CParcelABI.Buffer()
  fill(&buffer)
  return takeBytes(&buffer)
}

/// Like ``hostBytes(_:)``, decoded as UTF-8.
func hostString(_ fill: (UnsafeMutablePointer<CParcelABI.Buffer>) -> Void) -> String? {
  var buffer = CParcelABI.Buffer()
  fill(&buffer)
  return takeString(&buffer)
}

/// Copies a host-filled buffer into a Swift array and frees it.
func takeBytes(_ buffer: inout CParcelABI.Buffer) -> [UInt8]? {
  guard let data = buffer.data else { return nil }
  defer { parcel_buffer_free(&buffer) }
  return Array(UnsafeBufferPointer(start: data, count: Int(buffer.len)))
}

/// Copies a host-filled buffer into a Swift string and frees it.
func takeString(_ buffer: inout CParcelABI.Buffer) -> String? {
  guard let data = buffer.data else { return nil }
  defer { parcel_buffer_free(&buffer) }
  return String(decoding: UnsafeBufferPointer(start: data, count: Int(buffer.len)), as: UTF8.self)
}

/// Allocates a host buffer holding `string`, for out-params the host frees.
func allocBuffer(_ string: String) -> CParcelABI.Buffer {
  withBytes(string) { pointer, count in parcel_buffer_alloc(pointer, count) }
}

/// A byte the content setters can point at when there is nothing to write: they
/// ignore a null pointer, and must still be able to empty an asset.
nonisolated(unsafe) private let emptyByte = UnsafeMutablePointer<UInt8>.allocate(capacity: 1)

/// Calls `body` with a pointer to the UTF-8 bytes of `string`, never null.
///
/// Those bytes are always valid UTF-8: a native `String` is validated, or
/// repaired with U+FFFD, when it is created, and `withUTF8` transcodes a bridged
/// `NSString` to native UTF-8 the same way, unpaired surrogates included. Parcel
/// trusts bytes passed to its `_utf8` functions without checking them, so every
/// such call in this SDK goes through here.
func withBytes<R>(
  _ string: String, _ body: (UnsafePointer<UInt8>, UInt) throws -> R
) rethrows -> R {
  var string = string
  return try string.withUTF8 { buffer in
    try body(buffer.baseAddress ?? UnsafePointer(emptyByte), UInt(buffer.count))
  }
}

/// Calls `body` with a pointer to `bytes`, never null. Contiguous storage —
/// `[UInt8]`, `Data`, slices of either — is passed through without a copy; only
/// something like `DispatchData` with several regions is flattened first.
func withBytes<R>(
  _ bytes: some DataProtocol, _ body: (UnsafePointer<UInt8>, UInt) throws -> R
) rethrows -> R {
  if let result = try bytes.withContiguousStorageIfAvailable({ buffer in
    try body(buffer.baseAddress ?? UnsafePointer(emptyByte), UInt(buffer.count))
  }) {
    return result
  }
  return try Array(bytes).withUnsafeBufferPointer { buffer in
    try body(buffer.baseAddress ?? UnsafePointer(emptyByte), UInt(buffer.count))
  }
}

/// Calls `body` with the bytes of `string`, or a null pointer when it is nil.
func withOptionalBytes<R>(
  _ string: String?, _ body: (UnsafePointer<UInt8>?, UInt) throws -> R
) rethrows -> R {
  guard let string else { return try body(nil, 0) }
  return try withBytes(string) { try body($0, $1) }
}

/// Decodes a pointer and length the host passed in. Empty for a null pointer.
func decodeString(_ pointer: UnsafePointer<UInt8>?, _ count: Int) -> String {
  guard let pointer, count > 0 else { return "" }
  return String(decoding: UnsafeBufferPointer(start: pointer, count: count), as: UTF8.self)
}
