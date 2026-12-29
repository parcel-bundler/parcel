package parcel

/*
#include <stdlib.h>
#include "bridge.h"
*/
import "C"

import (
	"crypto/sha256"
	"encoding/binary"
	"errors"
	"fmt"
	"reflect"
	"runtime/cgo"
	"runtime/debug"
	"sync"
	"unicode/utf8"
	"unsafe"
)

// AssetIndex identifies an asset within a BundleGraph.
type AssetIndex uint32

// BundleIndex identifies a bundle within a BundleGraph.
type BundleIndex uintptr

// InvalidAssetIndex is returned by the C ABI when an asset index is absent.
const InvalidAssetIndex AssetIndex = ^AssetIndex(0)

// InvalidBundleIndex is the bundle index of a dependency that resolved to no
// other bundle.
const InvalidBundleIndex BundleIndex = ^BundleIndex(0)

// Content is either UTF-8 string content or arbitrary byte content. The
// unexported method seals the interface to the variants defined by this SDK.
type Content interface {
	isContent()
}

// StringContent is content that Parcel should preserve as UTF-8 text.
type StringContent string

func (StringContent) isContent() {}

// BytesContent is arbitrary binary content.
type BytesContent []byte

func (BytesContent) isContent() {}

// AssetContent stores arbitrary plugin-owned data on an asset and controls how
// that data is read and packaged. Implementations may be called concurrently.
type AssetContent interface {
	Read() (Content, error)
	Package(bundleGraph *BundleGraph, bundle *Bundle, options *Options) (Content, error)
}

type registeredContent struct {
	handle cgo.Handle
	typeID [16]byte
}

var registeredContents sync.Map

// ContentTypeNamer is implemented by AssetContent whose type ID should be
// derived from a name of its own choosing, rather than from its Go type's name:
// to keep the ID when the type is renamed or moved, or for content whose type
// has no name.
type ContentTypeNamer interface {
	ContentTypeName() string
}

// contentNamespace distinguishes this plugin's content types from every other
// plugin's: the path of the module the plugin was built from. Every Go plugin's
// content types live in package main, so the type alone would not.
var contentNamespace = sync.OnceValue(func() string {
	if info, ok := debug.ReadBuildInfo(); ok {
		return info.Main.Path
	}
	return ""
})

// assetContentTypeID derives the 16-byte ID Parcel identifies content's type
// by, the same way every SDK does: the first 16 bytes of the SHA-256 of
// "parcel.content.v1", the plugin's namespace, and the type's name, separated
// by NUL bytes. Parcel groups assets by it to package them, and hashes it into
// bundle IDs, so it must be unique to the plugin and stable across builds.
func assetContentTypeID(content AssetContent) ([16]byte, error) {
	name, err := contentTypeName(content)
	if err != nil {
		return [16]byte{}, err
	}
	return contentTypeID(contentNamespace(), name), nil
}

func contentTypeID(namespace, name string) [16]byte {
	sum := sha256.Sum256([]byte("parcel.content.v1\x00" + namespace + "\x00" + name))
	var id [16]byte
	copy(id[:], sum[:16])
	return id
}

// contentTypeName is the name ContentTypeName returns, or else the content's
// package path and type name, e.g. "main.AST", looking through a pointer.
func contentTypeName(content AssetContent) (string, error) {
	if namer, ok := content.(ContentTypeNamer); ok {
		return namer.ContentTypeName(), nil
	}
	t := reflect.TypeOf(content)
	if t.Kind() == reflect.Pointer && t.Name() == "" {
		t = t.Elem()
	}
	if t.Name() == "" {
		return "", fmt.Errorf("parcel: custom content of unnamed type %s needs a ContentTypeName method", t)
	}
	return t.PkgPath() + "." + t.Name(), nil
}

func registerContent(content AssetContent) (unsafe.Pointer, [16]byte) {
	typeID, err := assetContentTypeID(content)
	if err != nil {
		panic(err)
	}
	handle := cgo.NewHandle(content)
	p := C.malloc(C.size_t(unsafe.Sizeof(C.uintptr_t(0))))
	if p == nil {
		handle.Delete()
		panic("parcel: could not allocate custom content handle")
	}
	*(*C.uintptr_t)(p) = C.uintptr_t(handle)
	registeredContents.Store(uintptr(p), registeredContent{handle: handle, typeID: typeID})
	return p, typeID
}

func contentForPointer(p unsafe.Pointer) (AssetContent, registeredContent, bool) {
	if p == nil {
		return nil, registeredContent{}, false
	}
	value, ok := registeredContents.Load(uintptr(p))
	if !ok {
		return nil, registeredContent{}, false
	}
	registered := value.(registeredContent)
	content, ok := registered.handle.Value().(AssetContent)
	return content, registered, ok
}

func writeContentBuffer(buf *C.Buffer, content Content) error {
	switch content := content.(type) {
	case StringContent:
		data := string(content)
		if !utf8.ValidString(data) {
			return errors.New("parcel: StringContent contains invalid UTF-8")
		}
		if len(data) > 0 {
			ptr := (*C.uint8_t)(unsafe.Pointer(unsafe.StringData(data)))
			C.parcel_buffer_write_utf8(buf, ptr, C.uintptr_t(len(data)))
		}
	case BytesContent:
		if len(content) > 0 {
			ptr := (*C.uint8_t)(unsafe.Pointer(&content[0]))
			C.parcel_buffer_write(buf, ptr, C.uintptr_t(len(content)))
		}
	case nil:
		return errors.New("parcel: AssetContent returned nil Content")
	default:
		return errors.New("parcel: AssetContent returned an unsupported Content implementation")
	}
	return nil
}

//export parcel_go_content_read
func parcel_go_content_read(rawContent unsafe.Pointer, buf *C.Buffer, diagnostic *C.DiagnosticOptions) {
	defer recoverDiagnostic("custom content read", diagnostic)
	content, _, ok := contentForPointer(rawContent)
	if !ok {
		writeDiagnostic(diagnostic, errors.New("parcel: custom content handle is no longer valid"))
		return
	}
	result, err := content.Read()
	if err != nil {
		writeDiagnostic(diagnostic, err)
		return
	}
	if err := writeContentBuffer(buf, result); err != nil {
		writeDiagnostic(diagnostic, err)
	}
}

//export parcel_go_content_package
func parcel_go_content_package(rawContent unsafe.Pointer, rawGraph C.BundleGraph, rawBundle C.Bundle, rawOptions C.Options, buf *C.Buffer, diagnostic *C.DiagnosticOptions) {
	defer recoverDiagnostic("custom content package", diagnostic)
	content, _, ok := contentForPointer(rawContent)
	if !ok {
		writeDiagnostic(diagnostic, errors.New("parcel: custom content handle is no longer valid"))
		return
	}
	result, err := content.Package(
		&BundleGraph{ptr: rawGraph, options: rawOptions},
		&Bundle{ptr: rawBundle, options: rawOptions},
		&Options{ptr: rawOptions},
	)
	if err != nil {
		writeDiagnostic(diagnostic, err)
		return
	}
	if err := writeContentBuffer(buf, result); err != nil {
		writeDiagnostic(diagnostic, err)
	}
}

//export parcel_go_content_free
func parcel_go_content_free(rawContent unsafe.Pointer) {
	defer recoverCleanupPanic()
	if rawContent == nil {
		return
	}
	if value, ok := registeredContents.LoadAndDelete(uintptr(rawContent)); ok {
		C.free(rawContent)
		value.(registeredContent).handle.Delete()
	}
}

// SetCustomContent replaces the asset content with plugin-owned arbitrary data.
// Parcel retains the content until the asset is dropped or its content is replaced.
//
// Parcel tells content types apart by an ID derived from the plugin's module
// path and the content's type name, so renaming the type changes it, and with it
// the IDs of the bundles it ends up in. Implement [ContentTypeNamer] to choose
// the name yourself; content whose type has no name must.
func (a *Asset) SetCustomContent(content AssetContent) {
	if content == nil {
		panic("parcel: custom content must not be nil")
	}
	rawContent, typeID := registerContent(content)
	C.parcel_go_set_custom_content(
		a.ptr,
		(*C.uint8_t)(unsafe.Pointer(&typeID[0])),
		rawContent,
	)
}

func customContent(rawAsset C.Asset) (AssetContent, bool) {
	var typeID [16]C.uint8_t
	var rawContent unsafe.Pointer
	set := C.parcel_go_get_custom_content(&typeID[0], &rawContent, rawAsset)
	if !set {
		return nil, false
	}
	content, registered, ok := contentForPointer(rawContent)
	if !ok {
		return nil, false
	}
	for i, value := range registered.typeID {
		if byte(typeID[i]) != value {
			return nil, false
		}
	}
	return content, true
}

// CustomContent returns custom content created by this Go SDK.
func (a *Asset) CustomContent() (AssetContent, bool) {
	return customContent(a.ptr)
}

// BundleGraph is a read-only view of the bundle graph. It and all values obtained
// from it are valid only for the duration of the call that received it, such as
// Package, Name or Link.
type BundleGraph struct {
	ptr     C.BundleGraph
	options C.Options
}

// AssetCount returns the number of assets in the graph.
func (g *BundleGraph) AssetCount() int {
	return int(C.parcel_bundle_graph_get_asset_count(g.ptr))
}

// Asset returns a read-only asset view for index.
func (g *BundleGraph) Asset(index AssetIndex) (*AssetRef, bool) {
	raw := C.parcel_bundle_graph_get_asset(g.ptr, C.AssetIndex(index))
	if raw == 0 {
		return nil, false
	}
	return &AssetRef{ptr: raw, options: g.options, index: index}, true
}

// Assets returns all assets in the graph in index order.
func (g *BundleGraph) Assets() []*AssetRef {
	count := g.AssetCount()
	assets := make([]*AssetRef, 0, count)
	for index := 0; index < count; index++ {
		if asset, ok := g.Asset(AssetIndex(index)); ok {
			assets = append(assets, asset)
		}
	}
	return assets
}

// BundleCount returns the number of bundles in the graph.
func (g *BundleGraph) BundleCount() int {
	return int(C.parcel_bundle_graph_get_bundle_count(g.ptr))
}

// Bundle returns a read-only bundle view for index.
func (g *BundleGraph) Bundle(index BundleIndex) (*Bundle, bool) {
	raw := C.parcel_bundle_graph_get_bundle(g.ptr, C.BundleIndex(index))
	if raw == 0 {
		return nil, false
	}
	return &Bundle{ptr: raw, options: g.options}, true
}

// Bundles returns all bundles in graph order, so each one's position in the slice
// is its BundleIndex.
func (g *BundleGraph) Bundles() []*Bundle {
	count := g.BundleCount()
	bundles := make([]*Bundle, 0, count)
	for index := 0; index < count; index++ {
		if bundle, ok := g.Bundle(BundleIndex(index)); ok {
			bundles = append(bundles, bundle)
		}
	}
	return bundles
}

// ReferencedBundles returns the bundles that loading bundle loads: bundle itself
// first, then the bundles it references, transitively, in pre-order. Siblings
// keep their reference order, which is cascade order for CSS. Empty for an index
// out of range, and on a Parcel too old to provide it.
func (g *BundleGraph) ReferencedBundles(bundle BundleIndex) []BundleIndex {
	var buf C.Buffer
	if !C.parcel_bundle_graph_get_referenced_bundles(&buf, g.ptr, C.BundleIndex(bundle)) {
		return nil
	}
	indices := bufferBytes(&buf)
	bundles := make([]BundleIndex, 0, len(indices)/8)
	for ; len(indices) >= 8; indices = indices[8:] {
		bundles = append(bundles, BundleIndex(binary.LittleEndian.Uint64(indices)))
	}
	return bundles
}

// UsedExports returns the names of asset's exports that something in the graph
// uses, including those it re-exports. Empty for an index out of range, and on a
// Parcel too old to provide it.
func (g *BundleGraph) UsedExports(asset AssetIndex) []string {
	var buf C.Buffer
	if !C.parcel_bundle_graph_get_used_exports(&buf, g.ptr, C.AssetIndex(asset)) {
		return nil
	}
	var exports []string
	for names := bufferBytes(&buf); len(names) > 0; {
		name, rest, ok := cutText(names)
		if !ok {
			break
		}
		exports = append(exports, name)
		names = rest
	}
	return exports
}

// cutText returns the text at the start of data, which follows its length, and
// what's after it.
func cutText(data []byte) (text string, rest []byte, ok bool) {
	if len(data) < 4 {
		return "", nil, false
	}
	length := uint64(binary.LittleEndian.Uint32(data))
	data = data[4:]
	if length > uint64(len(data)) {
		return "", nil, false
	}
	return string(data[:length]), data[length:], true
}

// DependencySymbol is a symbol that a dependency requests. See
// [BundleGraph.DependencySymbols].
type DependencySymbol struct {
	// Name is the name the importer requests, or "*" for the whole module.
	Name string
	// Asset is the asset that provides the symbol, or [InvalidAssetIndex] if
	// nothing in the graph does.
	Asset AssetIndex
	// ExportName is the symbol's name in Asset's exports, which differs from Name
	// if it was renamed.
	ExportName string
}

// DependencySymbols returns the symbols that a dependency of asset requests, and
// the asset each comes from: those asset uses, or re-exports for something that
// does. There are none if the dependency is only imported for its side effects, for
// an index out of range, and on a Parcel too old to provide them.
//
// Symbols come from the asset that declares them, which may be one the dependency's
// own target re-exports. If asset needs the whole module, e.g. for import() or
// import * as ns, these are all of its used exports, or a single "*" symbol if its
// exports aren't known, as for CommonJS modules.
func (g *BundleGraph) DependencySymbols(asset AssetIndex, dependencyIndex int) []DependencySymbol {
	var buf C.Buffer
	if !C.parcel_bundle_graph_get_dependency_symbols(&buf, g.ptr, C.AssetIndex(asset), C.uintptr_t(dependencyIndex)) {
		return nil
	}
	var symbols []DependencySymbol
	for data := bufferBytes(&buf); len(data) > 0; {
		name, rest, ok := cutText(data)
		if !ok || len(rest) < 4 {
			break
		}
		symbol := DependencySymbol{Name: name, Asset: AssetIndex(binary.LittleEndian.Uint32(rest))}
		if symbol.ExportName, data, ok = cutText(rest[4:]); !ok {
			break
		}
		symbols = append(symbols, symbol)
	}
	return symbols
}

// BundleGraphResolutionType describes a dependency's bundle-graph resolution.
type BundleGraphResolutionType uint8

const (
	BundleGraphResolutionInvalid BundleGraphResolutionType = iota
	BundleGraphResolutionNone
	BundleGraphResolutionDeferred
	BundleGraphResolutionExternal
	BundleGraphResolutionExcluded
	BundleGraphResolutionAsset
	BundleGraphResolutionBundle
	BundleGraphResolutionInternalized
	// BundleGraphResolutionGenerated is a module its resolver generates, with
	// [ModuleGenerator]. There's no asset.
	BundleGraphResolutionGenerated
)

// BundleGraphDependencyResolution is the resolved graph target of a dependency.
// Asset is valid for BundleGraphResolutionAsset, BundleGraphResolutionBundle,
// and BundleGraphResolutionInternalized; Bundle is valid for
// BundleGraphResolutionBundle.
type BundleGraphDependencyResolution struct {
	Type   BundleGraphResolutionType
	Asset  AssetIndex
	Bundle BundleIndex
}

// DependencyResolution returns the graph resolution for an asset dependency.
// Its Type is BundleGraphResolutionInvalid for an index out of range, and for a
// kind of resolution this SDK predates.
func (g *BundleGraph) DependencyResolution(asset AssetIndex, dependencyIndex int) BundleGraphDependencyResolution {
	// Ours to allocate: zeroed, with the size this SDK was built with, so Parcel
	// writes only the fields both sides know.
	var resolution C.BundleGraphDependencyResolution
	resolution.size = C.sizeof_BundleGraphDependencyResolution
	C.parcel_bundle_graph_get_dependency_resolution(
		&resolution,
		g.ptr,
		C.AssetIndex(asset),
		C.uintptr_t(dependencyIndex),
	)
	switch ty := BundleGraphResolutionType(resolution.resolution_type); ty {
	case BundleGraphResolutionNone,
		BundleGraphResolutionDeferred,
		BundleGraphResolutionExternal,
		BundleGraphResolutionExcluded,
		BundleGraphResolutionAsset,
		BundleGraphResolutionBundle,
		BundleGraphResolutionInternalized,
		BundleGraphResolutionGenerated:
		return BundleGraphDependencyResolution{
			Type:   ty,
			Asset:  AssetIndex(resolution.asset),
			Bundle: BundleIndex(resolution.bundle),
		}
	default:
		return BundleGraphDependencyResolution{Type: BundleGraphResolutionInvalid, Asset: InvalidAssetIndex}
	}
}

// ResolvedDependencies iterates over the assets asset depends on, as
// (dependency index, asset index) pairs, in the order it depends on them: each
// dependency's own resolution when the asset needs it (it has side effects, or
// the asset re-exports through it), followed by the assets the symbols imported
// through it resolved to. These may be past side-effect free re-exports, so not
// the asset the dependency resolved to. The same asset may appear more than
// once. Empty for an index out of range, and on a Parcel too old to provide it.
//
// Pass the dependency index to [BundleGraph.DependencyResolution] to find out
// which bundle the asset is in.
//
// The result is an iter.Seq2[int, AssetIndex], so with Go 1.23 or later:
//
//	for dependencyIndex, asset := range graph.ResolvedDependencies(index) {
//		// ...
//	}
//
// Each pass over it walks the graph afresh, computing pairs only as they are
// asked for.
func (g *BundleGraph) ResolvedDependencies(asset AssetIndex) func(yield func(int, AssetIndex) bool) {
	return func(yield func(int, AssetIndex) bool) {
		var dependency C.ResolvedDependency
		dependency.size = C.sizeof_ResolvedDependency
		var cursor C.uint64_t
		for C.parcel_bundle_graph_get_next_resolved_dependency(&dependency, g.ptr, C.AssetIndex(asset), &cursor) {
			if !yield(int(dependency.dependency_index), AssetIndex(dependency.asset)) {
				return
			}
		}
	}
}

// AssetRef is a read-only view of an asset in a BundleGraph.
type AssetRef struct {
	ptr     C.Asset
	options C.Options
	index   AssetIndex
}

// Index returns the asset's stable graph index.
func (a *AssetRef) Index() AssetIndex { return a.index }

// Content reads the asset's content as text. See [Asset.Content].
func (a *AssetRef) Content() (string, error) {
	return readContentString(a.ptr, a.options)
}

// ContentBytes reads the asset's content as bytes. See [Asset.ContentBytes].
func (a *AssetRef) ContentBytes() ([]byte, error) {
	return readContentBytes(a.ptr, a.options)
}

// SourceMap returns the JSON (v3) source map of the asset's content, or "" if it
// has none. See [Asset.SourceMap].
func (a *AssetRef) SourceMap() string {
	var buf C.Buffer
	C.parcel_asset_get_map(&buf, a.ptr)
	return takeBufferString(&buf)
}

// CustomContent returns custom content created by this Go SDK.
func (a *AssetRef) CustomContent() (AssetContent, bool) {
	return customContent(a.ptr)
}

// Type returns the asset's type extension.
func (a *AssetRef) Type() string {
	var buf C.Buffer
	C.parcel_asset_get_type(&buf, a.ptr)
	if buf.data == nil {
		return ""
	}
	defer C.parcel_buffer_free(&buf)
	return goString(unsafe.Pointer(buf.data), uintptr(buf.len))
}

// FilePath returns the absolute filesystem path of the source asset.
func (a *AssetRef) FilePath() string {
	var buf C.Buffer
	C.parcel_asset_get_file_path(&buf, a.ptr, a.options)
	if buf.data == nil {
		return ""
	}
	defer C.parcel_buffer_free(&buf)
	return goString(unsafe.Pointer(buf.data), uintptr(buf.len))
}

// Query returns the query string from the asset's source URL.
func (a *AssetRef) Query() string {
	var buf C.Buffer
	C.parcel_asset_get_query(&buf, a.ptr)
	if buf.data == nil {
		return ""
	}
	defer C.parcel_buffer_free(&buf)
	return goString(unsafe.Pointer(buf.data), uintptr(buf.len))
}

// Pipeline returns the named pipeline, or an empty string if absent.
func (a *AssetRef) Pipeline() string {
	var buf C.Buffer
	C.parcel_asset_get_pipeline(&buf, a.ptr)
	if buf.data == nil {
		return ""
	}
	defer C.parcel_buffer_free(&buf)
	return goString(unsafe.Pointer(buf.data), uintptr(buf.len))
}

// BundleBehavior returns the asset's bundle behavior.
func (a *AssetRef) BundleBehavior() BundleBehavior {
	return BundleBehavior(C.parcel_asset_get_bundle_behavior(a.ptr))
}

// Flags returns the asset flags.
func (a *AssetRef) Flags() AssetFlags {
	return AssetFlags(C.parcel_asset_get_flags(a.ptr))
}

// HasFlag reports whether all bits in mask are set.
func (a *AssetRef) HasFlag(mask AssetFlags) bool {
	return a.Flags()&mask == mask
}

// UniqueKey returns the asset's unique key, or an empty string if absent.
func (a *AssetRef) UniqueKey() string {
	var buf C.Buffer
	C.parcel_asset_get_unique_key(&buf, a.ptr)
	if buf.data == nil {
		return ""
	}
	defer C.parcel_buffer_free(&buf)
	return goString(unsafe.Pointer(buf.data), uintptr(buf.len))
}

// Target returns the asset target.
func (a *AssetRef) Target() *Target {
	return &Target{ptr: C.parcel_asset_get_target(a.ptr), options: a.options}
}

// DependencyCount returns the number of dependencies belonging to the asset.
func (a *AssetRef) DependencyCount() int {
	return int(C.parcel_asset_get_dependency_count(a.ptr))
}

// Dependency returns the dependency at index.
func (a *AssetRef) Dependency(index int) (*Dependency, bool) {
	raw := C.parcel_asset_get_dependency(a.ptr, C.uintptr_t(index))
	if raw == 0 {
		return nil, false
	}
	return &Dependency{ptr: raw, options: a.options}, true
}

// Dependencies returns all dependencies in source order.
func (a *AssetRef) Dependencies() []*Dependency {
	count := a.DependencyCount()
	dependencies := make([]*Dependency, 0, count)
	for index := 0; index < count; index++ {
		if dependency, ok := a.Dependency(index); ok {
			dependencies = append(dependencies, dependency)
		}
	}
	return dependencies
}

// Bundle is a read-only view of a bundle in a BundleGraph.
type Bundle struct {
	ptr     C.Bundle
	options C.Options
}

// Type returns the bundle type extension.
func (b *Bundle) Type() string {
	var buf C.Buffer
	C.parcel_bundle_get_type(&buf, b.ptr)
	if buf.data == nil {
		return ""
	}
	defer C.parcel_buffer_free(&buf)
	return goString(unsafe.Pointer(buf.data), uintptr(buf.len))
}

// Target returns the bundle target.
func (b *Bundle) Target() *Target {
	return &Target{ptr: C.parcel_bundle_get_target(b.ptr), options: b.options}
}

// BundleBehavior returns the bundle behavior.
func (b *Bundle) BundleBehavior() BundleBehavior {
	return BundleBehavior(C.parcel_bundle_get_bundle_behavior(b.ptr))
}

// BundleFlags is a bitfield describing bundle state.
type BundleFlags uint8

const (
	BundleFlagNeedsStableName BundleFlags = 1 << 0
	BundleFlagIsSplittable    BundleFlags = 1 << 1
	BundleFlagIsPlaceholder   BundleFlags = 1 << 2
	BundleFlagEntry           BundleFlags = 1 << 3
)

// Flags returns the bundle flags.
func (b *Bundle) Flags() BundleFlags {
	return BundleFlags(C.parcel_bundle_get_flags(b.ptr))
}

// HasFlag reports whether all bits in mask are set.
func (b *Bundle) HasFlag(mask BundleFlags) bool {
	return b.Flags()&mask == mask
}

// DistPath returns the absolute output path, if the bundle has been named.
func (b *Bundle) DistPath() (string, bool) {
	var buf C.Buffer
	C.parcel_bundle_get_dist_path(&buf, b.ptr)
	if buf.data == nil {
		return "", false
	}
	defer C.parcel_buffer_free(&buf)
	return goString(unsafe.Pointer(buf.data), uintptr(buf.len)), true
}

// AssetCount returns the number of assets in the bundle.
func (b *Bundle) AssetCount() int {
	return int(C.parcel_bundle_get_asset_count(b.ptr))
}

// Asset returns the graph asset index at index.
func (b *Bundle) Asset(index int) (AssetIndex, bool) {
	asset := AssetIndex(C.parcel_bundle_get_asset(b.ptr, C.uintptr_t(index)))
	return asset, asset != InvalidAssetIndex
}

// Assets returns all graph asset indices in bundle order.
func (b *Bundle) Assets() []AssetIndex {
	count := b.AssetCount()
	assets := make([]AssetIndex, 0, count)
	for index := 0; index < count; index++ {
		if asset, ok := b.Asset(index); ok {
			assets = append(assets, asset)
		}
	}
	return assets
}

// EntryAssetCount returns the number of entry assets.
func (b *Bundle) EntryAssetCount() int {
	return int(C.parcel_bundle_get_entry_asset_count(b.ptr))
}

// EntryAsset returns the graph asset index for an entry asset.
func (b *Bundle) EntryAsset(index int) (AssetIndex, bool) {
	asset := AssetIndex(C.parcel_bundle_get_entry_asset(b.ptr, C.uintptr_t(index)))
	return asset, asset != InvalidAssetIndex
}

// EntryAssets returns all graph entry asset indices.
func (b *Bundle) EntryAssets() []AssetIndex {
	count := b.EntryAssetCount()
	assets := make([]AssetIndex, 0, count)
	for index := 0; index < count; index++ {
		if asset, ok := b.EntryAsset(index); ok {
			assets = append(assets, asset)
		}
	}
	return assets
}

// MainEntryAsset returns the main entry asset index, if present.
func (b *Bundle) MainEntryAsset() (AssetIndex, bool) {
	asset := AssetIndex(C.parcel_bundle_get_main_entry_asset(b.ptr))
	return asset, asset != InvalidAssetIndex
}

func bundleString(call func(*C.Buffer)) (string, bool) {
	var buf C.Buffer
	call(&buf)
	if buf.data == nil {
		return "", false
	}
	defer C.parcel_buffer_free(&buf)
	return goString(unsafe.Pointer(buf.data), uintptr(buf.len)), true
}

// Name returns the dist-relative bundle name, if named.
func (b *Bundle) Name() (string, bool) {
	return bundleString(func(buf *C.Buffer) { C.parcel_bundle_get_name(buf, b.ptr) })
}

// AbsoluteURL returns the public bundle URL, if named.
func (b *Bundle) AbsoluteURL() (string, bool) {
	return bundleString(func(buf *C.Buffer) { C.parcel_bundle_get_absolute_url(buf, b.ptr) })
}

// StableKey returns a dist-relative name that doesn't change with the bundle's
// content, if named. Runtimes resolve it to the final name through a manifest,
// so accessing it is not a bundle dependency.
func (b *Bundle) StableKey() (string, bool) {
	return bundleString(func(buf *C.Buffer) { C.parcel_bundle_get_stable_key(buf, b.ptr) })
}

// HashReference returns the string a namer must include exactly once in the
// file name of a bundle that may be content hashed.
func (b *Bundle) HashReference() string {
	reference, _ := bundleString(func(buf *C.Buffer) { C.parcel_bundle_get_hash_reference(buf, b.ptr) })
	return reference
}

// RelativeURL returns this bundle's URL relative to from.
func (b *Bundle) RelativeURL(from *Bundle) (string, bool) {
	if from == nil {
		return "", false
	}
	return bundleString(func(buf *C.Buffer) {
		C.parcel_bundle_get_relative_url(buf, b.ptr, from.ptr)
	})
}

// RelativeSpecifier returns this bundle's module specifier relative to from.
func (b *Bundle) RelativeSpecifier(from *Bundle) (string, bool) {
	if from == nil {
		return "", false
	}
	return bundleString(func(buf *C.Buffer) {
		C.parcel_bundle_get_relative_specifier(buf, b.ptr, from.ptr)
	})
}
